//! Fal Wan-I2V adapter — `Img2VidGen` cluster.
//!
//! Wraps `fal-ai/wan-i2v` — image-to-video, takes a still URL + motion
//! prompt, returns an animated 5-second MP4. Same provider family as
//! `wan-t2v` so output framing matches.
//!
//! Cost: ~$0.10 per clip (conservative).

use crate::backends::cache::{utc_now_iso8601, AssetCache, Manifest};
use crate::backends::fal::FalClient;
use crate::backends::video::{
    Img2VidGenBackend, Img2VidRequest, VideoResult, CLUSTER_IMG2VID,
};
use crate::backends::{
    check_budget, mode_label, BackendCallOutcome, BackendError, CostEstimate, RunMode,
};
use crate::prompts::resolve_negative_prompt;
use serde::{Deserialize, Serialize};

/// Provider id.
pub const PROVIDER: &str = "fal-wan-i2v";

/// Fal model path.
pub const MODEL_PATH: &str = "fal-ai/wan-i2v";

/// Per-clip cost estimate (USD).
pub const PRICE_PER_CLIP_USD: f32 = 0.10;

/// Default output dimensions Wan-i2v returns.
pub const DEFAULT_WIDTH: u32 = 1280;
/// Default output height.
pub const DEFAULT_HEIGHT: u32 = 720;

/// Fal Wan-i2v adapter.
#[derive(Debug, Clone)]
pub struct FalWanI2vAdapter {
    client: FalClient,
}

impl FalWanI2vAdapter {
    /// Build from a pre-constructed client.
    pub fn new(client: FalClient) -> Self {
        Self { client }
    }
}

impl Img2VidGenBackend for FalWanI2vAdapter {
    fn name(&self) -> &'static str {
        PROVIDER
    }

    fn estimate_cost(&self, _: &Img2VidRequest) -> CostEstimate {
        CostEstimate {
            provider: PROVIDER.into(),
            cost_usd: PRICE_PER_CLIP_USD,
            explanation: format!("${PRICE_PER_CLIP_USD:.2}/clip (conservative)"),
        }
    }

    fn generate(
        &self,
        request: &Img2VidRequest,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<VideoResult>, BackendError> {
        if request.prompt.trim().is_empty() {
            return Err(BackendError::InvalidRequest("prompt is empty".into()));
        }
        if request.image.trim().is_empty() {
            return Err(BackendError::InvalidRequest("image url/path is empty".into()));
        }

        let estimate = self.estimate_cost(request);
        check_budget(&estimate, mode)?;

        let request_hash = AssetCache::request_hash(PROVIDER, CLUSTER_IMG2VID, request)?;
        let cache = self.client.cache();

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

        let body = build_body(request);
        let parsed: FalWanI2vResponse = self.client.post_sync(MODEL_PATH, &body)?;
        let video_url = parsed.video.url.clone();
        let video_bytes_raw = self.client.fetch_asset(&video_url)?;
        let video_path = cache.write_asset(PROVIDER, &request_hash, "mp4", &video_bytes_raw)?;
        let video_bytes = video_bytes_raw.len() as u64;

        let result = VideoResult {
            provider: PROVIDER.into(),
            video_path: video_path.clone(),
            video_bytes,
            mime: parsed.video.content_type.unwrap_or_else(|| "video/mp4".into()),
            duration_secs: request.duration_secs,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            prompt_sent: request.prompt.clone(),
            seed_used: parsed.seed.or(request.seed),
        };

        let manifest = Manifest {
            version: 1,
            provider: PROVIDER.into(),
            cluster: CLUSTER_IMG2VID.into(),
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
fn build_body(request: &Img2VidRequest) -> FalWanI2vBody {
    FalWanI2vBody {
        prompt: request.prompt.clone(),
        image_url: request.image.clone(),
        negative_prompt: resolve_negative_prompt(
            request.negative_prompt.as_deref(),
            request.apply_default_negatives,
        ),
        seed: request.seed,
    }
}

#[derive(Debug, Serialize)]
struct FalWanI2vBody {
    prompt: String,
    image_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    negative_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct FalWanI2vResponse {
    #[serde(alias = "video_url")]
    video: FalVideoFile,
    #[serde(default)]
    seed: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct FalVideoFile {
    url: String,
    #[serde(default)]
    content_type: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh_cache() -> std::path::PathBuf {
        let tmp = std::env::temp_dir().join(format!(
            "gamut-fal-wan-i2v-{}",
            AssetCache::request_hash("seed", "seed", &"x").unwrap()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        tmp
    }

    #[test]
    fn empty_prompt_or_image_rejected() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalWanI2vAdapter::new(client);
        assert!(matches!(
            adapter
                .generate(&Img2VidRequest::new("https://example.com/x.png", ""), RunMode::DryRun)
                .unwrap_err(),
            BackendError::InvalidRequest(_)
        ));
        assert!(matches!(
            adapter
                .generate(&Img2VidRequest::new("", "push in"), RunMode::DryRun)
                .unwrap_err(),
            BackendError::InvalidRequest(_)
        ));
    }

    #[test]
    fn dry_run_emits_request_shape() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalWanI2vAdapter::new(client.clone());
        let req = Img2VidRequest::new("https://example.com/car.png", "slow push in");
        let out = adapter.generate(&req, RunMode::DryRun).unwrap();
        assert_eq!(out.mode, "dry-run");
        assert_eq!(out.response.provider, PROVIDER);
        assert_eq!(out.response.width, DEFAULT_WIDTH);
        assert!(out.response.video_path.to_string_lossy().ends_with(".mp4"));
    }

    #[test]
    fn body_pre_fills_default_negative_prompt() {
        use crate::prompts::DEFAULT_NEGATIVE_PROMPT;
        let req = Img2VidRequest::new("https://example.com/car.png", "slow push in");
        let body = build_body(&req);
        assert_eq!(body.negative_prompt.as_deref(), Some(DEFAULT_NEGATIVE_PROMPT));
    }

    #[test]
    fn body_merges_caller_negative_prompt_with_default() {
        use crate::prompts::DEFAULT_NEGATIVE_PROMPT;
        let mut req = Img2VidRequest::new("https://example.com/car.png", "slow push in");
        req.negative_prompt = Some("morphing".into());
        let body = build_body(&req);
        let np = body.negative_prompt.expect("set");
        assert!(np.starts_with(DEFAULT_NEGATIVE_PROMPT));
        assert!(np.ends_with(", morphing"));
    }

    #[test]
    fn response_decodes_video_field() {
        let body = r#"{
            "video": {"url": "https://x/y.mp4", "content_type": "video/mp4"},
            "seed": 42
        }"#;
        let parsed: FalWanI2vResponse = serde_json::from_str(body).unwrap();
        assert_eq!(parsed.video.url, "https://x/y.mp4");
        assert_eq!(parsed.seed, Some(42));
    }
}
