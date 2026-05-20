//! Google Lyria 3 adapter — `RefConditionedMusicGen` cluster, the
//! Google-direct default for tier=draft / tier=hero music in
//! `commercial.yaml`.
//!
//! ## Wire format (per Google AI Studio docs, 2026-05-19)
//!
//! Lyria exposes two preview tiers. The pro tier renders longer
//! arrangements via a long-running operation; the clip tier returns a
//! shorter sample synchronously via `:predict`.
//!
//! ```text
//! POST https://generativelanguage.googleapis.com/v1beta/models/lyria-3-pro-preview:predictLongRunning?key=…
//! {
//!   "instances":[{"prompt":"…","negative_prompt":"…"}],
//!   "parameters":{"sample_count":1,"duration_seconds":30,"seed":42}
//! }
//! → { "name":"models/lyria-3-pro-preview/operations/<id>" }
//! GET <op>?key=…
//! → { "done":true,"response":{"predictions":[{"bytesBase64Encoded":"<wav>","mimeType":"audio/wav"}]} }
//! ```
//!
//! Clip tier is the same request shape against `lyria-3-clip-preview:predict`
//! and returns the predictions array inline (no operation).
//!
//! If the live API differs from this shape, follow what works and update
//! this comment. The `--dry-run` mode exercises the request-construction
//! path without making the call.
//!
//! ## Cost
//!
//! Lyria 3 Pro preview is approximately $0.06/min generated, Lyria 3
//! Clip preview ~$0.02/min. We bill the per-second average ($0.001/sec
//! pro, $0.0004/sec clip) — keeps budget gates honest without
//! under-charging long arrangements.

use serde::{Deserialize, Serialize};

use crate::backends::cache::{utc_now_iso8601, AssetCache, Manifest};
use crate::backends::music::{
    MusicResult, RefConditionedMusicGenBackend, RefConditionedMusicRequest, CLUSTER_REF_COND,
};
use crate::backends::{
    check_budget, mode_label, BackendCallOutcome, BackendError, CostEstimate, RunMode,
};

use super::client::{GoogleAiClient, IsOperationDone};

/// Pro-tier model name (long-running arrangements).
pub const MODEL_LYRIA_3_PRO: &str = "lyria-3-pro-preview";

/// Clip-tier model name (short samples, synchronous predict).
pub const MODEL_LYRIA_3_CLIP: &str = "lyria-3-clip-preview";

/// Per-second cost estimate for Lyria 3 Pro (USD). ~$0.06/min.
pub const PRICE_PER_SEC_PRO_USD: f32 = 0.001;

/// Per-second cost estimate for Lyria 3 Clip (USD). ~$0.024/min.
pub const PRICE_PER_SEC_CLIP_USD: f32 = 0.0004;

/// Default pro-tier provider id.
pub const PROVIDER_PRO: &str = "google-lyria-3-pro";

/// Default clip-tier provider id.
pub const PROVIDER_CLIP: &str = "google-lyria-3-clip";

/// One of the two Lyria 3 model tiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LyriaModel {
    /// Pro tier — `lyria-3-pro-preview`. Long-running arrangement,
    /// higher quality, slightly more expensive.
    Pro,
    /// Clip tier — `lyria-3-clip-preview`. Synchronous, short, cheap.
    /// Auto-selected for sub-10s requests when the policy says so.
    Clip,
}

impl LyriaModel {
    /// Model name used in the URL.
    pub fn name(self) -> &'static str {
        match self {
            LyriaModel::Pro => MODEL_LYRIA_3_PRO,
            LyriaModel::Clip => MODEL_LYRIA_3_CLIP,
        }
    }

    /// Per-second cost.
    pub fn price_per_sec(self) -> f32 {
        match self {
            LyriaModel::Pro => PRICE_PER_SEC_PRO_USD,
            LyriaModel::Clip => PRICE_PER_SEC_CLIP_USD,
        }
    }

    /// Provider id stored in manifests + cache keys.
    pub fn provider(self) -> &'static str {
        match self {
            LyriaModel::Pro => PROVIDER_PRO,
            LyriaModel::Clip => PROVIDER_CLIP,
        }
    }

    /// True if this tier uses `:predictLongRunning` and operation polling.
    /// Pro tier renders longer pieces and is async; clip tier is sync.
    pub fn is_long_running(self) -> bool {
        matches!(self, LyriaModel::Pro)
    }

    /// Parse from a backend-id alias.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "lyria" | "lyria-pro" | "lyria-3-pro" | "pro" | MODEL_LYRIA_3_PRO | PROVIDER_PRO => {
                Ok(LyriaModel::Pro)
            }
            "lyria-clip" | "lyria-3-clip" | "clip" | MODEL_LYRIA_3_CLIP | PROVIDER_CLIP => {
                Ok(LyriaModel::Clip)
            }
            other => Err(format!(
                "unknown Lyria model '{other}'. want one of: \
                 lyria|lyria-pro|lyria-3-pro, lyria-clip|lyria-3-clip"
            )),
        }
    }
}

/// Google Lyria 3 adapter.
#[derive(Debug, Clone)]
pub struct GoogleLyriaAdapter {
    client: GoogleAiClient,
    model: LyriaModel,
}

impl GoogleLyriaAdapter {
    /// Build from a pre-constructed client + a chosen model tier.
    pub fn new(client: GoogleAiClient, model: LyriaModel) -> Self {
        Self { client, model }
    }
}

impl RefConditionedMusicGenBackend for GoogleLyriaAdapter {
    fn name(&self) -> &'static str {
        self.model.provider()
    }

    fn estimate_cost(&self, request: &RefConditionedMusicRequest) -> CostEstimate {
        let cost = request.duration_secs.max(0.0) * self.model.price_per_sec();
        CostEstimate {
            provider: self.model.provider().into(),
            cost_usd: cost,
            explanation: format!(
                "{duration:.1}s × ${rate:.4}/s = ${cost:.4} ({model})",
                duration = request.duration_secs,
                rate = self.model.price_per_sec(),
                cost = cost,
                model = self.model.name(),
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

        let provider = self.model.provider();
        let request_hash = AssetCache::request_hash(provider, CLUSTER_REF_COND, request)?;
        let cache = self.client.cache();

        if let Some(manifest) = cache.hit(provider, &request_hash)? {
            let response: MusicResult = serde_json::from_value(manifest.response.clone())
                .map_err(|e| BackendError::Cache(format!("decode cached response: {e}")))?;
            return Ok(BackendCallOutcome {
                response,
                provider: provider.into(),
                request_hash,
                cached: true,
                cost_estimate_usd: 0.0,
                mode: mode_label(mode),
            });
        }

        if !mode.is_live() {
            let response = MusicResult {
                provider: provider.into(),
                audio_path: cache.asset_path(provider, &request_hash, "wav"),
                audio_bytes: 0,
                mime: "audio/wav".into(),
                model_variant: self.model.name().to_string(),
                prompt_sent: build_prompt(request),
                duration_secs: request.duration_secs,
            };
            return Ok(BackendCallOutcome {
                response,
                provider: provider.into(),
                request_hash,
                cached: false,
                cost_estimate_usd: estimate.cost_usd,
                mode: mode_label(mode),
            });
        }

        let body = build_body(request);
        let (bytes, mime) = if self.model.is_long_running() {
            let started: LyriaLongRunningStart =
                self.client.post_sync(self.model.name(), "predictLongRunning", &body)?;
            let op: LyriaOperation = self.client.poll_until_done(&started.name)?;
            if let Some(err) = op.error {
                return Err(BackendError::Transport(format!(
                    "lyria op {} failed (code {}): {}",
                    started.name, err.code, err.message
                )));
            }
            let pred = op
                .response
                .as_ref()
                .and_then(|r| r.predictions.first())
                .ok_or_else(|| {
                    BackendError::Decode(
                        "lyria op missing response.predictions[0]".into(),
                    )
                })?;
            decode_prediction(pred)?
        } else {
            let parsed: PredictResponse =
                self.client.post_sync(self.model.name(), "predict", &body)?;
            let pred = parsed
                .predictions
                .first()
                .ok_or_else(|| BackendError::Decode("lyria: empty predictions array".into()))?;
            decode_prediction(pred)?
        };

        let ext = mime_to_ext(&mime);
        let audio_path = cache.write_asset(provider, &request_hash, ext, &bytes)?;
        let result = MusicResult {
            provider: provider.into(),
            audio_path: audio_path.clone(),
            audio_bytes: bytes.len() as u64,
            mime,
            model_variant: self.model.name().to_string(),
            prompt_sent: body.instances[0].prompt.clone(),
            duration_secs: request.duration_secs,
        };

        let manifest = Manifest {
            version: 1,
            provider: provider.into(),
            cluster: CLUSTER_REF_COND.into(),
            request_hash: request_hash.clone(),
            request: serde_json::to_value(request)
                .map_err(|e| BackendError::Cache(format!("serialize request: {e}")))?,
            response: serde_json::to_value(&result)
                .map_err(|e| BackendError::Cache(format!("serialize response: {e}")))?,
            cost_estimate_usd: estimate.cost_usd,
            asset_path: Some(audio_path.display().to_string()),
            created_at: utc_now_iso8601(),
        };
        cache.store(&manifest)?;

        Ok(BackendCallOutcome {
            response: result,
            provider: provider.into(),
            request_hash,
            cached: false,
            cost_estimate_usd: estimate.cost_usd,
            mode: mode_label(mode),
        })
    }
}

fn build_prompt(request: &RefConditionedMusicRequest) -> String {
    match request.bpm {
        Some(bpm) if !request.prompt.to_ascii_lowercase().contains("bpm") => {
            format!("{} ({:.0} bpm)", request.prompt, bpm)
        }
        _ => request.prompt.clone(),
    }
}

fn build_body(request: &RefConditionedMusicRequest) -> LyriaBody {
    LyriaBody {
        instances: vec![LyriaInstance {
            prompt: build_prompt(request),
            negative_prompt: None,
        }],
        parameters: LyriaParameters {
            sample_count: 1,
            duration_seconds: request.duration_secs.max(1.0),
            seed: request.seed,
        },
    }
}

fn decode_prediction(pred: &Prediction) -> Result<(Vec<u8>, String), BackendError> {
    use crate::backends::util::base64_decode;
    let bytes = base64_decode(&pred.bytes_base64_encoded)
        .map_err(|e| BackendError::Decode(format!("lyria decode audio base64: {e}")))?;
    let mime = pred
        .mime_type
        .clone()
        .unwrap_or_else(|| "audio/wav".to_string());
    Ok((bytes, mime))
}

fn mime_to_ext(mime: &str) -> &'static str {
    let lower = mime.to_ascii_lowercase();
    if lower.contains("wav") {
        "wav"
    } else if lower.contains("mpeg") || lower.contains("mp3") {
        "mp3"
    } else if lower.contains("ogg") {
        "ogg"
    } else if lower.contains("flac") {
        "flac"
    } else {
        "wav"
    }
}

#[derive(Debug, Serialize)]
struct LyriaBody {
    instances: Vec<LyriaInstance>,
    parameters: LyriaParameters,
}

#[derive(Debug, Serialize)]
struct LyriaInstance {
    prompt: String,
    #[serde(rename = "negative_prompt", skip_serializing_if = "Option::is_none")]
    negative_prompt: Option<String>,
}

#[derive(Debug, Serialize)]
struct LyriaParameters {
    #[serde(rename = "sample_count")]
    sample_count: u32,
    #[serde(rename = "duration_seconds")]
    duration_seconds: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct LyriaLongRunningStart {
    name: String,
}

#[derive(Debug, Deserialize)]
struct LyriaOperation {
    #[serde(default)]
    done: bool,
    #[serde(default)]
    response: Option<LyriaOperationResponse>,
    #[serde(default)]
    error: Option<LyriaError>,
}

impl IsOperationDone for LyriaOperation {
    fn is_done(&self) -> bool {
        self.done
    }
}

#[derive(Debug, Deserialize)]
struct LyriaOperationResponse {
    #[serde(default)]
    predictions: Vec<Prediction>,
}

#[derive(Debug, Deserialize)]
struct PredictResponse {
    #[serde(default)]
    predictions: Vec<Prediction>,
}

#[derive(Debug, Deserialize)]
struct Prediction {
    #[serde(rename = "bytesBase64Encoded", alias = "bytes_base64_encoded")]
    bytes_base64_encoded: String,
    #[serde(default, rename = "mimeType", alias = "mime_type")]
    mime_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LyriaError {
    code: i32,
    message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh_cache() -> std::path::PathBuf {
        let tmp = std::env::temp_dir().join(format!(
            "gamut-google-lyria-{}",
            AssetCache::request_hash("seed", "seed", &"x").unwrap()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        tmp
    }

    fn stub_client() -> GoogleAiClient {
        GoogleAiClient::with_key("test-key", fresh_cache())
    }

    #[test]
    fn model_parse_aliases() {
        assert_eq!(LyriaModel::parse("lyria").unwrap(), LyriaModel::Pro);
        assert_eq!(LyriaModel::parse("lyria-pro").unwrap(), LyriaModel::Pro);
        assert_eq!(LyriaModel::parse("google-lyria-3-pro").unwrap(), LyriaModel::Pro);
        assert_eq!(LyriaModel::parse("clip").unwrap(), LyriaModel::Clip);
        assert_eq!(LyriaModel::parse("lyria-3-clip").unwrap(), LyriaModel::Clip);
        assert!(LyriaModel::parse("nope").is_err());
    }

    #[test]
    fn pro_tier_is_long_running_clip_is_not() {
        assert!(LyriaModel::Pro.is_long_running());
        assert!(!LyriaModel::Clip.is_long_running());
    }

    #[test]
    fn cost_scales_with_duration_and_tier() {
        let req = RefConditionedMusicRequest::new("ambient strings", 30.0);
        let pro = GoogleLyriaAdapter::new(stub_client(), LyriaModel::Pro).estimate_cost(&req);
        let clip = GoogleLyriaAdapter::new(stub_client(), LyriaModel::Clip).estimate_cost(&req);
        assert!(pro.cost_usd > clip.cost_usd);
        assert!((pro.cost_usd - 30.0 * PRICE_PER_SEC_PRO_USD).abs() < 1e-5);
        assert!((clip.cost_usd - 30.0 * PRICE_PER_SEC_CLIP_USD).abs() < 1e-5);
    }

    #[test]
    fn empty_prompt_rejected() {
        let adapter = GoogleLyriaAdapter::new(stub_client(), LyriaModel::Pro);
        let req = RefConditionedMusicRequest::new("   ", 5.0);
        assert!(matches!(
            adapter.generate(&req, RunMode::DryRun).unwrap_err(),
            BackendError::InvalidRequest(_)
        ));
    }

    #[test]
    fn zero_duration_rejected() {
        let adapter = GoogleLyriaAdapter::new(stub_client(), LyriaModel::Pro);
        let req = RefConditionedMusicRequest::new("ambient", 0.0);
        assert!(matches!(
            adapter.generate(&req, RunMode::DryRun).unwrap_err(),
            BackendError::InvalidRequest(_)
        ));
    }

    #[test]
    fn dry_run_emits_request_shape_no_network() {
        let adapter = GoogleLyriaAdapter::new(stub_client(), LyriaModel::Pro);
        let mut req = RefConditionedMusicRequest::new("cinematic strings", 8.0);
        req.bpm = Some(90.0);
        let out = adapter.generate(&req, RunMode::DryRun).unwrap();
        assert_eq!(out.mode, "dry-run");
        assert_eq!(out.response.provider, PROVIDER_PRO);
        assert_eq!(out.response.audio_bytes, 0);
        assert_eq!(out.response.model_variant, MODEL_LYRIA_3_PRO);
        assert!(out.response.prompt_sent.contains("90 bpm"));
    }

    #[test]
    fn build_prompt_adds_bpm_when_missing() {
        let mut req = RefConditionedMusicRequest::new("ambient strings", 5.0);
        req.bpm = Some(110.0);
        assert_eq!(build_prompt(&req), "ambient strings (110 bpm)");
    }

    #[test]
    fn build_prompt_preserves_existing_bpm() {
        let mut req = RefConditionedMusicRequest::new("driving 130 BPM techno", 5.0);
        req.bpm = Some(120.0);
        assert_eq!(build_prompt(&req), "driving 130 BPM techno");
    }

    #[test]
    fn body_shape_matches_google_wire() {
        let mut req = RefConditionedMusicRequest::new("ambient strings", 12.0);
        req.bpm = Some(95.0);
        req.seed = Some(42);
        let body = build_body(&req);
        let v = serde_json::to_value(&body).unwrap();
        assert!(v["instances"][0]["prompt"].as_str().unwrap().contains("95 bpm"));
        assert_eq!(v["parameters"]["sample_count"], 1);
        assert_eq!(v["parameters"]["duration_seconds"], 12.0);
        assert_eq!(v["parameters"]["seed"], 42);
    }

    #[test]
    fn body_omits_seed_when_unset() {
        let req = RefConditionedMusicRequest::new("ambient strings", 12.0);
        let body = build_body(&req);
        let v = serde_json::to_value(&body).unwrap();
        assert!(v["parameters"].get("seed").is_none());
    }

    #[test]
    fn mime_to_ext_handles_common_audio() {
        assert_eq!(mime_to_ext("audio/wav"), "wav");
        assert_eq!(mime_to_ext("audio/mpeg"), "mp3");
        assert_eq!(mime_to_ext("audio/ogg"), "ogg");
        assert_eq!(mime_to_ext("audio/flac"), "flac");
        assert_eq!(mime_to_ext("application/octet-stream"), "wav");
    }

    #[test]
    fn decode_prediction_handles_alias_keys() {
        // Both camelCase and snake_case must decode — Google has switched
        // serialization on existing models before.
        let body = r#"{
            "predictions": [{ "bytes_base64_encoded": "aGVsbG8=", "mime_type": "audio/wav" }]
        }"#;
        let parsed: PredictResponse = serde_json::from_str(body).unwrap();
        let (bytes, mime) = decode_prediction(&parsed.predictions[0]).unwrap();
        assert_eq!(bytes, b"hello");
        assert_eq!(mime, "audio/wav");

        let body2 = r#"{
            "predictions": [{ "bytesBase64Encoded": "aGVsbG8=", "mimeType": "audio/wav" }]
        }"#;
        let parsed2: PredictResponse = serde_json::from_str(body2).unwrap();
        let (bytes2, mime2) = decode_prediction(&parsed2.predictions[0]).unwrap();
        assert_eq!(bytes2, b"hello");
        assert_eq!(mime2, "audio/wav");
    }

    #[test]
    fn over_budget_request_is_rejected() {
        let adapter = GoogleLyriaAdapter::new(stub_client(), LyriaModel::Pro);
        let req = RefConditionedMusicRequest::new("ambient", 60.0);
        let err = adapter
            .generate(&req, RunMode::Live { max_cost_usd: 0.001 })
            .unwrap_err();
        assert!(matches!(err, BackendError::OverBudget { .. }));
    }
}
