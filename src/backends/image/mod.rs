//! Image-processing clusters — operations that take an image and emit
//! a modified image.
//!
//! - **`BgRemove`** — universal foreground/background split (birefnet).
//! - **`SegmentByText`** — text-prompted segmentation, returns alpha
//!   cut of *just* the subject named in the prompt (EVF-SAM).
//! - **`Txt2Img`** — generate stills (Flux Schnell). Used for
//!   environment plates in Path B.
//! - **`RefConditionedImgGen`** — generate a still conditioned on 1-10
//!   reference images of the product (Seedream 4.5 edit). Used to
//!   place a real product into a scene without cutout-composite seams.
//!
//! Plus `compose` — pure-local apply-mask + composite-over helpers.

use crate::backends::{BackendCallOutcome, BackendError, CostEstimate, RunMode};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub mod compose;
pub use compose::{apply_mask, composite_over};

/// Cluster identifier for `BgRemove` — used in cache keys.
pub const CLUSTER_BG_REMOVE: &str = "image_bg_remove";

/// Cluster identifier for text-prompted segmentation.
pub const CLUSTER_SEGMENT: &str = "image_segment_by_text";

/// Cluster identifier for txt2img.
pub const CLUSTER_TXT2IMG: &str = "image_txt2img";

/// Cluster identifier for reference-conditioned image gen.
pub const CLUSTER_REF_IMG_GEN: &str = "image_ref_conditioned_gen";

/// Cluster identifier for identity-similarity verification.
pub const CLUSTER_IDENTITY_CHECK: &str = "image_identity_check";

/// Cluster identifier for vision-verify (pre-render brief-match check).
pub const CLUSTER_VISION_VERIFY: &str = "image_vision_verify";

/// Cluster identifier for OCR (baked-text detection).
pub const CLUSTER_OCR: &str = "image_ocr";

/// Default cosine-similarity threshold above which the candidate is
/// considered to preserve the reference subject's identity. Tuned for
/// CLIP ViT-L/14 — products that survive the scene-still gen typically
/// score 0.85+; drift cases (different car make, different watch face)
/// fall to 0.60-0.75.
pub const DEFAULT_IDENTITY_THRESHOLD: f32 = 0.85;

/// One pre-render verification call — a still + a list of yes/no
/// criteria the VLM should grade. Used to catch identity drift,
/// bystanders, baked-in watermarks before a paid render/mux step.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VisionVerifyRequest {
    /// Image URL or `data:` URL. The adapter does not fetch/upload —
    /// callers route local paths through `image_arg_to_url` first.
    pub image_url: String,
    /// Natural-language criteria, each phrased as a positive claim
    /// (e.g. `"the subject is a green Porsche 911 GT3"`,
    /// `"no bystanders visible"`, `"no baked-in text or watermarks"`).
    pub criteria: Vec<String>,
}

impl VisionVerifyRequest {
    /// Build from an image URL and a list of criteria.
    pub fn new(image_url: impl Into<String>, criteria: Vec<String>) -> Self {
        Self {
            image_url: image_url.into(),
            criteria,
        }
    }
}

/// Per-criterion verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FindingStatus {
    /// Criterion clearly met.
    Pass,
    /// Criterion partially met or model uncertain. Worth a human look.
    Warn,
    /// Criterion clearly violated. Block the render.
    Fail,
}

/// One graded criterion.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Finding {
    /// The exact criterion text the model graded.
    pub criterion: String,
    /// Verdict.
    pub status: FindingStatus,
    /// Short rationale the model returned.
    pub reason: String,
}

/// Verification call result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VisionVerifyResult {
    /// Provider identifier (`fal-vision-verify`).
    pub provider: String,
    /// One `Finding` per criterion, in input order. If the parser
    /// couldn't recover a verdict for a criterion, that finding is
    /// emitted with `FindingStatus::Warn` and the raw model line as
    /// `reason` — never silently dropped.
    pub findings: Vec<Finding>,
    /// `false` if any finding is `Fail`. `Warn` does not flip this —
    /// callers decide whether to gate on warnings.
    pub overall_pass: bool,
}

/// Cluster trait shared by every vision-verify adapter.
pub trait VisionVerifyBackend {
    /// Provider name.
    fn name(&self) -> &'static str;
    /// Cost estimate.
    fn estimate_cost(&self, request: &VisionVerifyRequest) -> CostEstimate;
    /// Run the verification. Returns one `Finding` per input criterion.
    fn verify(
        &self,
        request: &VisionVerifyRequest,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<VisionVerifyResult>, BackendError>;
}

/// Text-prompted segmentation request — like bg-remove, but the prompt
/// names what to keep ("the car", "the person on the left").
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SegmentByTextRequest {
    /// Source image URL or local path.
    pub image: String,
    /// Text prompt naming the subject to keep.
    pub prompt: String,
}

impl SegmentByTextRequest {
    /// Build a minimum-viable request.
    pub fn new(image: impl Into<String>, prompt: impl Into<String>) -> Self {
        Self {
            image: image.into(),
            prompt: prompt.into(),
        }
    }
}

/// Cluster trait shared by every text-prompted segmentation adapter.
pub trait SegmentByTextBackend {
    /// Provider name.
    fn name(&self) -> &'static str;
    /// Cost estimate.
    fn estimate_cost(&self, request: &SegmentByTextRequest) -> CostEstimate;
    /// Segment by text. Returns a cached RGBA PNG with alpha=mask.
    fn segment(
        &self,
        request: &SegmentByTextRequest,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<ImageResult>, BackendError>;
}

/// Text-to-image request — generate a still from a prompt. Used for
/// environment plates in Path B (the backdrop the isolated subject
/// gets composited over).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Txt2ImgRequest {
    /// Generation prompt.
    pub prompt: String,
    /// Image-size hint (`landscape_16_9`, `square_hd`, `portrait_4_3`).
    #[serde(default = "default_image_size")]
    pub image_size: String,
    /// Random seed for reproducibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
}

fn default_image_size() -> String {
    "landscape_16_9".into()
}

impl Txt2ImgRequest {
    /// Build a minimum-viable request.
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            prompt: prompt.into(),
            image_size: default_image_size(),
            seed: None,
        }
    }
}

/// Cluster trait shared by every txt2img adapter.
pub trait Txt2ImgBackend {
    /// Provider name.
    fn name(&self) -> &'static str;
    /// Cost estimate.
    fn estimate_cost(&self, request: &Txt2ImgRequest) -> CostEstimate;
    /// Generate the still.
    fn generate(
        &self,
        request: &Txt2ImgRequest,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<ImageResult>, BackendError>;
}

/// Reference-conditioned image-gen request — generate a scene-aware
/// still conditioned on 1-10 reference images of the same subject.
/// Replaces the cutout-composite step: the model places the product
/// into the lighting, angle, and perspective of the prompted scene
/// rather than pasting an isolated cutout.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefConditionedImgRequest {
    /// Scene prompt — describes the environment, lighting, framing.
    pub prompt: String,
    /// 1-10 public HTTPS URLs of reference images. The provider needs
    /// fetchable URLs; local-path UX is wired separately (wb-m9qe).
    pub image_urls: Vec<String>,
    /// Image-size hint (`landscape_16_9`, `square_hd`, `portrait_4_3`).
    #[serde(default = "default_image_size")]
    pub image_size: String,
    /// Random seed for reproducibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
}

impl RefConditionedImgRequest {
    /// Build a minimum-viable request from a prompt + reference URLs.
    pub fn new(prompt: impl Into<String>, image_urls: Vec<String>) -> Self {
        Self {
            prompt: prompt.into(),
            image_urls,
            image_size: default_image_size(),
            seed: None,
        }
    }
}

/// Cluster trait shared by every reference-conditioned img-gen adapter.
pub trait RefConditionedImgGenBackend {
    /// Provider name.
    fn name(&self) -> &'static str;
    /// Cost estimate.
    fn estimate_cost(&self, request: &RefConditionedImgRequest) -> CostEstimate;
    /// Generate the still. Returns a cached image (PNG/JPG) on disk.
    fn generate(
        &self,
        request: &RefConditionedImgRequest,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<ImageResult>, BackendError>;
}

/// One background-removal request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BgRemoveRequest {
    /// Source image URL or local path. URL-accepting providers
    /// (birefnet) pass directly; local-path providers upload first.
    pub image: String,
    /// Optional output format hint. Most providers return PNG (alpha).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_format: Option<String>,
}

impl BgRemoveRequest {
    /// Build a minimum-viable request.
    pub fn new(image: impl Into<String>) -> Self {
        Self {
            image: image.into(),
            output_format: None,
        }
    }
}

/// Result of an image-processing call.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageResult {
    /// Provider identifier (`fal-birefnet`).
    pub provider: String,
    /// Cached image path on disk.
    pub image_path: PathBuf,
    /// File size in bytes.
    pub image_bytes: u64,
    /// Pixel dimensions.
    pub width: u32,
    /// Pixel height.
    pub height: u32,
    /// Mime type.
    pub mime: String,
}

/// Cluster trait shared by every bg-removal adapter.
pub trait BgRemoveBackend {
    /// Provider name (`"fal-birefnet"`).
    fn name(&self) -> &'static str;

    /// Estimate the cost.
    fn estimate_cost(&self, request: &BgRemoveRequest) -> CostEstimate;

    /// Remove the background. Returns the cached PNG path.
    fn remove_bg(
        &self,
        request: &BgRemoveRequest,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<ImageResult>, BackendError>;
}

/// Identity-similarity verification request — compute embedding-space
/// similarity between a master reference of the subject and a generated
/// candidate still. Used as the gate after every `SceneStill` gen to
/// detect drift (e.g. Seedream returning a different car make/watch
/// face/sneaker model than the references).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdentityCheckRequest {
    /// Public URL (or `data:` URL) of the master reference image of the
    /// subject — the ground-truth identity to verify against.
    pub reference_url: String,
    /// Public URL (or `data:` URL) of the generated still to verify.
    pub candidate_url: String,
}

impl IdentityCheckRequest {
    /// Build a minimum-viable request.
    pub fn new(
        reference_url: impl Into<String>,
        candidate_url: impl Into<String>,
    ) -> Self {
        Self {
            reference_url: reference_url.into(),
            candidate_url: candidate_url.into(),
        }
    }
}

/// Outcome of an identity-similarity check.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdentityCheckResult {
    /// Provider identifier (`fal-clip-similarity`).
    pub provider: String,
    /// Cosine similarity in `[0.0, 1.0]`. Higher is more similar.
    pub similarity: f32,
    /// True when `similarity >= threshold`.
    pub passes_threshold: bool,
    /// Threshold used at decision time. Echoed back so the caller can
    /// reason about borderline scores without re-deriving the cutoff.
    pub threshold: f32,
}

/// Cluster trait shared by every identity-similarity adapter. Adapters
/// either return a similarity score directly (CLIP-similarity-style
/// endpoint) or fetch embeddings for both images and cosine-sim them
/// locally — the trait hides which path is taken.
pub trait IdentitySimilarityBackend {
    /// Provider name.
    fn name(&self) -> &'static str;
    /// Cost estimate.
    fn estimate_cost(&self, request: &IdentityCheckRequest) -> CostEstimate;
    /// Compare candidate against reference. `threshold` controls the
    /// `passes_threshold` flag on the result; the raw `similarity` is
    /// always returned so the caller can apply a softer policy if needed.
    fn check(
        &self,
        request: &IdentityCheckRequest,
        threshold: f32,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<IdentityCheckResult>, BackendError>;
}

/// OCR request — extract recognized text from one image. Used as a
/// pre-overlay guard: if the generated still already has baked-in text
/// (signage, license plates, watermarks), the typography pass should
/// route HTML overlays away from that region.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrRequest {
    /// Image URL — `https://…` or a `data:` URL. The adapter does not
    /// fetch/upload — callers route local paths through `image_arg_to_url`.
    pub image_url: String,
}

impl OcrRequest {
    /// Build a minimum-viable request.
    pub fn new(image_url: impl Into<String>) -> Self {
        Self {
            image_url: image_url.into(),
        }
    }
}

/// One recognized text block.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrDetection {
    /// Recognized text content.
    pub text: String,
    /// `[x, y, w, h]` in image pixel coords, when the backend returns
    /// bboxes. `None` for text-only providers (Roboflow doctr).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bbox: Option<[u32; 4]>,
    /// Provider-reported confidence in `[0.0, 1.0]`. `None` for
    /// providers that return a single combined string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
}

/// OCR call result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrResult {
    /// Provider identifier (e.g. `roboflow-doctr`).
    pub provider: String,
    /// One entry per recognized text block, in reading order.
    pub detections: Vec<OcrDetection>,
    /// Every detection's `text` joined with `\n` — convenience for
    /// callers that only want a flat blob.
    pub combined_text: String,
}

/// Cluster trait shared by every OCR adapter.
pub trait OcrBackend {
    /// Provider name.
    fn name(&self) -> &'static str;
    /// Cost estimate.
    fn estimate_cost(&self, request: &OcrRequest) -> CostEstimate;
    /// Recognize text in the image.
    fn recognize(
        &self,
        request: &OcrRequest,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<OcrResult>, BackendError>;
}

/// Cosine similarity of two equal-length embedding vectors. Returns 0.0
/// when either vector has zero magnitude — keeps callers from having
/// to special-case the degenerate input.
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for (x, y) in a.iter().zip(b.iter()) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na <= f32::EPSILON || nb <= f32::EPSILON {
        return 0.0;
    }
    dot / (na.sqrt() * nb.sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_round_trips() {
        let req = BgRemoveRequest::new("https://example.com/car.jpg");
        let json = serde_json::to_string(&req).unwrap();
        let back: BgRemoveRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.image, "https://example.com/car.jpg");
    }

    #[test]
    fn identity_check_request_round_trips() {
        let req = IdentityCheckRequest::new(
            "https://example.com/ref.jpg",
            "https://example.com/cand.jpg",
        );
        let json = serde_json::to_string(&req).unwrap();
        let back: IdentityCheckRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.reference_url, "https://example.com/ref.jpg");
        assert_eq!(back.candidate_url, "https://example.com/cand.jpg");
    }

    #[test]
    fn ocr_result_round_trips() {
        let result = OcrResult {
            provider: "roboflow-doctr".into(),
            detections: vec![
                OcrDetection {
                    text: "STOP".into(),
                    bbox: Some([10, 20, 100, 40]),
                    confidence: Some(0.91),
                },
                OcrDetection {
                    text: "ONE WAY".into(),
                    bbox: None,
                    confidence: None,
                },
            ],
            combined_text: "STOP\nONE WAY".into(),
        };
        let json = serde_json::to_string(&result).unwrap();
        let back: OcrResult = serde_json::from_str(&json).unwrap();
        assert_eq!(back.provider, "roboflow-doctr");
        assert_eq!(back.detections.len(), 2);
        assert_eq!(back.detections[0].text, "STOP");
        assert_eq!(back.detections[0].bbox, Some([10, 20, 100, 40]));
        assert!(back.detections[1].bbox.is_none());
        assert_eq!(back.combined_text, "STOP\nONE WAY");
    }

    #[test]
    fn cosine_similarity_identical_is_one() {
        let v = vec![0.2f32, -0.5, 0.8, 0.1];
        let s = cosine_similarity(&v, &v);
        assert!((s - 1.0).abs() < 1e-5, "got {s}");
    }

    #[test]
    fn cosine_similarity_orthogonal_is_zero() {
        let a = vec![1.0f32, 0.0];
        let b = vec![0.0f32, 1.0];
        assert!(cosine_similarity(&a, &b).abs() < 1e-6);
    }

    #[test]
    fn cosine_similarity_handles_zero_and_mismatch() {
        assert_eq!(cosine_similarity(&[], &[]), 0.0);
        assert_eq!(cosine_similarity(&[1.0, 2.0], &[1.0]), 0.0);
        assert_eq!(cosine_similarity(&[0.0, 0.0], &[1.0, 1.0]), 0.0);
    }
}
