//! Fal Kling O1 adapter — `Img2VidGen` cluster with dual-keyframe
//! support. This is the lever for **inter-shot frame chaining** (the
//! #1 2026 SOTA workflow fix per `wb-6msu`).
//!
//! Wire shape for `fal-ai/kling-video/o1/image-to-video` (probed
//! 2026-05-18, HTTP 422 schema):
//! - `prompt`            — motion prompt (required)
//! - `start_image_url`   — first-frame keyframe (required, https or data:)
//! - `end_image_url`     — last-frame keyframe (optional; the chaining knob)
//! - `duration`          — `"3".."10"` as a string literal
//! - `aspect_ratio`      — `"16:9" | "9:16" | "1:1"`
//! - `negative_prompt`   — pass-through
//!
//! When the executor sets `Img2VidRequest.last_frame_url`, the adapter
//! emits `end_image_url`; the cut between shot N and shot N+1 stops
//! looking like a teleport. Cost ~$0.20/clip (5s) — budget gate keeps
//! runaway spend out of the loop.
//!
//! Veo 3.1 endpoints (`fal-ai/veo-3.1`, `fal-ai/google/veo-3.1`) return
//! 404 on Fal at probe time — only `fal-ai/veo3` exists, and it's
//! text-to-video, no first/last-frame surface. Kling O1 is the
//! production path; if Fal lights up Veo 3.1 later we add a sibling
//! adapter (this file is the template).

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

/// Provider id surfaced in cache keys + manifests.
pub const PROVIDER: &str = "fal-kling-o1";

/// Fal model path.
pub const MODEL_PATH: &str = "fal-ai/kling-video/o1/image-to-video";

/// Per-clip cost estimate (USD). Kling O1 is ~$0.20 for a 5s clip on
/// Fal's pricing as of 2026-05; over-estimate slightly to keep the
/// budget gate conservative.
pub const PRICE_PER_CLIP_USD: f32 = 0.20;

/// Default output dimensions. Kling O1 returns 1280x720 at 16:9.
pub const DEFAULT_WIDTH: u32 = 1280;
/// Default output height.
pub const DEFAULT_HEIGHT: u32 = 720;

/// Fal Kling O1 adapter.
#[derive(Debug, Clone)]
pub struct FalKlingO1Adapter {
    client: FalClient,
}

impl FalKlingO1Adapter {
    /// Build from a pre-constructed client.
    pub fn new(client: FalClient) -> Self {
        Self { client }
    }
}

impl Img2VidGenBackend for FalKlingO1Adapter {
    fn name(&self) -> &'static str {
        PROVIDER
    }

    fn estimate_cost(&self, _: &Img2VidRequest) -> CostEstimate {
        CostEstimate {
            provider: PROVIDER.into(),
            cost_usd: PRICE_PER_CLIP_USD,
            explanation: format!("${PRICE_PER_CLIP_USD:.2}/clip (5s, Kling O1, conservative)"),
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
            return Err(BackendError::InvalidRequest(
                "image (first frame) url/path is empty".into(),
            ));
        }
        if let Some(last) = request.last_frame_url.as_ref() {
            if last.trim().is_empty() {
                return Err(BackendError::InvalidRequest(
                    "last_frame_url is set but empty".into(),
                ));
            }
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
        let parsed: FalKlingO1Response = self.client.post_sync(MODEL_PATH, &body)?;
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

/// Kling's duration field is a string literal (`"3".."10"`). Snap the
/// requested seconds to the nearest supported integer in-range.
fn snap_duration(secs: f32) -> String {
    let rounded = secs.round().clamp(3.0, 10.0) as u32;
    rounded.to_string()
}

/// Kling accepts only `"16:9" | "9:16" | "1:1"` — pass-through and let
/// any malformed value surface as an explicit 422 from the API rather
/// than silently rewriting. `negative_prompt` is pre-filled with the
/// canonical default per wb-ynn0 (merged with any caller addition) so
/// agents never have to remember the standard negatives.
fn build_body(request: &Img2VidRequest) -> FalKlingO1Body {
    FalKlingO1Body {
        prompt: request.prompt.clone(),
        start_image_url: request.image.clone(),
        end_image_url: request.last_frame_url.clone(),
        duration: snap_duration(request.duration_secs),
        aspect_ratio: request.aspect_ratio.clone(),
        negative_prompt: resolve_negative_prompt(
            request.negative_prompt.as_deref(),
            request.apply_default_negatives,
        ),
        seed: request.seed,
    }
}

#[derive(Debug, Serialize)]
struct FalKlingO1Body {
    prompt: String,
    start_image_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_image_url: Option<String>,
    duration: String,
    aspect_ratio: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    negative_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct FalKlingO1Response {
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
            "gamut-fal-kling-o1-{}",
            AssetCache::request_hash("seed", "seed", &"x").unwrap()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        tmp
    }

    #[test]
    fn empty_prompt_or_image_rejected() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalKlingO1Adapter::new(client);
        assert!(matches!(
            adapter
                .generate(&Img2VidRequest::new("https://x/a.png", ""), RunMode::DryRun)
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
    fn empty_last_frame_url_rejected() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalKlingO1Adapter::new(client);
        let mut req = Img2VidRequest::new("https://x/a.png", "push in");
        req.last_frame_url = Some("   ".into());
        assert!(matches!(
            adapter.generate(&req, RunMode::DryRun).unwrap_err(),
            BackendError::InvalidRequest(_)
        ));
    }

    #[test]
    fn dry_run_emits_request_shape() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalKlingO1Adapter::new(client);
        let req = Img2VidRequest::new("https://example.com/car.png", "slow push in");
        let out = adapter.generate(&req, RunMode::DryRun).unwrap();
        assert_eq!(out.mode, "dry-run");
        assert_eq!(out.response.provider, PROVIDER);
        assert_eq!(out.response.width, DEFAULT_WIDTH);
    }

    #[test]
    fn body_includes_end_image_url_when_chaining() {
        let req = Img2VidRequest::new("https://x/a.png", "push in")
            .with_last_frame("https://x/b.png");
        let body = build_body(&req);
        let json = serde_json::to_string(&body).unwrap();
        assert!(json.contains("\"end_image_url\":\"https://x/b.png\""));
        assert!(json.contains("\"start_image_url\":\"https://x/a.png\""));
    }

    #[test]
    fn body_omits_end_image_url_for_single_keyframe() {
        let req = Img2VidRequest::new("https://x/a.png", "push in");
        let body = build_body(&req);
        let json = serde_json::to_string(&body).unwrap();
        assert!(!json.contains("end_image_url"));
    }

    #[test]
    fn body_pre_fills_default_negative_prompt() {
        use crate::prompts::DEFAULT_NEGATIVE_PROMPT;
        let req = Img2VidRequest::new("https://x/a.png", "push in");
        let body = build_body(&req);
        assert_eq!(body.negative_prompt.as_deref(), Some(DEFAULT_NEGATIVE_PROMPT));
    }

    #[test]
    fn body_merges_caller_negative_prompt_with_default() {
        use crate::prompts::DEFAULT_NEGATIVE_PROMPT;
        let mut req = Img2VidRequest::new("https://x/a.png", "push in");
        req.negative_prompt = Some("morphing".into());
        let body = build_body(&req);
        let np = body.negative_prompt.expect("set");
        assert!(np.starts_with(DEFAULT_NEGATIVE_PROMPT));
        assert!(np.ends_with(", morphing"));
    }

    #[test]
    fn duration_snaps_to_supported_strings() {
        assert_eq!(snap_duration(5.0), "5");
        assert_eq!(snap_duration(5.4), "5");
        assert_eq!(snap_duration(5.6), "6");
        assert_eq!(snap_duration(0.1), "3");
        assert_eq!(snap_duration(99.0), "10");
    }

    #[test]
    fn cost_estimate_uses_published_rate() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalKlingO1Adapter::new(client);
        let req = Img2VidRequest::new("https://x/a.png", "push in");
        let est = adapter.estimate_cost(&req);
        assert!((est.cost_usd - PRICE_PER_CLIP_USD).abs() < 1e-6);
        assert_eq!(est.provider, PROVIDER);
    }

    #[test]
    fn over_budget_rejected_in_live_mode() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalKlingO1Adapter::new(client);
        let req = Img2VidRequest::new("https://x/a.png", "push in");
        let err = adapter
            .generate(&req, RunMode::Live { max_cost_usd: 0.01 })
            .unwrap_err();
        assert!(matches!(err, BackendError::OverBudget { .. }));
    }

    #[test]
    fn response_decodes_video_field() {
        let body = r#"{
            "video": {"url": "https://x/y.mp4", "content_type": "video/mp4"},
            "seed": 7
        }"#;
        let parsed: FalKlingO1Response = serde_json::from_str(body).unwrap();
        assert_eq!(parsed.video.url, "https://x/y.mp4");
        assert_eq!(parsed.seed, Some(7));
    }
}
