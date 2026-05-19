//! Fal Flux Kontext multi-ref adapters — `RefConditionedImgGen` cluster.
//!
//! Wraps `fal-ai/flux-pro/kontext/multi` (Pro tier, ~$0.04/image) and
//! `fal-ai/flux-pro/kontext/max/multi` (Max tier, ~$0.08/image). Both
//! accept multiple reference images and a scene prompt; the model
//! synthesizes the subject *into* the scene with strong subject-
//! consistency. Closed-model SOTA for subject-locked img-gen as of
//! May 2026.
//!
//! Positioning vs Seedream (the current default): Seedream is better
//! at angle-shifts; Kontext is better at preserving fine subject
//! details across cuts. The agent picks per shot, or falls back to
//! Kontext when Seedream drifts.

use crate::backends::cache::{utc_now_iso8601, AssetCache, Manifest};
use crate::backends::fal::FalClient;
use crate::backends::image::{
    ImageResult, RefConditionedImgGenBackend, RefConditionedImgRequest, CLUSTER_REF_IMG_GEN,
};
use crate::backends::{
    check_budget, mode_label, BackendCallOutcome, BackendError, CostEstimate, RunMode,
};
use serde::{Deserialize, Serialize};

/// Provider id for the Pro tier.
pub const PROVIDER_PRO: &str = "fal-flux-kontext-pro-multi";

/// Provider id for the Max tier.
pub const PROVIDER_MAX: &str = "fal-flux-kontext-max-multi";

/// Fal model path — Pro tier.
pub const MODEL_PATH_PRO: &str = "fal-ai/flux-pro/kontext/multi";

/// Fal model path — Max tier.
pub const MODEL_PATH_MAX: &str = "fal-ai/flux-pro/kontext/max/multi";

/// Per-call cost — Pro tier.
pub const PRICE_PRO_USD: f32 = 0.04;

/// Per-call cost — Max tier.
pub const PRICE_MAX_USD: f32 = 0.08;

/// Maximum reference images per request. Kontext caps at 4 (fewer than
/// Seedream's 10) — the model degrades if you feed it more.
pub const MAX_REF_IMAGES: usize = 4;

/// Flux Kontext Pro multi-ref adapter.
#[derive(Debug, Clone)]
pub struct FalFluxKontextProMultiAdapter {
    client: FalClient,
}

impl FalFluxKontextProMultiAdapter {
    /// Build from a pre-constructed client.
    pub fn new(client: FalClient) -> Self {
        Self { client }
    }
}

impl RefConditionedImgGenBackend for FalFluxKontextProMultiAdapter {
    fn name(&self) -> &'static str {
        PROVIDER_PRO
    }

    fn estimate_cost(&self, _: &RefConditionedImgRequest) -> CostEstimate {
        CostEstimate {
            provider: PROVIDER_PRO.into(),
            cost_usd: PRICE_PRO_USD,
            explanation: format!("${PRICE_PRO_USD:.4}/image (Kontext Pro multi)"),
        }
    }

    fn generate(
        &self,
        request: &RefConditionedImgRequest,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<ImageResult>, BackendError> {
        run_kontext(
            &self.client,
            PROVIDER_PRO,
            MODEL_PATH_PRO,
            PRICE_PRO_USD,
            request,
            mode,
        )
    }
}

/// Flux Kontext Max multi-ref adapter.
#[derive(Debug, Clone)]
pub struct FalFluxKontextMaxMultiAdapter {
    client: FalClient,
}

impl FalFluxKontextMaxMultiAdapter {
    /// Build from a pre-constructed client.
    pub fn new(client: FalClient) -> Self {
        Self { client }
    }
}

impl RefConditionedImgGenBackend for FalFluxKontextMaxMultiAdapter {
    fn name(&self) -> &'static str {
        PROVIDER_MAX
    }

    fn estimate_cost(&self, _: &RefConditionedImgRequest) -> CostEstimate {
        CostEstimate {
            provider: PROVIDER_MAX.into(),
            cost_usd: PRICE_MAX_USD,
            explanation: format!("${PRICE_MAX_USD:.4}/image (Kontext Max multi)"),
        }
    }

    fn generate(
        &self,
        request: &RefConditionedImgRequest,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<ImageResult>, BackendError> {
        run_kontext(
            &self.client,
            PROVIDER_MAX,
            MODEL_PATH_MAX,
            PRICE_MAX_USD,
            request,
            mode,
        )
    }
}

fn run_kontext(
    client: &FalClient,
    provider: &'static str,
    model_path: &str,
    price_usd: f32,
    request: &RefConditionedImgRequest,
    mode: RunMode,
) -> Result<BackendCallOutcome<ImageResult>, BackendError> {
    if request.prompt.trim().is_empty() {
        return Err(BackendError::InvalidRequest("prompt is empty".into()));
    }
    if request.image_urls.is_empty() {
        return Err(BackendError::InvalidRequest(
            "image_urls is empty (need 1-4 reference URLs)".into(),
        ));
    }
    if request.image_urls.len() > MAX_REF_IMAGES {
        return Err(BackendError::InvalidRequest(format!(
            "image_urls has {} entries, max {MAX_REF_IMAGES} for Kontext multi",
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

    let estimate = CostEstimate {
        provider: provider.into(),
        cost_usd: price_usd,
        explanation: format!("${price_usd:.4}/image"),
    };
    check_budget(&estimate, mode)?;

    let request_hash = AssetCache::request_hash(provider, CLUSTER_REF_IMG_GEN, request)?;
    let cache = client.cache();

    if let Some(manifest) = cache.hit(provider, &request_hash)? {
        let response: ImageResult = serde_json::from_value(manifest.response.clone())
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
        let response = ImageResult {
            provider: provider.into(),
            image_path: cache.asset_path(provider, &request_hash, "png"),
            image_bytes: 0,
            width: 0,
            height: 0,
            mime: "image/png".into(),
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

    let body = KontextMultiBody {
        prompt: request.prompt.clone(),
        image_urls: request.image_urls.clone(),
        aspect_ratio: aspect_for_image_size(&request.image_size),
        seed: request.seed,
    };
    let parsed: KontextResponse = client.post_sync(model_path, &body)?;
    let img = parsed
        .images
        .into_iter()
        .next()
        .ok_or_else(|| BackendError::Decode("kontext returned no images".into()))?;
    let image_bytes_raw = client.fetch_asset(&img.url)?;
    let ext = pick_ext(img.content_type.as_deref());
    let image_path = cache.write_asset(provider, &request_hash, ext, &image_bytes_raw)?;
    let image_bytes = image_bytes_raw.len() as u64;

    let result = ImageResult {
        provider: provider.into(),
        image_path: image_path.clone(),
        image_bytes,
        width: img.width.unwrap_or(0),
        height: img.height.unwrap_or(0),
        mime: img.content_type.unwrap_or_else(|| "image/png".into()),
    };

    let manifest = Manifest {
        version: 1,
        provider: provider.into(),
        cluster: CLUSTER_REF_IMG_GEN.into(),
        request_hash: request_hash.clone(),
        request: serde_json::to_value(request)
            .map_err(|e| BackendError::Cache(format!("serialize request for cache: {e}")))?,
        response: serde_json::to_value(&result)
            .map_err(|e| BackendError::Cache(format!("serialize response for cache: {e}")))?,
        cost_estimate_usd: estimate.cost_usd,
        asset_path: Some(image_path.display().to_string()),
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

fn pick_ext(content_type: Option<&str>) -> &'static str {
    match content_type {
        Some(ct) if ct.contains("jpeg") || ct.contains("jpg") => "jpg",
        Some(ct) if ct.contains("webp") => "webp",
        _ => "png",
    }
}

/// Map Fal's image_size hint ("landscape_16_9" / "portrait_9_16" / …)
/// to the aspect_ratio string Kontext expects. Kontext takes
/// `aspect_ratio` instead of a sized enum; the str form is "W:H".
fn aspect_for_image_size(image_size: &str) -> String {
    match image_size {
        "portrait_4_3" => "3:4".into(),
        "portrait_9_16" | "portrait_16_9" => "9:16".into(),
        "square" | "square_hd" => "1:1".into(),
        "landscape_4_3" => "4:3".into(),
        _ => "16:9".into(),
    }
}

#[derive(Debug, Serialize)]
struct KontextMultiBody {
    prompt: String,
    image_urls: Vec<String>,
    aspect_ratio: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct KontextResponse {
    images: Vec<KontextImage>,
}

#[derive(Debug, Deserialize)]
struct KontextImage {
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
            "gamut-fal-kontext-multi-{}",
            AssetCache::request_hash("seed", "seed", &"x").unwrap()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        tmp
    }

    fn sample_req() -> RefConditionedImgRequest {
        RefConditionedImgRequest::new(
            "the watch resting on polished black stone, top-down macro",
            vec![
                "https://example.com/ref1.jpg".into(),
                "https://example.com/ref2.jpg".into(),
            ],
        )
    }

    #[test]
    fn pro_estimate_cost() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalFluxKontextProMultiAdapter::new(client);
        let est = adapter.estimate_cost(&sample_req());
        assert_eq!(est.provider, PROVIDER_PRO);
        assert!((est.cost_usd - PRICE_PRO_USD).abs() < 1e-6);
    }

    #[test]
    fn max_estimate_cost() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalFluxKontextMaxMultiAdapter::new(client);
        let est = adapter.estimate_cost(&sample_req());
        assert_eq!(est.provider, PROVIDER_MAX);
        assert!((est.cost_usd - PRICE_MAX_USD).abs() < 1e-6);
        assert!(est.cost_usd > PRICE_PRO_USD);
    }

    #[test]
    fn empty_prompt_rejected() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalFluxKontextProMultiAdapter::new(client);
        let mut req = sample_req();
        req.prompt = "  ".into();
        let err = adapter.generate(&req, RunMode::DryRun).unwrap_err();
        assert!(matches!(err, BackendError::InvalidRequest(_)));
    }

    #[test]
    fn empty_image_urls_rejected() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalFluxKontextProMultiAdapter::new(client);
        let mut req = sample_req();
        req.image_urls.clear();
        let err = adapter.generate(&req, RunMode::DryRun).unwrap_err();
        assert!(matches!(err, BackendError::InvalidRequest(_)));
    }

    #[test]
    fn too_many_image_urls_rejected() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalFluxKontextProMultiAdapter::new(client);
        let mut req = sample_req();
        req.image_urls = (0..(MAX_REF_IMAGES + 1))
            .map(|i| format!("https://example.com/r{i}.jpg"))
            .collect();
        let err = adapter.generate(&req, RunMode::DryRun).unwrap_err();
        match err {
            BackendError::InvalidRequest(msg) => assert!(msg.contains("max")),
            other => panic!("expected InvalidRequest, got {other:?}"),
        }
    }

    #[test]
    fn dry_run_emits_request_shape_without_calling() {
        let client = FalClient::with_key("id:secret", fresh_cache());
        let adapter = FalFluxKontextMaxMultiAdapter::new(client);
        let req = sample_req();
        let outcome = adapter.generate(&req, RunMode::DryRun).unwrap();
        assert_eq!(outcome.provider, PROVIDER_MAX);
        assert!(!outcome.cached);
        assert!((outcome.cost_estimate_usd - PRICE_MAX_USD).abs() < 1e-6);
    }

    #[test]
    fn aspect_ratio_mapping() {
        assert_eq!(aspect_for_image_size("landscape_16_9"), "16:9");
        assert_eq!(aspect_for_image_size("portrait_9_16"), "9:16");
        assert_eq!(aspect_for_image_size("square_hd"), "1:1");
        assert_eq!(aspect_for_image_size("portrait_4_3"), "3:4");
        assert_eq!(aspect_for_image_size("unknown_thing"), "16:9");
    }

    #[test]
    fn body_shape_matches_fal_wire() {
        let body = KontextMultiBody {
            prompt: "the watch on stone".into(),
            image_urls: vec!["https://example.com/r1.jpg".into()],
            aspect_ratio: "16:9".into(),
            seed: Some(42),
        };
        let json = serde_json::to_value(&body).unwrap();
        assert_eq!(json["prompt"], "the watch on stone");
        assert_eq!(json["image_urls"][0], "https://example.com/r1.jpg");
        assert_eq!(json["aspect_ratio"], "16:9");
        assert_eq!(json["seed"], 42);
    }

    #[test]
    fn seed_omitted_when_none() {
        let body = KontextMultiBody {
            prompt: "x".into(),
            image_urls: vec!["https://example.com/r1.jpg".into()],
            aspect_ratio: "16:9".into(),
            seed: None,
        };
        let json = serde_json::to_string(&body).unwrap();
        assert!(!json.contains("seed"));
    }
}
