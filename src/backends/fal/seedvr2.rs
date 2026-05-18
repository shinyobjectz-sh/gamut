//! Fal Topaz video-upscale adapter — `UpscaleBackend` cluster (video).
//!
//! Wraps `fal-ai/topaz/upscale/video` — the final-pass video upscaler
//! Fal exposes. Targets the same lever the ComfyUI workflow audit flags
//! as the largest perceived-quality jump in the production pipeline
//! (6/15 surveyed workflows include a final video upscale).
//!
//! Originally we tried to wire SeedVR2 7B here — it's the canonical
//! ComfyUI upscaler — but SeedVR2 is not hosted on Fal as of the probe
//! (every `fal-ai/seedvr*` path returns 404). Topaz's video upscale is
//! the production-grade alternative Fal does ship, with the same
//! "final pass" role. A follow-up beads issue tracks SeedVR2 availability
//! on Fal (or replicate as a fallback).
//!
//! Cost: ~$0.40 per clip (conservative).

use crate::backends::cache::{utc_now_iso8601, AssetCache, Manifest};
use crate::backends::fal::FalClient;
use crate::backends::image::{
    UpscaleBackend, UpscaleRequest, UpscaleResponse, CLUSTER_UPSCALE_VIDEO,
};
use crate::backends::{
    check_budget, mode_label, BackendCallOutcome, BackendError, CostEstimate, RunMode,
};
use serde::{Deserialize, Serialize};

/// Provider id.
pub const PROVIDER: &str = "fal-topaz-video-upscale";

/// Fal model path.
pub const MODEL_PATH: &str = "fal-ai/topaz/upscale/video";

/// Per-clip cost estimate (USD). Topaz's video upscale is the most
/// expensive single stage in the commercial pipeline — kept generous
/// so callers feel the budget pressure.
pub const PRICE_PER_CLIP_USD: f32 = 0.40;

/// Video extensions Topaz accepts.
pub const SUPPORTED_EXTS: &[&str] = &["mp4", "mov", "webm", "mkv"];

/// Fal Topaz video-upscale adapter. Exposed under `seedvr2` re-export
/// in the parent module to match the originally-scoped naming.
#[derive(Debug, Clone)]
pub struct FalTopazVideoUpscaleAdapter {
    client: FalClient,
}

impl FalTopazVideoUpscaleAdapter {
    /// Build from a pre-constructed client.
    pub fn new(client: FalClient) -> Self {
        Self { client }
    }
}

impl UpscaleBackend for FalTopazVideoUpscaleAdapter {
    fn name(&self) -> &'static str {
        PROVIDER
    }

    fn estimate_cost(&self, _: &UpscaleRequest) -> CostEstimate {
        CostEstimate {
            provider: PROVIDER.into(),
            cost_usd: PRICE_PER_CLIP_USD,
            explanation: format!("${PRICE_PER_CLIP_USD:.2}/clip (conservative)"),
        }
    }

    fn upscale(
        &self,
        request: &UpscaleRequest,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<UpscaleResponse>, BackendError> {
        validate_request(request)?;

        let estimate = self.estimate_cost(request);
        check_budget(&estimate, mode)?;

        let request_hash = AssetCache::request_hash(PROVIDER, CLUSTER_UPSCALE_VIDEO, request)?;
        let cache = self.client.cache();

        if let Some(manifest) = cache.hit(PROVIDER, &request_hash)? {
            let response: UpscaleResponse = serde_json::from_value(manifest.response.clone())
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
            let path = cache.asset_path(PROVIDER, &request_hash, "mp4");
            let response = UpscaleResponse {
                provider: PROVIDER.into(),
                url: path.display().to_string(),
                output_path: path,
                output_bytes: 0,
                width: 0,
                height: 0,
                mime: "video/mp4".into(),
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

        let body = TopazVideoBody {
            video_url: request.source_url.clone(),
            upscale_factor: effective_scale(request),
        };
        let parsed: TopazVideoResponse = self.client.post_sync(MODEL_PATH, &body)?;
        let video_url = parsed.video.url.clone();
        let video_bytes_raw = self.client.fetch_asset(&video_url)?;
        let output_path = cache.write_asset(PROVIDER, &request_hash, "mp4", &video_bytes_raw)?;
        let output_bytes = video_bytes_raw.len() as u64;

        let result = UpscaleResponse {
            provider: PROVIDER.into(),
            url: output_path.display().to_string(),
            output_path: output_path.clone(),
            output_bytes,
            width: 0,
            height: 0,
            mime: parsed.video.content_type.unwrap_or_else(|| "video/mp4".into()),
        };

        let manifest = Manifest {
            version: 1,
            provider: PROVIDER.into(),
            cluster: CLUSTER_UPSCALE_VIDEO.into(),
            request_hash: request_hash.clone(),
            request: serde_json::to_value(request).map_err(|e| {
                BackendError::Cache(format!("serialize request for cache: {e}"))
            })?,
            response: serde_json::to_value(&result).map_err(|e| {
                BackendError::Cache(format!("serialize response for cache: {e}"))
            })?,
            cost_estimate_usd: estimate.cost_usd,
            asset_path: Some(output_path.display().to_string()),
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

/// Topaz's upscale_factor field caps at 4× per Fal's schema (probed
/// via 422 response). Higher requests come back as validation errors.
const MAX_SCALE: f32 = 4.0;

fn validate_request(request: &UpscaleRequest) -> Result<(), BackendError> {
    if request.source_url.trim().is_empty() {
        return Err(BackendError::InvalidRequest("source_url is empty".into()));
    }
    if !looks_like_video(&request.source_url) {
        return Err(BackendError::InvalidRequest(format!(
            "topaz video-upscale is video-only; got url with non-video extension: {}",
            request.source_url
        )));
    }
    if request.target_scale <= 1.0 && request.target_resolution.is_none() {
        return Err(BackendError::InvalidRequest(
            "target_scale must be > 1.0 (or set target_resolution)".into(),
        ));
    }
    if request.target_scale > MAX_SCALE {
        return Err(BackendError::InvalidRequest(format!(
            "target_scale {} exceeds topaz cap of {MAX_SCALE}",
            request.target_scale
        )));
    }
    Ok(())
}

fn looks_like_video(url: &str) -> bool {
    let lower = url.split('?').next().unwrap_or(url).to_lowercase();
    SUPPORTED_EXTS.iter().any(|ext| lower.ends_with(&format!(".{ext}")))
}

fn effective_scale(request: &UpscaleRequest) -> f32 {
    if let Some((w, _h)) = request.target_resolution {
        // Topaz takes a multiplicative factor — approximate when given
        // an explicit resolution by anchoring against a 1080p baseline.
        let derived = (w as f32 / 1920.0).clamp(1.0, MAX_SCALE);
        return derived;
    }
    request.target_scale.clamp(1.0, MAX_SCALE)
}

#[derive(Debug, Serialize)]
struct TopazVideoBody {
    video_url: String,
    upscale_factor: f32,
}

#[derive(Debug, Deserialize)]
struct TopazVideoResponse {
    video: FalVideoFile,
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
            "gamut-fal-topaz-video-{}",
            AssetCache::request_hash("seed", "seed", &"x").unwrap()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        tmp
    }

    #[test]
    fn empty_url_rejected() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalTopazVideoUpscaleAdapter::new(client);
        assert!(matches!(
            adapter
                .upscale(&UpscaleRequest::new(""), RunMode::DryRun)
                .unwrap_err(),
            BackendError::InvalidRequest(_)
        ));
    }

    #[test]
    fn image_url_rejected() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalTopazVideoUpscaleAdapter::new(client);
        let req = UpscaleRequest::new("https://x/still.png");
        let err = adapter.upscale(&req, RunMode::DryRun).unwrap_err();
        assert!(matches!(err, BackendError::InvalidRequest(_)));
    }

    #[test]
    fn scale_above_cap_rejected() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalTopazVideoUpscaleAdapter::new(client);
        let req = UpscaleRequest::new("https://x/clip.mp4").with_scale(8.0);
        let err = adapter.upscale(&req, RunMode::DryRun).unwrap_err();
        assert!(matches!(err, BackendError::InvalidRequest(_)));
    }

    #[test]
    fn dry_run_emits_request_shape() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalTopazVideoUpscaleAdapter::new(client.clone());
        let req = UpscaleRequest::new("https://example.com/clip.mp4").with_scale(2.0);
        let out = adapter.upscale(&req, RunMode::DryRun).unwrap();
        assert_eq!(out.mode, "dry-run");
        assert_eq!(out.response.provider, PROVIDER);
        assert!(out.response.output_path.to_string_lossy().ends_with(".mp4"));
    }

    #[test]
    fn response_decodes_minimal_payload() {
        let body = r#"{
            "video": {
                "url": "https://x/y.mp4",
                "content_type": "video/mp4"
            }
        }"#;
        let parsed: TopazVideoResponse = serde_json::from_str(body).unwrap();
        assert_eq!(parsed.video.url, "https://x/y.mp4");
    }

    #[test]
    fn looks_like_video_recognizes_extensions() {
        assert!(looks_like_video("https://x/y.mp4"));
        assert!(looks_like_video("https://x/y.MOV"));
        assert!(looks_like_video("https://x/y.webm?token=abc"));
        assert!(!looks_like_video("https://x/y.png"));
        assert!(!looks_like_video("https://x/y.jpg"));
        assert!(!looks_like_video("https://x/y"));
    }

    #[test]
    fn effective_scale_clamps() {
        let req = UpscaleRequest::new("https://x/y.mp4").with_scale(8.0);
        assert!(effective_scale(&req) <= MAX_SCALE);
    }
}
