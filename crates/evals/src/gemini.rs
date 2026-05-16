//! Gemini backend for the vision judge.
//!
//! Wire format: a single `generateContent` request with two parts —
//! the prompt (rubric + judge framing) and the artifact (inline base64
//! for ≤20MB; File API upload for larger). Gemini returns a
//! candidate text response; we parse the first JSON object out of it.
//!
//! The HTTP layer is `reqwest::blocking` to match the rest of this
//! crate (FalTransport pattern). Auth is the API key as a query
//! parameter — Gemini v1beta supports both header and query; query
//! is one fewer thing to misformat.
//!
//! Retries: on 429 / 5xx, retry with exponential backoff up to three
//! tries. On 4xx (other than 429), surface the error verbatim — the
//! caller has a malformed request and retrying won't help.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use serde::{Deserialize, Serialize};

use crate::judge::Verdict;

/// Default model. Override via `COLORWAVE_EVALS_GEMINI_MODEL`.
const DEFAULT_MODEL: &str = "gemini-2.5-flash";

/// Inline-data limit per Gemini docs. Files larger than this must
/// go through the File API (not yet wired — flagged as a follow-up).
const INLINE_LIMIT_BYTES: usize = 20 * 1024 * 1024;

/// Run the live Gemini call against (artifact, rubric_text, prompt_template).
/// Returns a parsed `Verdict`. Caller handles caching.
pub fn judge(artifact_path: &Path, rubric_text: &str, prompt_template: &str) -> Result<Verdict> {
    let (api_key, credential_source) = gemini_api_key()?;
    let model =
        std::env::var("COLORWAVE_EVALS_GEMINI_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_string());

    let bytes = std::fs::read(artifact_path)
        .with_context(|| format!("read artifact {}", artifact_path.display()))?;
    if bytes.len() > INLINE_LIMIT_BYTES {
        anyhow::bail!(
            "artifact {} is {} bytes, exceeds inline limit ({}MB). \
             File API upload not yet implemented — split the artifact, \
             reduce its size, or wait for Phase 2.5 to land File API support",
            artifact_path.display(),
            bytes.len(),
            INLINE_LIMIT_BYTES / 1024 / 1024,
        );
    }

    // Gemini's inline_data accepts media types (image/*, video/*,
    // audio/*, application/pdf, text/plain) — not arbitrary JSON.
    // For text-like artifacts (JSON, markdown, txt) embed the
    // contents directly as a text part so the judge reads them
    // verbatim. For media artifacts use inline_data + base64.
    let prompt = format!("{prompt_template}\n\n{rubric_text}");
    let mut parts = vec![Part::Text { text: prompt }];
    match artifact_kind(artifact_path) {
        ArtifactKind::Text => {
            let body = String::from_utf8(bytes).map_err(|e| {
                anyhow::anyhow!(
                    "text-like artifact {} contains invalid UTF-8: {e}",
                    artifact_path.display()
                )
            })?;
            parts.push(Part::Text {
                text: format!(
                    "\n--- ARTIFACT BEGIN ({}) ---\n{body}\n--- ARTIFACT END ---\n",
                    artifact_path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("artifact"),
                ),
            });
        }
        ArtifactKind::Media(mime) => {
            parts.push(Part::InlineData {
                inline_data: InlineData {
                    mime_type: mime.to_string(),
                    data: B64.encode(&bytes),
                },
            });
        }
    }

    let request = GenerateContentRequest {
        contents: vec![Content { parts }],
        generation_config: Some(GenerationConfig {
            // Lowest reasonable temperature — verdicts should be
            // stable across runs of identical inputs.
            temperature: Some(0.0),
            // Force JSON output — Gemini supports this directly.
            response_mime_type: Some("application/json".into()),
        }),
    };

    let url = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent?key={api_key}"
    );
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(180))
        .user_agent("colorwave-evals/0.1")
        .build()?;
    tracing::info!("Gemini judge credential source: {credential_source}");

    let resp = with_retries(|| client.post(&url).json(&request).send())?;

    let status = resp.status();
    let body: serde_json::Value = resp.json().context("parse Gemini response as JSON")?;

    if !status.is_success() {
        anyhow::bail!("Gemini {status}: {body}");
    }

    // Pull the first candidate's first text part. Gemini returns:
    //   { candidates: [ { content: { parts: [ { text: "..." } ] } } ] }
    let text = body
        .pointer("/candidates/0/content/parts/0/text")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            anyhow::anyhow!("Gemini response missing candidates[0].content.parts[0].text: {body}")
        })?;

    let parsed: VerdictPayload = serde_json::from_str(text)
        .with_context(|| format!("parse verdict JSON from Gemini text: {text:?}"))?;

    Ok(Verdict {
        pass: parsed.pass,
        score: parsed.score,
        rationale: parsed.rationale,
        backend: format!("gemini:{model}"),
        from_cache: false,
    })
}

/// Review an arbitrary artifact with a caller-provided prompt and return the
/// model's JSON object. Unlike `judge`, this is not reduced to pass/score only;
/// it is intended for developer-facing video observability reports.
pub fn review_artifact_json(artifact_path: &Path, prompt: &str) -> Result<serde_json::Value> {
    let (api_key, credential_source) = gemini_api_key()?;
    let model =
        std::env::var("COLORWAVE_EVALS_GEMINI_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_string());

    let bytes = std::fs::read(artifact_path)
        .with_context(|| format!("read artifact {}", artifact_path.display()))?;
    if bytes.len() > INLINE_LIMIT_BYTES {
        anyhow::bail!(
            "artifact {} is {} bytes, exceeds inline limit ({}MB). File API upload is not yet implemented",
            artifact_path.display(),
            bytes.len(),
            INLINE_LIMIT_BYTES / 1024 / 1024,
        );
    }

    let mut parts = vec![Part::Text {
        text: prompt.to_string(),
    }];
    match artifact_kind(artifact_path) {
        ArtifactKind::Text => {
            let body = String::from_utf8(bytes).map_err(|e| {
                anyhow::anyhow!(
                    "text-like artifact {} contains invalid UTF-8: {e}",
                    artifact_path.display()
                )
            })?;
            parts.push(Part::Text {
                text: format!(
                    "\n--- ARTIFACT BEGIN ({}) ---\n{body}\n--- ARTIFACT END ---\n",
                    artifact_path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("artifact"),
                ),
            });
        }
        ArtifactKind::Media(mime) => {
            parts.push(Part::InlineData {
                inline_data: InlineData {
                    mime_type: mime.to_string(),
                    data: B64.encode(&bytes),
                },
            });
        }
    }

    let request = GenerateContentRequest {
        contents: vec![Content { parts }],
        generation_config: Some(GenerationConfig {
            temperature: Some(0.0),
            response_mime_type: Some("application/json".into()),
        }),
    };

    let url = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent?key={api_key}"
    );
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(240))
        .user_agent("colorwave-evals/0.1")
        .build()?;
    tracing::info!("Gemini review credential source: {credential_source}");

    let resp = with_retries(|| client.post(&url).json(&request).send())?;
    let status = resp.status();
    let body: serde_json::Value = resp.json().context("parse Gemini response as JSON")?;
    if !status.is_success() {
        anyhow::bail!("Gemini {status}: {body}");
    }
    let text = body
        .pointer("/candidates/0/content/parts/0/text")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            anyhow::anyhow!("Gemini response missing candidates[0].content.parts[0].text: {body}")
        })?;
    let mut parsed: serde_json::Value = serde_json::from_str(text)
        .with_context(|| format!("parse review JSON from Gemini text: {text:?}"))?;
    if let Some(obj) = parsed.as_object_mut() {
        obj.insert(
            "_backend".into(),
            serde_json::Value::String(format!("gemini:{model}")),
        );
    }
    Ok(parsed)
}

fn gemini_api_key() -> Result<(String, &'static str)> {
    if let Some(key) = crate::local_secrets::get("GEMINI_API_KEY")
        .context("read GEMINI_API_KEY from local secret broker vault")?
        .filter(|key| !key.trim().is_empty())
    {
        return Ok((key, "local-secret-broker"));
    }
    if let Some(key) = crate::local_secrets::get("gemini")
        .context("read gemini from local secret broker vault")?
        .filter(|key| !key.trim().is_empty())
    {
        return Ok((key, "local-secret-broker"));
    }
    if let Ok(key) = std::env::var("GEMINI_API_KEY") {
        if !key.trim().is_empty() {
            return Ok((key, "env"));
        }
    }
    let vault_hint = crate::local_secrets::configured_path()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "<no platform config dir>".into());
    anyhow::bail!(
        "GEMINI_API_KEY not found in the local secret broker vault ({vault_hint}) \
         or process env. Save GEMINI_API_KEY in ColorWave's local secrets for \
         broker-first evals, or use `doppler run --` as a CI/team fallback."
    );
}

/// Tells the request builder how to embed the artifact: text-like
/// content goes into a `Part::Text` block (since Gemini's inline_data
/// rejects JSON / source); media content uses `Part::InlineData`
/// with the right MIME so multimodal reasoning kicks in.
enum ArtifactKind {
    Text,
    Media(&'static str),
}

fn artifact_kind(path: &Path) -> ArtifactKind {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        // Media — Gemini reasons over these natively.
        "mp4" | "m4v" => ArtifactKind::Media("video/mp4"),
        "webm" => ArtifactKind::Media("video/webm"),
        "mov" => ArtifactKind::Media("video/quicktime"),
        "png" => ArtifactKind::Media("image/png"),
        "jpg" | "jpeg" => ArtifactKind::Media("image/jpeg"),
        "webp" => ArtifactKind::Media("image/webp"),
        "gif" => ArtifactKind::Media("image/gif"),
        "wav" => ArtifactKind::Media("audio/wav"),
        "mp3" => ArtifactKind::Media("audio/mpeg"),
        "pdf" => ArtifactKind::Media("application/pdf"),
        // Text-like — embed verbatim so the judge can read the
        // structure rather than treat it as opaque bytes.
        "json" | "jsonc" | "txt" | "md" | "toml" | "yaml" | "yml" | "rs" | "ts" | "js" | "html"
        | "css" | "svelte" => ArtifactKind::Text,
        // Default to text — safer than failing the eval; the judge
        // will say so if the content isn't intelligible.
        _ => ArtifactKind::Text,
    }
}

/// Retry a request up to three times with exponential backoff on
/// 429 / 5xx. Other errors propagate immediately.
fn with_retries<F>(mut f: F) -> Result<reqwest::blocking::Response>
where
    F: FnMut() -> reqwest::Result<reqwest::blocking::Response>,
{
    let mut attempt: u32 = 0;
    loop {
        attempt += 1;
        match f() {
            Ok(r) => {
                let status = r.status();
                if status.as_u16() == 429 || status.is_server_error() {
                    if attempt >= 3 {
                        return Ok(r); // surface the last response
                    }
                    let delay = Duration::from_millis(500 * (1 << attempt));
                    tracing::warn!("Gemini {status}, retry {attempt}/3 in {:?}", delay);
                    std::thread::sleep(delay);
                    continue;
                }
                return Ok(r);
            }
            Err(e) => {
                if attempt >= 3 || !is_retryable_transport_err(&e) {
                    return Err(e.into());
                }
                let delay = Duration::from_millis(500 * (1 << attempt));
                tracing::warn!(
                    "Gemini transport err: {e}, retry {attempt}/3 in {:?}",
                    delay
                );
                std::thread::sleep(delay);
            }
        }
    }
}

fn is_retryable_transport_err(e: &reqwest::Error) -> bool {
    e.is_timeout() || e.is_connect() || e.is_request()
}

// ---------------------------------------------------------------------------
// Wire types
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct GenerateContentRequest {
    contents: Vec<Content>,
    #[serde(rename = "generationConfig", skip_serializing_if = "Option::is_none")]
    generation_config: Option<GenerationConfig>,
}

#[derive(Serialize)]
struct Content {
    parts: Vec<Part>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Part {
    Text {
        text: String,
    },
    InlineData {
        #[serde(rename = "inline_data")]
        inline_data: InlineData,
    },
}

#[derive(Serialize)]
struct InlineData {
    #[serde(rename = "mime_type")]
    mime_type: String,
    data: String,
}

#[derive(Serialize)]
struct GenerationConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(rename = "responseMimeType", skip_serializing_if = "Option::is_none")]
    response_mime_type: Option<String>,
}

/// What we expect the model to emit (verbatim, the prompt template
/// pins this shape). Extra fields tolerated.
#[derive(Deserialize)]
struct VerdictPayload {
    pass: bool,
    score: f32,
    rationale: String,
}
