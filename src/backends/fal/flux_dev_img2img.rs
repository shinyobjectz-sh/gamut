//! Fal Flux/dev image-to-image adapter — `LowDenoiseImg2Img` cluster.
//!
//! Wraps `fal-ai/flux/dev/image-to-image`. Used as the inner refine
//! step of the face-crop refine paste-back pipeline (HelloRob
//! template): we crop the face, run it back through Flux at low
//! `strength` (0.15-0.25), then paste it back over the original.
//!
//! The "low-denoise" framing is what makes this a different cluster
//! from `InstructionEdit` (Kontext Max). Kontext is instruction-only
//! and re-rolls a region described in plain English; this trait
//! preserves identity by clamping how much of the original noise the
//! model is allowed to replace.
//!
//! Wire format (probed live, sync response):
//!
//! ```text
//! POST https://fal.run/fal-ai/flux/dev/image-to-image
//! { "image_url": "...", "prompt": "...", "strength": 0.2,
//!   "num_inference_steps": 28, "seed": 1234 }
//! → { "images": [{ "url": "...", "width": 400, "height": 352,
//!                  "content_type": "image/jpeg" }],
//!     "timings": {...}, "seed": ... }
//! ```
//!
//! Cost: $0.025/image (Flux/dev pricing as of probe).

use crate::backends::cache::{utc_now_iso8601, AssetCache, Manifest};
use crate::backends::fal::FalClient;
use crate::backends::image::{
    ImageResult, LowDenoiseImg2ImgBackend, LowDenoiseImg2ImgRequest, CLUSTER_LOW_DENOISE_IMG2IMG,
};
use crate::backends::{
    check_budget, mode_label, BackendCallOutcome, BackendError, CostEstimate, RunMode,
};
use serde::{Deserialize, Serialize};

/// Provider id.
pub const PROVIDER: &str = "fal-flux-dev-img2img";

/// Fal model path.
pub const MODEL_PATH: &str = "fal-ai/flux/dev/image-to-image";

/// Per-image cost estimate (USD). Flux/dev img2img pricing.
pub const PRICE_PER_CALL_USD: f32 = 0.025;

/// Hard ceiling on `strength` enforced by the adapter. The face-refine
/// pipeline is designed around 0.15-0.25; anything above 0.5 stops
/// being "low-denoise" and starts being "regenerate", which is the
/// whole thing the HelloRob workflow is designed to avoid. Callers
/// that need higher strength should call a different cluster.
pub const MAX_STRENGTH: f32 = 0.5;

/// Fal Flux/dev image-to-image adapter.
#[derive(Debug, Clone)]
pub struct FalFluxDevImg2ImgAdapter {
    client: FalClient,
}

impl FalFluxDevImg2ImgAdapter {
    /// Build from a pre-constructed client.
    pub fn new(client: FalClient) -> Self {
        Self { client }
    }
}

impl LowDenoiseImg2ImgBackend for FalFluxDevImg2ImgAdapter {
    fn name(&self) -> &'static str {
        PROVIDER
    }

    fn estimate_cost(&self, _: &LowDenoiseImg2ImgRequest) -> CostEstimate {
        CostEstimate {
            provider: PROVIDER.into(),
            cost_usd: PRICE_PER_CALL_USD,
            explanation: format!(
                "${PRICE_PER_CALL_USD:.4}/image (Flux/dev img2img, single inference)"
            ),
        }
    }

    fn refine(
        &self,
        request: &LowDenoiseImg2ImgRequest,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<ImageResult>, BackendError> {
        validate(request)?;

        let estimate = self.estimate_cost(request);
        check_budget(&estimate, mode)?;

        let request_hash =
            AssetCache::request_hash(PROVIDER, CLUSTER_LOW_DENOISE_IMG2IMG, request)?;
        let cache = self.client.cache();

        if let Some(manifest) = cache.hit(PROVIDER, &request_hash)? {
            let response: ImageResult = serde_json::from_value(manifest.response.clone())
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
            let response = ImageResult {
                provider: PROVIDER.into(),
                image_path: cache.asset_path(PROVIDER, &request_hash, "jpg"),
                image_bytes: 0,
                width: 0,
                height: 0,
                mime: "image/jpeg".into(),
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

        let body = FluxImg2ImgBody {
            image_url: request.image_url.clone(),
            prompt: request.prompt.clone(),
            strength: request.strength,
            num_inference_steps: request.num_inference_steps,
            seed: request.seed,
        };
        let parsed: FluxImg2ImgResponse = self.client.post_sync(MODEL_PATH, &body)?;
        let img = parsed
            .images
            .into_iter()
            .next()
            .ok_or_else(|| BackendError::Decode("flux-dev img2img: no image returned".into()))?;
        let bytes = self.client.fetch_asset(&img.url)?;
        let image_path = cache.write_asset(PROVIDER, &request_hash, "jpg", &bytes)?;
        let image_bytes = bytes.len() as u64;
        let result = ImageResult {
            provider: PROVIDER.into(),
            image_path: image_path.clone(),
            image_bytes,
            width: img.width.unwrap_or(0),
            height: img.height.unwrap_or(0),
            mime: img.content_type.unwrap_or_else(|| "image/jpeg".into()),
        };
        let manifest = Manifest {
            version: 1,
            provider: PROVIDER.into(),
            cluster: CLUSTER_LOW_DENOISE_IMG2IMG.into(),
            request_hash: request_hash.clone(),
            request: serde_json::to_value(request)
                .map_err(|e| BackendError::Cache(format!("serialize request: {e}")))?,
            response: serde_json::to_value(&result)
                .map_err(|e| BackendError::Cache(format!("serialize response: {e}")))?,
            cost_estimate_usd: estimate.cost_usd,
            asset_path: Some(image_path.display().to_string()),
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

fn validate(request: &LowDenoiseImg2ImgRequest) -> Result<(), BackendError> {
    if request.image_url.trim().is_empty() {
        return Err(BackendError::InvalidRequest("image_url is empty".into()));
    }
    if request.prompt.trim().is_empty() {
        return Err(BackendError::InvalidRequest("prompt is empty".into()));
    }
    if !(0.0..=1.0).contains(&request.strength) {
        return Err(BackendError::InvalidRequest(format!(
            "strength {} outside [0.0, 1.0]",
            request.strength
        )));
    }
    if request.strength > MAX_STRENGTH + 1e-6 {
        return Err(BackendError::InvalidRequest(format!(
            "strength {} exceeds low-denoise ceiling {MAX_STRENGTH} — for higher strength use \
             a regen cluster (txt2img or instruction-edit), not low-denoise refine",
            request.strength
        )));
    }
    Ok(())
}

#[derive(Debug, Serialize)]
struct FluxImg2ImgBody {
    image_url: String,
    prompt: String,
    strength: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    num_inference_steps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct FluxImg2ImgResponse {
    images: Vec<FluxImg2ImgImage>,
}

#[derive(Debug, Deserialize)]
struct FluxImg2ImgImage {
    url: String,
    #[serde(default)]
    content_type: Option<String>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh_cache() -> std::path::PathBuf {
        let tmp = std::env::temp_dir().join(format!(
            "gamut-fal-flux-i2i-{}",
            AssetCache::request_hash("seed", "seed", &"x").unwrap()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        tmp
    }

    fn mk() -> FalFluxDevImg2ImgAdapter {
        FalFluxDevImg2ImgAdapter::new(FalClient::with_key("id:secret", fresh_cache()))
    }

    #[test]
    fn empty_image_url_rejected() {
        let a = mk();
        let req = LowDenoiseImg2ImgRequest::new("", "prompt", 0.2);
        assert!(matches!(
            a.refine(&req, RunMode::DryRun).unwrap_err(),
            BackendError::InvalidRequest(_)
        ));
    }

    #[test]
    fn empty_prompt_rejected() {
        let a = mk();
        let req = LowDenoiseImg2ImgRequest::new("https://x/y.png", "", 0.2);
        assert!(matches!(
            a.refine(&req, RunMode::DryRun).unwrap_err(),
            BackendError::InvalidRequest(_)
        ));
    }

    #[test]
    fn strength_above_low_denoise_ceiling_rejected() {
        let a = mk();
        let req = LowDenoiseImg2ImgRequest::new("https://x/y.png", "p", 0.8);
        let err = a.refine(&req, RunMode::DryRun).unwrap_err();
        match err {
            BackendError::InvalidRequest(m) => assert!(m.contains("low-denoise"), "msg: {m}"),
            other => panic!("expected InvalidRequest, got {other:?}"),
        }
    }

    #[test]
    fn strength_out_of_unit_interval_rejected() {
        let a = mk();
        let req = LowDenoiseImg2ImgRequest::new("https://x/y.png", "p", -0.1);
        assert!(matches!(
            a.refine(&req, RunMode::DryRun).unwrap_err(),
            BackendError::InvalidRequest(_)
        ));
    }

    #[test]
    fn dry_run_emits_request_shape() {
        let a = mk();
        let req = LowDenoiseImg2ImgRequest::new("https://x/y.png", "portrait", 0.2);
        let out = a.refine(&req, RunMode::DryRun).unwrap();
        assert_eq!(out.mode, "dry-run");
        assert_eq!(out.response.provider, PROVIDER);
        assert!(out.response.image_path.to_string_lossy().ends_with(".jpg"));
    }

    #[test]
    fn over_budget_blocks_before_network() {
        let a = mk();
        let req = LowDenoiseImg2ImgRequest::new("https://x/y.png", "p", 0.2);
        let err = a
            .refine(&req, RunMode::Live { max_cost_usd: 0.0 })
            .unwrap_err();
        assert!(matches!(err, BackendError::OverBudget { .. }));
    }

    #[test]
    fn body_serializes_to_fal_wire_shape() {
        let b = FluxImg2ImgBody {
            image_url: "https://x/y.jpg".into(),
            prompt: "portrait".into(),
            strength: 0.2,
            num_inference_steps: Some(28),
            seed: Some(7),
        };
        let json = serde_json::to_value(&b).unwrap();
        assert_eq!(json["image_url"], "https://x/y.jpg");
        assert_eq!(json["prompt"], "portrait");
        assert!((json["strength"].as_f64().unwrap() - 0.2).abs() < 1e-6);
        assert_eq!(json["num_inference_steps"], 28);
        assert_eq!(json["seed"], 7);
    }

    #[test]
    fn response_decodes_real_payload() {
        let body = r#"{"images":[{"url":"https://v3b.fal.media/x.jpg","width":400,
            "height":352,"content_type":"image/jpeg"}],
            "timings":{"inference":0.16},"seed":961131068}"#;
        let parsed: FluxImg2ImgResponse = serde_json::from_str(body).unwrap();
        assert_eq!(parsed.images.len(), 1);
        assert_eq!(parsed.images[0].width, Some(400));
    }

    #[test]
    fn cost_estimate_carries_provider() {
        let a = mk();
        let est = a.estimate_cost(&LowDenoiseImg2ImgRequest::new("u", "p", 0.2));
        assert_eq!(est.provider, PROVIDER);
        assert!((est.cost_usd - PRICE_PER_CALL_USD).abs() < 1e-6);
    }
}
