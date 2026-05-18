//! Fal Wan-T2V adapter — `Txt2VidGen` cluster.
//!
//! Wraps `fal-ai/wan-t2v` (Alibaba's Wan 2.x text-to-video model
//! hosted on Fal). Cheap, fast, 5-second 1280×720 clips at 16fps from
//! plain text prompts.
//!
//! Two-step flow (identical to MusicGen):
//! 1. POST the prompt to `fal.run/fal-ai/wan-t2v` — synchronous,
//!    returns JSON with `video.url`.
//! 2. GET the asset URL — returns the actual MP4 bytes.
//!
//! Cost: Fal's published rate for `wan-t2v` is around $0.05-0.10 per
//! 5-second clip. We estimate conservatively at $0.10 per clip until
//! the actual billing surfaces a tighter number.

use crate::backends::cache::{utc_now_iso8601, AssetCache, Manifest};
use crate::backends::fal::{FalClient, PROVIDER_PREFIX};
use crate::backends::video::{
    Txt2VidGenBackend, Txt2VidRequest, VideoResult, CLUSTER_TXT2VID,
};
use crate::backends::{
    check_budget, mode_label, BackendCallOutcome, BackendError, CostEstimate, RunMode,
};
use crate::prompts::resolve_negative_prompt;
use serde::{Deserialize, Serialize};

/// Provider id.
pub const PROVIDER: &str = "fal-wan-t2v";

/// Fal model path.
pub const MODEL_PATH: &str = "fal-ai/wan-t2v";

/// Per-clip cost estimate (USD). Wan-T2V's actual price isn't
/// per-second; one call yields one clip up to its max duration.
pub const PRICE_PER_CLIP_USD: f32 = 0.10;

/// Default output width Wan returns for a `{"prompt": "..."}` call.
pub const DEFAULT_WIDTH: u32 = 1280;
/// Default output height.
pub const DEFAULT_HEIGHT: u32 = 720;
/// Default frame rate Wan emits.
pub const DEFAULT_FPS: u32 = 16;

/// Fal Wan-T2V adapter.
#[derive(Debug, Clone)]
pub struct FalWanT2vAdapter {
    client: FalClient,
}

impl FalWanT2vAdapter {
    /// Build from a pre-constructed client.
    pub fn new(client: FalClient) -> Self {
        Self { client }
    }
}

impl Txt2VidGenBackend for FalWanT2vAdapter {
    fn name(&self) -> &'static str {
        PROVIDER
    }

    fn estimate_cost(&self, _: &Txt2VidRequest) -> CostEstimate {
        CostEstimate {
            provider: PROVIDER.into(),
            cost_usd: PRICE_PER_CLIP_USD,
            explanation: format!("${PRICE_PER_CLIP_USD:.2}/clip (conservative)"),
        }
    }

    fn generate(
        &self,
        request: &Txt2VidRequest,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<VideoResult>, BackendError> {
        if request.prompt.trim().is_empty() {
            return Err(BackendError::InvalidRequest("prompt is empty".into()));
        }

        let estimate = self.estimate_cost(request);
        check_budget(&estimate, mode)?;

        let request_hash = AssetCache::request_hash(PROVIDER, CLUSTER_TXT2VID, request)?;
        let cache = self.client.cache();

        // Cache hit.
        if let Some(manifest) = cache.hit(PROVIDER, &request_hash)? {
            let response: VideoResult = serde_json::from_value(manifest.response.clone())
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
            let response = VideoResult {
                provider: PROVIDER.into(),
                video_path: cache.asset_path(PROVIDER, &request_hash, "mp4"),
                video_bytes: 0,
                mime: "video/mp4".into(),
                duration_secs: request.duration_secs,
                width: DEFAULT_WIDTH,
                height: DEFAULT_HEIGHT,
                prompt_sent: request.prompt.clone(),
                seed_used: request.seed,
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

        // Live: 1) gen, 2) fetch.
        let body = build_body(request);
        let parsed: FalWanResponse = self.client.post_sync(MODEL_PATH, &body)?;
        let video_url = parsed.video.url.clone();
        let video_bytes_raw = self.client.fetch_asset(&video_url)?;
        let video_path = cache.write_asset(PROVIDER, &request_hash, "mp4", &video_bytes_raw)?;
        let video_bytes = video_bytes_raw.len() as u64;

        let result = VideoResult {
            provider: PROVIDER.into(),
            video_path: video_path.clone(),
            video_bytes,
            mime: parsed
                .video
                .content_type
                .unwrap_or_else(|| "video/mp4".into()),
            duration_secs: request.duration_secs,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            prompt_sent: request.prompt.clone(),
            seed_used: parsed.seed.or(request.seed),
        };

        let manifest = Manifest {
            version: 1,
            provider: PROVIDER.into(),
            cluster: CLUSTER_TXT2VID.into(),
            request_hash: request_hash.clone(),
            request: serde_json::to_value(request).map_err(|e| {
                BackendError::Cache(format!("serialize request for cache: {e}"))
            })?,
            response: serde_json::to_value(&result).map_err(|e| {
                BackendError::Cache(format!("serialize response for cache: {e}"))
            })?,
            cost_estimate_usd: estimate.cost_usd,
            asset_path: Some(video_path.display().to_string()),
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

/// Build the JSON body sent to Fal. Pre-fills `negative_prompt` with
/// the canonical default (merged with any caller-supplied addition)
/// per wb-ynn0 — agents never have to remember the standard negatives.
fn build_body(request: &Txt2VidRequest) -> FalWanBody {
    FalWanBody {
        prompt: request.prompt.clone(),
        negative_prompt: resolve_negative_prompt(
            request.negative_prompt.as_deref(),
            request.apply_default_negatives,
        ),
        seed: request.seed,
        aspect_ratio: request.aspect_ratio.clone(),
    }
}

// === Fal wire shapes ===

#[derive(Debug, Clone, Serialize)]
struct FalWanBody {
    prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    negative_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<u64>,
    aspect_ratio: String,
}

#[derive(Debug, Clone, Deserialize)]
struct FalWanResponse {
    /// Fal returns the video under `video` (vs `audio_url` on MusicGen).
    #[serde(alias = "video_url")]
    video: FalVideoFile,
    #[serde(default)]
    seed: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
struct FalVideoFile {
    url: String,
    #[serde(default)]
    content_type: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    file_name: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh_cache() -> std::path::PathBuf {
        let tmp = std::env::temp_dir().join(format!(
            "gamut-fal-wan-t2v-{}",
            AssetCache::request_hash("seed", "seed", &"x").unwrap()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        tmp
    }

    #[test]
    fn provider_id_namespaced() {
        assert!(PROVIDER.starts_with(PROVIDER_PREFIX));
    }

    #[test]
    fn empty_prompt_rejected() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalWanT2vAdapter::new(client);
        let req = Txt2VidRequest::new("   ");
        assert!(matches!(
            adapter.generate(&req, RunMode::DryRun).unwrap_err(),
            BackendError::InvalidRequest(_)
        ));
    }

    #[test]
    fn cost_estimate_constant_per_clip() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalWanT2vAdapter::new(client);
        let a = adapter.estimate_cost(&Txt2VidRequest::new("short"));
        let b = adapter.estimate_cost(&Txt2VidRequest {
            duration_secs: 30.0,
            ..Txt2VidRequest::new("long")
        });
        assert!((a.cost_usd - b.cost_usd).abs() < 1e-6);
        assert!((a.cost_usd - PRICE_PER_CLIP_USD).abs() < 1e-6);
    }

    #[test]
    fn dry_run_emits_request_shape_no_network() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalWanT2vAdapter::new(client.clone());
        let req = Txt2VidRequest::new("a saguaro field at dawn");
        let out = adapter.generate(&req, RunMode::DryRun).unwrap();
        assert_eq!(out.mode, "dry-run");
        assert_eq!(out.response.provider, PROVIDER);
        assert_eq!(out.response.width, DEFAULT_WIDTH);
        assert_eq!(out.response.height, DEFAULT_HEIGHT);
        assert!(out.response.video_path.to_string_lossy().ends_with(".mp4"));
        assert!(client
            .cache()
            .hit(PROVIDER, &out.request_hash)
            .unwrap()
            .is_none());
    }

    #[test]
    fn over_budget_request_is_rejected() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalWanT2vAdapter::new(client);
        let req = Txt2VidRequest::new("test");
        let err = adapter
            .generate(&req, RunMode::Live { max_cost_usd: 0.01 })
            .unwrap_err();
        assert!(matches!(err, BackendError::OverBudget { .. }));
    }

    #[test]
    fn fal_response_decodes_minimal_payload() {
        let body = r#"{
            "video": {
                "url": "https://fal-cdn.example/wan/abc.mp4",
                "content_type": "application/octet-stream",
                "file_name": "abc.mp4"
            },
            "seed": 1177640101
        }"#;
        let parsed: FalWanResponse = serde_json::from_str(body).unwrap();
        assert_eq!(parsed.video.url, "https://fal-cdn.example/wan/abc.mp4");
        assert_eq!(parsed.seed, Some(1177640101));
    }

    #[test]
    fn body_pre_fills_default_negative_prompt() {
        use crate::prompts::DEFAULT_NEGATIVE_PROMPT;
        let req = Txt2VidRequest::new("a saguaro field at dawn");
        let body = build_body(&req);
        assert_eq!(body.negative_prompt.as_deref(), Some(DEFAULT_NEGATIVE_PROMPT));
    }

    #[test]
    fn body_merges_caller_negative_prompt_with_default() {
        use crate::prompts::DEFAULT_NEGATIVE_PROMPT;
        let mut req = Txt2VidRequest::new("a saguaro field at dawn");
        req.negative_prompt = Some("ugly, deformed".into());
        let body = build_body(&req);
        let np = body.negative_prompt.expect("negative_prompt set");
        assert!(np.starts_with(DEFAULT_NEGATIVE_PROMPT));
        assert!(np.ends_with(", ugly, deformed"));
    }

    #[test]
    fn fal_response_falls_back_to_video_url_alias() {
        let body = r#"{
            "video_url": {
                "url": "https://example.com/x.mp4",
                "content_type": "video/mp4"
            }
        }"#;
        let parsed: FalWanResponse = serde_json::from_str(body).unwrap();
        assert_eq!(parsed.video.url, "https://example.com/x.mp4");
    }
}
