//! Fal Nano Banana Pro (Gemini 3 Pro Image) edit adapter — premium
//! tier of `RefConditionedImgGen`.
//!
//! Wraps `fal-ai/nano-banana-pro/edit`. Accepts up to **14** reference
//! images (vs Seedream's 10), produces up to 4K output, and renders
//! in-image text at 94-96% accuracy. Use for the spot's first 1-2
//! "hero" stills that lock the look; condition cheaper Seedream bulk
//! shots on the hero outputs to propagate palette + lighting.
//!
//! Cost: ~$0.13-0.24 per image depending on resolution. We bill a
//! conservative $0.24 in cost estimates so the budget check never
//! under-prices a 4K run.

use crate::backends::cache::{utc_now_iso8601, AssetCache, Manifest};
use crate::backends::fal::FalClient;
use crate::backends::image::{
    ImageResult, RefConditionedImgGenBackend, RefConditionedImgRequest, CLUSTER_REF_IMG_GEN,
};
use crate::backends::{
    check_budget, mode_label, BackendCallOutcome, BackendError, CostEstimate, RunMode,
};
use serde::{Deserialize, Serialize};

/// Provider id.
pub const PROVIDER: &str = "fal-nano-banana-pro-edit";

/// Fal model path.
pub const MODEL_PATH: &str = "fal-ai/nano-banana-pro/edit";

/// Per-image cost estimate (USD). Conservative upper bound for 4K.
pub const PRICE_PER_CALL_USD: f32 = 0.24;

/// Maximum number of reference images NB Pro accepts per request.
/// Server-enforced (probed 2026-05-18: `At most 14 image URLs are
/// allowed.`).
pub const MAX_REF_IMAGES: usize = 14;

/// Default output resolution. `1K` / `2K` / `4K`. Hero shots get 4K.
pub const DEFAULT_RESOLUTION: &str = "4K";

/// Fal Nano Banana Pro edit adapter.
#[derive(Debug, Clone)]
pub struct FalNanoBananaProEditAdapter {
    client: FalClient,
}

impl FalNanoBananaProEditAdapter {
    /// Build from a pre-constructed client.
    pub fn new(client: FalClient) -> Self {
        Self { client }
    }
}

impl RefConditionedImgGenBackend for FalNanoBananaProEditAdapter {
    fn name(&self) -> &'static str {
        PROVIDER
    }

    fn estimate_cost(&self, _: &RefConditionedImgRequest) -> CostEstimate {
        CostEstimate {
            provider: PROVIDER.into(),
            cost_usd: PRICE_PER_CALL_USD,
            explanation: format!("${PRICE_PER_CALL_USD:.4}/image at 4K (conservative)"),
        }
    }

    fn generate(
        &self,
        request: &RefConditionedImgRequest,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<ImageResult>, BackendError> {
        if request.prompt.trim().len() < 3 {
            return Err(BackendError::InvalidRequest(
                "prompt must be at least 3 chars (NB Pro server-enforced)".into(),
            ));
        }
        if request.image_urls.is_empty() {
            return Err(BackendError::InvalidRequest(
                "image_urls is empty (need 1-14 reference URLs)".into(),
            ));
        }
        if request.image_urls.len() > MAX_REF_IMAGES {
            return Err(BackendError::InvalidRequest(format!(
                "image_urls has {} entries, max {MAX_REF_IMAGES}",
                request.image_urls.len()
            )));
        }
        for url in &request.image_urls {
            if url.trim().is_empty() {
                return Err(BackendError::InvalidRequest(
                    "image_urls contains an empty entry".into(),
                ));
            }
        }

        let estimate = self.estimate_cost(request);
        check_budget(&estimate, mode)?;

        let request_hash = AssetCache::request_hash(PROVIDER, CLUSTER_REF_IMG_GEN, request)?;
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
                image_path: cache.asset_path(PROVIDER, &request_hash, "png"),
                image_bytes: 0,
                width: 0,
                height: 0,
                mime: "image/png".into(),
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

        let body = NanoBananaProBody {
            prompt: request.prompt.clone(),
            image_urls: request.image_urls.clone(),
            aspect_ratio: image_size_to_aspect_ratio(&request.image_size).to_string(),
            resolution: DEFAULT_RESOLUTION.to_string(),
            output_format: "png".to_string(),
            seed: request.seed,
        };
        let parsed: NanoBananaProResponse = self.client.post_sync(MODEL_PATH, &body)?;
        let img = parsed
            .images
            .into_iter()
            .next()
            .ok_or_else(|| BackendError::Decode("nano-banana-pro returned no images".into()))?;
        let image_bytes_raw = self.client.fetch_asset(&img.url)?;
        let ext = pick_ext(img.content_type.as_deref());
        let image_path = cache.write_asset(PROVIDER, &request_hash, ext, &image_bytes_raw)?;
        let image_bytes = image_bytes_raw.len() as u64;

        let result = ImageResult {
            provider: PROVIDER.into(),
            image_path: image_path.clone(),
            image_bytes,
            width: img.width.unwrap_or(0),
            height: img.height.unwrap_or(0),
            mime: img.content_type.unwrap_or_else(|| "image/png".into()),
        };

        let manifest = Manifest {
            version: 1,
            provider: PROVIDER.into(),
            cluster: CLUSTER_REF_IMG_GEN.into(),
            request_hash: request_hash.clone(),
            request: serde_json::to_value(request).map_err(|e| {
                BackendError::Cache(format!("serialize request for cache: {e}"))
            })?,
            response: serde_json::to_value(&result).map_err(|e| {
                BackendError::Cache(format!("serialize response for cache: {e}"))
            })?,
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

/// Map Seedream-style `image_size` strings to NB Pro `aspect_ratio`
/// enum values. NB Pro accepts: `auto`, `21:9`, `16:9`, `3:2`, `4:3`,
/// `5:4`, `1:1`, `4:5`, `3:4`, `2:3`, `9:16`. Unknown sizes fall
/// through to `auto` — let the model decide.
fn image_size_to_aspect_ratio(size: &str) -> &'static str {
    match size {
        "landscape_16_9" => "16:9",
        "portrait_9_16" => "9:16",
        "landscape_4_3" => "4:3",
        "portrait_4_3" => "3:4",
        "square" | "square_hd" => "1:1",
        _ => "auto",
    }
}

fn pick_ext(content_type: Option<&str>) -> &'static str {
    match content_type {
        Some(ct) if ct.contains("jpeg") || ct.contains("jpg") => "jpg",
        Some(ct) if ct.contains("webp") => "webp",
        _ => "png",
    }
}

#[derive(Debug, Serialize)]
struct NanoBananaProBody {
    prompt: String,
    image_urls: Vec<String>,
    aspect_ratio: String,
    resolution: String,
    output_format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct NanoBananaProResponse {
    /// NB Pro mirrors Seedream/Flux — plural `images: [...]`.
    images: Vec<NanoBananaProImage>,
}

#[derive(Debug, Deserialize)]
struct NanoBananaProImage {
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
            "gamut-fal-nbp-{}",
            AssetCache::request_hash("nbp", "nbp", &"x").unwrap()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        tmp
    }

    fn sample_req() -> RefConditionedImgRequest {
        RefConditionedImgRequest::new(
            "the car at golden hour on a coastal cliff highway, dramatic side-light",
            vec!["https://example.com/ref1.jpg".into()],
        )
    }

    #[test]
    fn request_round_trips() {
        let req = sample_req();
        let json = serde_json::to_string(&req).unwrap();
        let back: RefConditionedImgRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.prompt, req.prompt);
        assert_eq!(back.image_urls, req.image_urls);
        assert_eq!(back.image_size, "landscape_16_9");
    }

    #[test]
    fn body_shape_matches_fal_wire() {
        let body = NanoBananaProBody {
            prompt: "scene with cliff".into(),
            image_urls: vec!["https://a/1.png".into(), "https://a/2.png".into()],
            aspect_ratio: "16:9".into(),
            resolution: "4K".into(),
            output_format: "png".into(),
            seed: Some(7),
        };
        let v = serde_json::to_value(&body).unwrap();
        assert_eq!(v["prompt"], "scene with cliff");
        assert_eq!(v["image_urls"][0], "https://a/1.png");
        assert_eq!(v["image_urls"][1], "https://a/2.png");
        assert_eq!(v["aspect_ratio"], "16:9");
        assert_eq!(v["resolution"], "4K");
        assert_eq!(v["output_format"], "png");
        assert_eq!(v["seed"], 7);
    }

    #[test]
    fn body_skips_seed_when_unset() {
        let body = NanoBananaProBody {
            prompt: "scene with cliff".into(),
            image_urls: vec!["https://a/1.png".into()],
            aspect_ratio: "auto".into(),
            resolution: "4K".into(),
            output_format: "png".into(),
            seed: None,
        };
        let s = serde_json::to_string(&body).unwrap();
        assert!(!s.contains("seed"), "serialized body leaked seed: {s}");
    }

    #[test]
    fn multi_ref_body_carries_all_urls() {
        let urls: Vec<String> = (0..14).map(|i| format!("https://x/{i}.png")).collect();
        let body = NanoBananaProBody {
            prompt: "scene at dusk".into(),
            image_urls: urls.clone(),
            aspect_ratio: "1:1".into(),
            resolution: "2K".into(),
            output_format: "png".into(),
            seed: None,
        };
        let v = serde_json::to_value(&body).unwrap();
        assert_eq!(v["image_urls"].as_array().unwrap().len(), 14);
        assert_eq!(v["image_urls"][13], "https://x/13.png");
    }

    #[test]
    fn response_decodes_images_array() {
        // Wire shape confirmed against fal.run on 2026-05-18 — plural
        // `images: [...]` mirroring Seedream/Flux.
        let body = r#"{
            "images": [{
                "url": "https://x/y.png",
                "content_type": "image/png",
                "file_name": "y.png",
                "file_size": 12345,
                "width": 2048,
                "height": 1152
            }]
        }"#;
        let parsed: NanoBananaProResponse = serde_json::from_str(body).unwrap();
        assert_eq!(parsed.images.len(), 1);
        assert_eq!(parsed.images[0].url, "https://x/y.png");
        assert_eq!(parsed.images[0].width, Some(2048));
        assert_eq!(
            parsed.images[0].content_type.as_deref(),
            Some("image/png")
        );
    }

    #[test]
    fn empty_prompt_rejected() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalNanoBananaProEditAdapter::new(client);
        let mut req = sample_req();
        req.prompt = "   ".into();
        assert!(matches!(
            adapter.generate(&req, RunMode::DryRun).unwrap_err(),
            BackendError::InvalidRequest(_)
        ));
    }

    #[test]
    fn too_short_prompt_rejected() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalNanoBananaProEditAdapter::new(client);
        let mut req = sample_req();
        req.prompt = "hi".into();
        assert!(matches!(
            adapter.generate(&req, RunMode::DryRun).unwrap_err(),
            BackendError::InvalidRequest(_)
        ));
    }

    #[test]
    fn empty_refs_rejected() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalNanoBananaProEditAdapter::new(client);
        let req = RefConditionedImgRequest::new("a coastal cliff", vec![]);
        assert!(matches!(
            adapter.generate(&req, RunMode::DryRun).unwrap_err(),
            BackendError::InvalidRequest(_)
        ));
    }

    #[test]
    fn too_many_refs_rejected() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalNanoBananaProEditAdapter::new(client);
        let refs: Vec<String> = (0..(MAX_REF_IMAGES + 1))
            .map(|i| format!("https://example.com/{i}.png"))
            .collect();
        let req = RefConditionedImgRequest::new("a coastal cliff", refs);
        assert!(matches!(
            adapter.generate(&req, RunMode::DryRun).unwrap_err(),
            BackendError::InvalidRequest(_)
        ));
    }

    #[test]
    fn fourteen_refs_accepted_in_dry_run() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalNanoBananaProEditAdapter::new(client);
        let refs: Vec<String> = (0..MAX_REF_IMAGES)
            .map(|i| format!("https://example.com/{i}.png"))
            .collect();
        let req = RefConditionedImgRequest::new("a coastal cliff at golden hour", refs);
        let out = adapter.generate(&req, RunMode::DryRun).unwrap();
        assert_eq!(out.response.provider, PROVIDER);
    }

    #[test]
    fn dry_run_no_write_emits_request_shape() {
        let cache_dir = fresh_cache();
        let client = FalClient::with_key("id:secret", &cache_dir);
        let adapter = FalNanoBananaProEditAdapter::new(client);
        let out = adapter.generate(&sample_req(), RunMode::DryRun).unwrap();
        assert_eq!(out.mode, "dry-run");
        assert_eq!(out.response.provider, PROVIDER);
        assert_eq!(out.response.image_bytes, 0);
        assert!(out.response.image_path.to_string_lossy().ends_with(".png"));
        assert!(!out.response.image_path.exists(), "dry-run wrote an asset");
    }

    #[test]
    fn cost_estimate_is_per_image() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalNanoBananaProEditAdapter::new(client);
        let est = adapter.estimate_cost(&sample_req());
        assert_eq!(est.provider, PROVIDER);
        assert!((est.cost_usd - PRICE_PER_CALL_USD).abs() < f32::EPSILON);
    }

    #[test]
    fn image_size_maps_to_aspect_ratio() {
        assert_eq!(image_size_to_aspect_ratio("landscape_16_9"), "16:9");
        assert_eq!(image_size_to_aspect_ratio("portrait_9_16"), "9:16");
        assert_eq!(image_size_to_aspect_ratio("square_hd"), "1:1");
        assert_eq!(image_size_to_aspect_ratio("portrait_4_3"), "3:4");
        assert_eq!(image_size_to_aspect_ratio("landscape_4_3"), "4:3");
        assert_eq!(image_size_to_aspect_ratio("anything_else"), "auto");
    }

    #[test]
    fn pick_ext_handles_common_mimes() {
        assert_eq!(pick_ext(Some("image/png")), "png");
        assert_eq!(pick_ext(Some("image/jpeg")), "jpg");
        assert_eq!(pick_ext(Some("image/webp")), "webp");
        assert_eq!(pick_ext(None), "png");
    }
}
