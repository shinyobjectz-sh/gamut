//! Fal MusicGen adapter — `RefConditionedMusicGen` cluster.
//!
//! Wraps `fal-ai/musicgen` on Fal's sync endpoint. Two-step flow:
//! 1. POST the prompt to `fal.run/fal-ai/musicgen` — blocks until the
//!    gen completes, returns JSON with an `audio_file.url`.
//! 2. GET the asset URL — returns the actual WAV bytes.
//!
//! Cached as a single binary alongside its manifest. Identical requests
//! hit cache and skip both round-trips.
//!
//! ## Cost
//!
//! Fal bills MusicGen per second of generated audio. We estimate
//! conservatively at $0.005/sec — actual billing varies by model
//! variant; the agent can read the manifest's `cost_estimate_usd`
//! after a real call to refine.

use crate::backends::cache::{utc_now_iso8601, AssetCache, Manifest};
use crate::backends::fal::{FalClient, PROVIDER_PREFIX};
use crate::backends::music::{
    MusicResult, RefConditionedMusicGenBackend, RefConditionedMusicRequest, CLUSTER_REF_COND,
};
use crate::backends::{
    check_budget, mode_label, BackendCallOutcome, BackendError, CostEstimate, RunMode,
};
use serde::{Deserialize, Serialize};

/// Provider id stored in manifests + cache keys.
pub const PROVIDER: &str = "fal-musicgen";

/// Fal model path (relative to `fal.run/`).
pub const MODEL_PATH: &str = "fal-ai/musicgen";

/// Default model variant. `stereo-large` is the highest-quality option
/// MusicGen exposes via Fal; `stereo-medium` and `melody-large` are
/// alternatives.
pub const DEFAULT_VARIANT: &str = "stereo-large";

/// Conservative per-second cost estimate (USD). Real billing varies by
/// variant + tier.
pub const PRICE_PER_SEC_USD: f32 = 0.005;

/// Fal MusicGen adapter. Cloned cheaply from a shared `FalClient`.
#[derive(Debug, Clone)]
pub struct FalMusicGenAdapter {
    client: FalClient,
}

impl FalMusicGenAdapter {
    /// Build from a pre-constructed client.
    pub fn new(client: FalClient) -> Self {
        Self { client }
    }
}

impl RefConditionedMusicGenBackend for FalMusicGenAdapter {
    fn name(&self) -> &'static str {
        PROVIDER
    }

    fn estimate_cost(&self, request: &RefConditionedMusicRequest) -> CostEstimate {
        let cost = request.duration_secs.max(0.0) * PRICE_PER_SEC_USD;
        CostEstimate {
            provider: PROVIDER.into(),
            cost_usd: cost,
            explanation: format!(
                "{:.1}s × ${PRICE_PER_SEC_USD:.4}/sec (approximate)",
                request.duration_secs
            ),
        }
    }

    fn generate(
        &self,
        request: &RefConditionedMusicRequest,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<MusicResult>, BackendError> {
        if request.prompt.trim().is_empty() {
            return Err(BackendError::InvalidRequest("prompt is empty".into()));
        }
        if request.duration_secs <= 0.0 {
            return Err(BackendError::InvalidRequest(
                "duration_secs must be > 0".into(),
            ));
        }

        let estimate = self.estimate_cost(request);
        check_budget(&estimate, mode)?;

        let request_hash = AssetCache::request_hash(PROVIDER, CLUSTER_REF_COND, request)?;
        let cache = self.client.cache();
        let variant = request
            .model_variant
            .clone()
            .unwrap_or_else(|| DEFAULT_VARIANT.into());

        // Cache hit.
        if let Some(manifest) = cache.hit(PROVIDER, &request_hash)? {
            let response: MusicResult = serde_json::from_value(manifest.response.clone())
                .map_err(|e| BackendError::Cache(format!("decode cached response: {e}")))?;
            return Ok(BackendCallOutcome {
                response,
                provider: PROVIDER.into(),
                request_hash,
                cached: true,
                cost_estimate_usd: 0.0,
                mode: mode_label(mode),
            });
        }

        // Dry-run.
        if !mode.is_live() {
            let response = MusicResult {
                provider: PROVIDER.into(),
                audio_path: cache.asset_path(PROVIDER, &request_hash, "wav"),
                audio_bytes: 0,
                mime: "audio/wav".into(),
                model_variant: variant,
                prompt_sent: build_prompt(request),
                duration_secs: request.duration_secs,
            };
            return Ok(BackendCallOutcome {
                response,
                provider: PROVIDER.into(),
                request_hash,
                cached: false,
                cost_estimate_usd: estimate.cost_usd,
                mode: mode_label(mode),
            });
        }

        // Live: 1) gen request, 2) fetch audio URL.
        let body = FalMusicGenBody {
            prompt: build_prompt(request),
            model_version: variant.clone(),
            duration: request.duration_secs.round() as u32,
            seed: request.seed,
        };

        let parsed: FalMusicGenResponse = self.client.post_sync(MODEL_PATH, &body)?;
        let audio_url = parsed.audio_url.url.clone();
        // Fal sometimes labels the audio as `application/octet-stream` even
        // though the file is a WAV. Fall back to the file_name extension
        // when content_type is unhelpful.
        let ext = parsed
            .audio_url
            .file_name
            .as_deref()
            .and_then(|n| n.rsplit('.').next())
            .map(ext_normalize)
            .unwrap_or_else(|| {
                mime_to_ext(parsed.audio_url.content_type.as_deref().unwrap_or("audio/wav"))
            });
        let mime = parsed
            .audio_url
            .content_type
            .clone()
            .unwrap_or_else(|| format!("audio/{ext}"));

        let audio_bytes = self.client.fetch_asset(&audio_url)?;
        let audio_path = cache.write_asset(PROVIDER, &request_hash, ext, &audio_bytes)?;

        let result = MusicResult {
            provider: PROVIDER.into(),
            audio_path: audio_path.clone(),
            audio_bytes: audio_bytes.len() as u64,
            mime,
            model_variant: variant,
            prompt_sent: body.prompt.clone(),
            duration_secs: request.duration_secs,
        };

        let manifest = Manifest {
            version: 1,
            provider: PROVIDER.into(),
            cluster: CLUSTER_REF_COND.into(),
            request_hash: request_hash.clone(),
            request: serde_json::to_value(request).map_err(|e| {
                BackendError::Cache(format!("serialize request for cache: {e}"))
            })?,
            response: serde_json::to_value(&result).map_err(|e| {
                BackendError::Cache(format!("serialize response for cache: {e}"))
            })?,
            cost_estimate_usd: estimate.cost_usd,
            asset_path: Some(audio_path.display().to_string()),
            created_at: utc_now_iso8601(),
        };
        cache.store(&manifest)?;

        Ok(BackendCallOutcome {
            response: result,
            provider: PROVIDER.into(),
            request_hash,
            cached: false,
            cost_estimate_usd: estimate.cost_usd,
            mode: mode_label(mode),
        })
    }
}

/// Compose the prompt MusicGen receives. Embeds the BPM as free text
/// (MusicGen treats "120 bpm" in the prompt as a soft constraint) since
/// the underlying model doesn't have a structured BPM field.
fn build_prompt(request: &RefConditionedMusicRequest) -> String {
    match request.bpm {
        Some(bpm) if !request.prompt.to_ascii_lowercase().contains("bpm") => {
            format!("{} ({:.0} bpm)", request.prompt, bpm)
        }
        _ => request.prompt.clone(),
    }
}

fn mime_to_ext(mime: &str) -> &'static str {
    if mime.contains("wav") {
        "wav"
    } else if mime.contains("mpeg") || mime.contains("mp3") {
        "mp3"
    } else if mime.contains("ogg") {
        "ogg"
    } else if mime.contains("flac") {
        "flac"
    } else {
        "audio"
    }
}

/// Normalize a file-name extension to one of the known audio types.
fn ext_normalize(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "wav" => "wav",
        "mp3" => "mp3",
        "ogg" => "ogg",
        "flac" => "flac",
        _ => "audio",
    }
}

// === Fal wire shapes ===

#[derive(Debug, Clone, Serialize)]
struct FalMusicGenBody {
    prompt: String,
    /// `stereo-large`, `stereo-medium`, `melody-large`, etc.
    model_version: String,
    /// Seconds of audio to generate. Fal accepts integers.
    duration: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
struct FalMusicGenResponse {
    /// Fal's MusicGen output field. Despite the name, it's a wrapped
    /// file descriptor with `url` + `content_type` + `file_name`. We
    /// also accept `audio_file` as a fallback to survive future
    /// renames.
    #[serde(alias = "audio_file")]
    audio_url: FalAudioFile,
}

#[derive(Debug, Clone, Deserialize)]
struct FalAudioFile {
    url: String,
    #[serde(default)]
    content_type: Option<String>,
    #[serde(default)]
    file_name: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::fal::FalClient;

    fn fresh_cache() -> std::path::PathBuf {
        let tmp = std::env::temp_dir().join(format!(
            "gamut-fal-musicgen-{}",
            AssetCache::request_hash("seed", "seed", &"x").unwrap()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        tmp
    }

    #[test]
    fn provider_constants_consistent() {
        assert!(PROVIDER.starts_with(PROVIDER_PREFIX));
        assert!(MODEL_PATH.starts_with("fal-ai/"));
    }

    #[test]
    fn estimate_scales_with_duration() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalMusicGenAdapter::new(client);
        let short = adapter.estimate_cost(&RefConditionedMusicRequest::new("x", 5.0));
        let long = adapter.estimate_cost(&RefConditionedMusicRequest::new("x", 30.0));
        assert!(long.cost_usd > short.cost_usd);
        // 30s × $0.005/sec = $0.15
        assert!((long.cost_usd - 0.15).abs() < 0.01);
    }

    #[test]
    fn empty_prompt_rejected() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalMusicGenAdapter::new(client);
        let req = RefConditionedMusicRequest::new("   ", 5.0);
        assert!(matches!(
            adapter.generate(&req, RunMode::DryRun).unwrap_err(),
            BackendError::InvalidRequest(_)
        ));
    }

    #[test]
    fn zero_duration_rejected() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalMusicGenAdapter::new(client);
        let req = RefConditionedMusicRequest::new("ambient", 0.0);
        assert!(matches!(
            adapter.generate(&req, RunMode::DryRun).unwrap_err(),
            BackendError::InvalidRequest(_)
        ));
    }

    #[test]
    fn dry_run_emits_request_shape_no_network() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalMusicGenAdapter::new(client.clone());
        let mut req = RefConditionedMusicRequest::new("cinematic strings", 8.0);
        req.bpm = Some(90.0);
        let out = adapter.generate(&req, RunMode::DryRun).unwrap();
        assert_eq!(out.mode, "dry-run");
        assert_eq!(out.response.provider, PROVIDER);
        assert_eq!(out.response.audio_bytes, 0);
        assert_eq!(out.response.model_variant, DEFAULT_VARIANT);
        assert!(out.response.prompt_sent.contains("90 bpm"));
        // Cache stays empty.
        assert!(client
            .cache()
            .hit(PROVIDER, &out.request_hash)
            .unwrap()
            .is_none());
    }

    #[test]
    fn build_prompt_adds_bpm_when_missing() {
        let mut req = RefConditionedMusicRequest::new("ambient strings", 5.0);
        req.bpm = Some(120.0);
        assert_eq!(
            build_prompt(&req),
            "ambient strings (120 bpm)".to_string()
        );
    }

    #[test]
    fn build_prompt_preserves_existing_bpm_in_text() {
        let mut req = RefConditionedMusicRequest::new("ambient strings 130 BPM driving", 5.0);
        req.bpm = Some(120.0);
        // We don't double-stamp BPM if it's already mentioned.
        assert_eq!(build_prompt(&req), "ambient strings 130 BPM driving");
    }

    #[test]
    fn mime_to_ext_picks_known_audio() {
        assert_eq!(mime_to_ext("audio/wav"), "wav");
        assert_eq!(mime_to_ext("audio/mpeg"), "mp3");
        assert_eq!(mime_to_ext("audio/ogg"), "ogg");
        assert_eq!(mime_to_ext("audio/flac"), "flac");
        assert_eq!(mime_to_ext("application/octet-stream"), "audio");
    }

    #[test]
    fn fal_response_decodes_audio_url_field() {
        let body = r#"{
            "audio_url": {
                "url": "https://fal-cdn.example/musicgen/abc123.wav",
                "content_type": "application/octet-stream",
                "file_name": "abc123.wav",
                "file_size": 640000
            }
        }"#;
        let parsed: FalMusicGenResponse = serde_json::from_str(body).unwrap();
        assert_eq!(parsed.audio_url.url, "https://fal-cdn.example/musicgen/abc123.wav");
        assert_eq!(parsed.audio_url.file_name.as_deref(), Some("abc123.wav"));
    }

    #[test]
    fn fal_response_falls_back_to_audio_file_alias() {
        let body = r#"{
            "audio_file": {
                "url": "https://example.com/x.wav",
                "content_type": "audio/wav"
            }
        }"#;
        let parsed: FalMusicGenResponse = serde_json::from_str(body).unwrap();
        assert_eq!(parsed.audio_url.url, "https://example.com/x.wav");
    }

    #[test]
    fn ext_normalize_handles_known_types() {
        assert_eq!(ext_normalize("WAV"), "wav");
        assert_eq!(ext_normalize("mp3"), "mp3");
        assert_eq!(ext_normalize("nope"), "audio");
    }
}
