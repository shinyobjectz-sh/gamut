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

/// Cluster identifier for VISTA-style pairwise comparison — used in
/// cache keys for the `pairwise-tournament` selection policy.
pub const CLUSTER_PAIRWISE_COMPARE: &str = "image_pairwise_compare";

/// Cluster identifier for OCR (baked-text detection).
pub const CLUSTER_OCR: &str = "image_ocr";

/// Cluster identifier for instruction-driven surgical edits (Flux Kontext).
/// Used in cache keys.
pub const CLUSTER_INSTRUCTION_EDIT: &str = "instruction-edit";

/// Cluster identifier for face detection (yolov8-shaped bbox detectors).
/// Used in cache keys for the Roboflow `face-detection-mik1i` adapter
/// and any future drop-in replacements.
pub const CLUSTER_FACE_DETECT: &str = "image_face_detect";

/// Cluster identifier for low-denoise img2img refinement — the inner
/// step of the face-refine paste-back pipeline (HelloRob template).
/// Distinct from `CLUSTER_INSTRUCTION_EDIT` because the knob that matters
/// here is `strength` (the denoise fraction), not a free-form instruction.
pub const CLUSTER_LOW_DENOISE_IMG2IMG: &str = "image_low_denoise_img2img";

/// Cluster identifier for final-pass image upscale (single still polish —
/// SUPIR, clarity, ESRGAN-family).
pub const CLUSTER_UPSCALE_IMAGE: &str = "image_upscale";

/// Cluster identifier for final-pass video upscale (the last stage of
/// the production pipeline — Topaz, SeedVR2, …). The ComfyUI audit flags
/// this as the single largest perceived-quality lever — 6/15 surveyed
/// production workflows run a final upscale pass.
pub const CLUSTER_UPSCALE_VIDEO: &str = "video_upscale";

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

/// Instruction-edit request — surgical edit of an existing image by
/// natural-language instruction. The whole point is to preserve every
/// pixel the model isn't asked to touch. Mask is optional and currently
/// ignored by `fal-ai/flux-pro/kontext/max` (instruction-only); kept on
/// the request shape so a future masked variant can use it without
/// breaking callers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstructionEditRequest {
    /// Source image — `https://…` or a `data:` URL. Callers route local
    /// paths through `image_arg_to_url` first.
    pub source_image_url: String,
    /// Plain-language edit description, e.g.
    /// `"replace the red can with a blue can, leave everything else unchanged"`.
    pub instruction: String,
    /// Optional region-constraint mask (white inside the editable area,
    /// black outside). Passed through to providers that accept it;
    /// Kontext Max currently ignores it. Callers that need region
    /// precision should bake the region into `instruction` text via
    /// [`region_to_instruction_hint`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask_url: Option<String>,
    /// Optional guidance scale (>= 1.0 for Kontext Max).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guidance_scale: Option<f32>,
    /// Optional inference-step count (<= 50 for Kontext Max).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub num_inference_steps: Option<u32>,
    /// Random seed for reproducibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
}

impl InstructionEditRequest {
    /// Build a minimum-viable request.
    pub fn new(source_image_url: impl Into<String>, instruction: impl Into<String>) -> Self {
        Self {
            source_image_url: source_image_url.into(),
            instruction: instruction.into(),
            mask_url: None,
            guidance_scale: None,
            num_inference_steps: None,
            seed: None,
        }
    }
}

/// Cluster trait shared by every instruction-edit adapter.
pub trait InstructionEditBackend {
    /// Provider name.
    fn name(&self) -> &'static str;
    /// Cost estimate.
    fn estimate_cost(&self, request: &InstructionEditRequest) -> CostEstimate;
    /// Run the surgical edit. Returns the cached image on disk.
    fn instruction_edit(
        &self,
        request: &InstructionEditRequest,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<ImageResult>, BackendError>;
}

/// Convert a `Finding` whose status is `Fail` into a Kontext-shaped edit
/// instruction. Returns `None` for `Pass` / `Warn` findings — callers
/// gate on `Fail` only.
///
/// The conversion picks the wording from the `reason` field when it
/// names specific offending tokens (a misspelling like `"PORZCHE
/// instead of PORSCHE"`, a banned element like `"license plate
/// visible"`), and otherwise falls back to repairing the criterion
/// directly. Every output ends with the literal trailing clause
/// `", leave everything else unchanged"` — that's the empirically
/// load-bearing phrase that keeps Kontext from re-rolling the frame.
pub fn finding_to_kontext_instruction(finding: &Finding) -> Option<String> {
    if finding.status != FindingStatus::Fail {
        return None;
    }
    let reason = finding.reason.trim();
    let criterion = finding.criterion.trim();
    let body = if let Some(edit) = reason_to_replacement(reason) {
        edit
    } else if let Some(removal) = reason_to_removal(reason, criterion) {
        removal
    } else if !reason.is_empty() {
        format!("fix this: {reason}. Ensure the result satisfies: {criterion}")
    } else {
        format!("edit the image so that: {criterion}")
    };
    Some(format!("{body}, leave everything else unchanged"))
}

/// Heuristic: `"X instead of Y"` → `"replace 'X' with 'Y'"`. Returns
/// `None` when the reason doesn't contain the pivot phrase.
fn reason_to_replacement(reason: &str) -> Option<String> {
    let lowered = reason.to_lowercase();
    let pivot = " instead of ";
    let idx = lowered.find(pivot)?;
    let wrong = reason[..idx].trim().trim_matches('\'').trim_matches('"');
    let right_start = idx + pivot.len();
    let right_raw = reason[right_start..]
        .trim_end_matches(|c: char| c == '.' || c == '!' || c == ';')
        .trim();
    let right = right_raw.trim_matches('\'').trim_matches('"');
    if wrong.is_empty() || right.is_empty() {
        return None;
    }
    Some(format!("replace '{wrong}' with '{right}'"))
}

/// Heuristic: reasons like `"license plate visible"` /
/// `"baked-in watermark"` / `"bystanders present"` → removal
/// instruction. The removal path only fires when the criterion is
/// itself phrased negatively (`"no X"`) — otherwise positive criteria
/// like `"subject is a green car"` would get garbled into "remove the
/// color" when the reason contains an incidental "appears".
fn reason_to_removal(reason: &str, criterion: &str) -> Option<String> {
    let lowered_reason = reason.to_lowercase();
    let lowered_criterion = criterion.to_lowercase();
    const REMOVAL_CUES: &[&str] = &[
        "visible",
        "present",
        "shows",
        "showing",
        "contains",
        "baked-in",
        "baked in",
    ];
    let reason_has_cue = REMOVAL_CUES.iter().any(|c| lowered_reason.contains(c));
    let criterion_is_negative = lowered_criterion.starts_with("no ");
    if !reason_has_cue && !criterion_is_negative {
        return None;
    }
    // Prefer the criterion's noun phrase when negative; otherwise lift
    // the head of the reason (everything before the cue word).
    let noun = if let Some(rest) = lowered_criterion.strip_prefix("no ") {
        rest.trim().to_string()
    } else {
        let cue_idx = REMOVAL_CUES
            .iter()
            .filter_map(|c| lowered_reason.find(c))
            .min()
            .unwrap_or(lowered_reason.len());
        let head = lowered_reason[..cue_idx].trim();
        if head.is_empty() {
            return None;
        }
        head.to_string()
    };
    if noun.is_empty() {
        return None;
    }
    Some(format!("remove the {noun}"))
}

/// Translate a pixel-space bbox into a coarse instruction hint
/// ("in the upper-right region", "in the bottom-center quadrant").
/// Used by the CLI `--region` flag to add a location qualifier to an
/// instruction. `image_w` and `image_h` are the source dimensions.
///
/// The output is in spatial-third terminology (upper / middle / lower
/// crossed with left / center / right) — coarser than pixels, more
/// stable in Kontext's prompt vocabulary.
pub fn region_to_instruction_hint(
    bbox: [u32; 4],
    image_w: u32,
    image_h: u32,
) -> String {
    let [x, y, w, h] = bbox;
    let cx = x.saturating_add(w / 2);
    let cy = y.saturating_add(h / 2);
    let third_w = image_w.max(1) / 3;
    let third_h = image_h.max(1) / 3;
    let vert = if cy < third_h {
        "upper"
    } else if cy < third_h * 2 {
        "middle"
    } else {
        "lower"
    };
    let horiz = if cx < third_w {
        "left"
    } else if cx < third_w * 2 {
        "center"
    } else {
        "right"
    };
    if vert == "middle" && horiz == "center" {
        "in the center of the image".to_string()
    } else {
        format!("in the {vert}-{horiz} region of the image")
    }
}

/// Final-pass upscale request — works for both single stills and video
/// clips. The adapter routes based on which sub-trait it implements
/// (image-only adapters reject video URLs and vice-versa); the CLI's
/// `auto` mode picks the adapter by input extension.
///
/// Exactly one of `target_scale` or `target_resolution` must take effect
/// at the adapter — when both are set, `target_resolution` wins (it's
/// the more specific knob). When neither is meaningful (`target_scale`
/// at 1.0 and `target_resolution` `None`), the adapter falls back to
/// its provider-default scale (typically 2×).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UpscaleRequest {
    /// Source asset URL — image (`png`/`jpg`/`webp`) or video
    /// (`mp4`/`mov`/`webm`). Adapter validates the input shape.
    pub source_url: String,
    /// Multiplicative scale factor (`2.0`, `4.0`). Ignored when
    /// `target_resolution` is `Some`.
    pub target_scale: f32,
    /// Optional explicit `(width, height)` target. Overrides
    /// `target_scale` when set. Adapters that only accept a scale
    /// factor map this to the nearest supported scale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_resolution: Option<(u32, u32)>,
}

impl UpscaleRequest {
    /// Build a minimum-viable request — defaults to 2× scale.
    pub fn new(source_url: impl Into<String>) -> Self {
        Self {
            source_url: source_url.into(),
            target_scale: 2.0,
            target_resolution: None,
        }
    }

    /// Builder-style — set the scale factor.
    pub fn with_scale(mut self, scale: f32) -> Self {
        self.target_scale = scale;
        self
    }

    /// Builder-style — pin an explicit `(width, height)` target.
    pub fn with_resolution(mut self, w: u32, h: u32) -> Self {
        self.target_resolution = Some((w, h));
        self
    }
}

/// Result of a final-pass upscale. Mirrors `ImageResult` / `VideoResult`
/// fields the consumer cares about — provider, cached path, dimensions
/// — without forcing the caller to discriminate between still and
/// clip results upfront.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UpscaleResponse {
    /// Provider identifier (`fal-supir`, `fal-topaz-video-upscale`).
    pub provider: String,
    /// Cached output path on disk.
    pub output_path: PathBuf,
    /// Asset size in bytes.
    pub output_bytes: u64,
    /// Output pixel width.
    pub width: u32,
    /// Output pixel height.
    pub height: u32,
    /// Mime type of the output (`image/png`, `video/mp4`, …).
    pub mime: String,
    /// Convenience alias for `output_path.display().to_string()` — the
    /// public URL is not retained because cache assets live on disk
    /// behind the canonical pathway.
    pub url: String,
}

/// Cluster trait shared by every final-pass upscale adapter. One trait
/// covers both image and video adapters — the `UpscaleRequest` carries
/// a URL and adapters reject inputs of the wrong shape during validation.
pub trait UpscaleBackend {
    /// Provider name.
    fn name(&self) -> &'static str;
    /// Cost estimate for this specific request.
    fn estimate_cost(&self, request: &UpscaleRequest) -> CostEstimate;
    /// Run the upscale. Returns a cached asset.
    fn upscale(
        &self,
        request: &UpscaleRequest,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<UpscaleResponse>, BackendError>;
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

/// Face-detection request — locate every face in one image and return
/// its bounding box plus the model's confidence. Powers the
/// face-crop refine paste-back pipeline (HelloRob template — the
/// "make human faces stop looking plastic" step).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FaceDetectRequest {
    /// Image URL — `https://…` or a `data:` URL. Local-path callers
    /// route through `image_arg_to_url` first.
    pub image_url: String,
    /// Minimum confidence threshold in `[0.0, 1.0]`. Detections below
    /// this are dropped. The adapter forwards this to provider-side
    /// filtering when possible and re-checks locally so the contract
    /// is uniform.
    pub min_confidence: f32,
}

impl FaceDetectRequest {
    /// Build a request with a sensible default threshold (`0.5`).
    pub fn new(image_url: impl Into<String>) -> Self {
        Self {
            image_url: image_url.into(),
            min_confidence: 0.5,
        }
    }

    /// Builder-style — override the minimum confidence.
    pub fn with_min_confidence(mut self, conf: f32) -> Self {
        self.min_confidence = conf;
        self
    }
}

/// One face detection — bbox in original-image pixel coordinates plus
/// the provider's confidence score.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct FaceDetection {
    /// `[x, y, w, h]` in pixels, top-left origin. Always clamped into
    /// image bounds by the adapter.
    pub bbox: [u32; 4],
    /// Confidence in `[0.0, 1.0]`. Higher is more confident.
    pub confidence: f32,
}

/// Face-detection call result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FaceDetectResult {
    /// Provider id (`roboflow-face-detection-mik1i`).
    pub provider: String,
    /// Source image dimensions in pixels — adapters echo these back so
    /// downstream crop math doesn't have to re-open the original to
    /// check bounds.
    pub image_width: u32,
    /// Source image height.
    pub image_height: u32,
    /// Detections sorted by descending confidence. May be empty when
    /// no faces clear `min_confidence`.
    pub detections: Vec<FaceDetection>,
}

/// Cluster trait shared by every face-detection adapter.
pub trait FaceDetectBackend {
    /// Provider name.
    fn name(&self) -> &'static str;
    /// Cost estimate.
    fn estimate_cost(&self, request: &FaceDetectRequest) -> CostEstimate;
    /// Run face detection. Returns bboxes + confidences.
    fn detect_faces(
        &self,
        request: &FaceDetectRequest,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<FaceDetectResult>, BackendError>;
}

/// Low-denoise img2img request — runs an existing image back through a
/// diffusion model at low `strength` (typically 0.15-0.25) so the
/// identity is preserved but skin micro-detail, hair edges, and eye
/// catchlights are restored. The inner step of the face-refine
/// paste-back pipeline.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LowDenoiseImg2ImgRequest {
    /// Source image URL or `data:` URL.
    pub image_url: String,
    /// Generation prompt — describe what the input contains, not what
    /// you want it to change into. For face-refine this is typically
    /// `"portrait of a person, detailed skin texture, natural lighting"`.
    pub prompt: String,
    /// Denoise fraction in `[0.0, 1.0]`. The whole point of this trait
    /// is that the value here is *low* — `0.2` keeps identity intact,
    /// `0.5+` starts re-rolling the face entirely.
    pub strength: f32,
    /// Optional inference-step count. Provider clamps to its supported
    /// range; `None` lets the provider choose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub num_inference_steps: Option<u32>,
    /// Random seed for reproducibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
}

impl LowDenoiseImg2ImgRequest {
    /// Build a minimum-viable request.
    pub fn new(
        image_url: impl Into<String>,
        prompt: impl Into<String>,
        strength: f32,
    ) -> Self {
        Self {
            image_url: image_url.into(),
            prompt: prompt.into(),
            strength,
            num_inference_steps: None,
            seed: None,
        }
    }
}

/// Cluster trait shared by every low-denoise img2img adapter.
pub trait LowDenoiseImg2ImgBackend {
    /// Provider name.
    fn name(&self) -> &'static str;
    /// Cost estimate.
    fn estimate_cost(&self, request: &LowDenoiseImg2ImgRequest) -> CostEstimate;
    /// Run the refine pass. Returns the refined image on disk.
    fn refine(
        &self,
        request: &LowDenoiseImg2ImgRequest,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<ImageResult>, BackendError>;
}

/// One VISTA-style pairwise comparison request — the VLM grades two
/// candidate stills against the brief across four dimensions and picks
/// a winner per dimension. The pair-aggregator (`variants::aggregate_pair`)
/// then turns the dim-level verdicts into a single pair verdict.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairwiseCompareRequest {
    /// Image URL of candidate A (`https://…` or `data:` URL). Caller
    /// routes local paths through `image_arg_to_url` first.
    pub image_a_url: String,
    /// Image URL of candidate B — same constraints.
    pub image_b_url: String,
    /// Excerpt from the brief that names the subject, the desired mood,
    /// the audience. Kept short — the VLM doesn't need the whole brief.
    pub brief_excerpt: String,
    /// The specific shot's prompt — what this frame is supposed to show.
    pub shot_prompt: String,
}

impl PairwiseCompareRequest {
    /// Build from two image URLs + brief context + shot prompt.
    pub fn new(
        image_a_url: impl Into<String>,
        image_b_url: impl Into<String>,
        brief_excerpt: impl Into<String>,
        shot_prompt: impl Into<String>,
    ) -> Self {
        Self {
            image_a_url: image_a_url.into(),
            image_b_url: image_b_url.into(),
            brief_excerpt: brief_excerpt.into(),
            shot_prompt: shot_prompt.into(),
        }
    }
}

/// VISTA pairwise call result — mirrors `variants::PairJudgments` but
/// kept in the backends layer so adapters don't need to know about the
/// variant orchestration module.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairwiseCompareResult {
    /// Provider identifier (`fal-pairwise-compare`).
    pub provider: String,
    /// Verdict on subject fidelity — `"A"` | `"B"` | `"tie"`.
    pub subject_fidelity: String,
    /// Verdict on composition.
    pub composition: String,
    /// Verdict on lighting + color.
    pub lighting_color: String,
    /// Verdict on production polish.
    pub production: String,
    /// Free-form rationale (one sentence per dimension, max four).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rationale: String,
}

/// Cluster trait shared by every pairwise-comparison adapter.
pub trait PairwiseCompareBackend {
    /// Provider name.
    fn name(&self) -> &'static str;
    /// Cost estimate for one pair comparison.
    fn estimate_cost(&self, request: &PairwiseCompareRequest) -> CostEstimate;
    /// Run the pair comparison. Returns the four per-dim verdicts.
    fn compare(
        &self,
        request: &PairwiseCompareRequest,
        mode: RunMode,
    ) -> Result<BackendCallOutcome<PairwiseCompareResult>, BackendError>;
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

    fn fail(criterion: &str, reason: &str) -> Finding {
        Finding {
            criterion: criterion.into(),
            status: FindingStatus::Fail,
            reason: reason.into(),
        }
    }

    #[test]
    fn finding_pass_or_warn_returns_none() {
        let pass = Finding {
            criterion: "subject is correct".into(),
            status: FindingStatus::Pass,
            reason: "matches".into(),
        };
        assert!(finding_to_kontext_instruction(&pass).is_none());
        let warn = Finding {
            criterion: "subject is correct".into(),
            status: FindingStatus::Warn,
            reason: "uncertain".into(),
        };
        assert!(finding_to_kontext_instruction(&warn).is_none());
    }

    #[test]
    fn finding_misspelling_becomes_replace_instruction() {
        let f = fail("logo reads PORSCHE", "PORZCHE instead of PORSCHE");
        let out = finding_to_kontext_instruction(&f).unwrap();
        assert!(out.contains("replace 'PORZCHE' with 'PORSCHE'"), "got: {out}");
        assert!(out.ends_with(", leave everything else unchanged"));
    }

    #[test]
    fn finding_misspelling_with_quotes_strips_them() {
        let f = fail("badge text correct", "'BUY NWO' instead of 'BUY NOW'");
        let out = finding_to_kontext_instruction(&f).unwrap();
        assert!(out.contains("replace 'BUY NWO' with 'BUY NOW'"), "got: {out}");
    }

    #[test]
    fn finding_banned_element_visible_becomes_removal() {
        let f = fail("no license plate", "license plate visible on the rear bumper");
        let out = finding_to_kontext_instruction(&f).unwrap();
        assert!(out.contains("remove the license plate"), "got: {out}");
        assert!(out.ends_with(", leave everything else unchanged"));
    }

    #[test]
    fn finding_baked_in_watermark_becomes_removal() {
        let f = fail("no baked-in text or watermarks", "baked-in watermark in lower right");
        let out = finding_to_kontext_instruction(&f).unwrap();
        assert!(out.contains("remove the"), "got: {out}");
        assert!(out.contains("baked-in text or watermarks") || out.contains("watermark"));
    }

    #[test]
    fn finding_bystanders_present_becomes_removal() {
        let f = fail("no bystanders visible", "two bystanders present in background");
        let out = finding_to_kontext_instruction(&f).unwrap();
        assert!(out.contains("remove the bystanders visible"), "got: {out}");
    }

    #[test]
    fn finding_freeform_reason_falls_back_to_repair_clause() {
        let f = fail(
            "subject is a green Porsche 911 GT3",
            "color appears teal rather than the requested green",
        );
        let out = finding_to_kontext_instruction(&f).unwrap();
        assert!(out.contains("fix this") || out.contains("edit the image"), "got: {out}");
        assert!(out.ends_with(", leave everything else unchanged"));
    }

    #[test]
    fn finding_empty_reason_uses_criterion() {
        let f = fail("subject is a green car", "");
        let out = finding_to_kontext_instruction(&f).unwrap();
        assert!(out.contains("subject is a green car"));
    }

    #[test]
    fn region_hint_upper_left_corner() {
        let h = region_to_instruction_hint([10, 10, 50, 50], 900, 600);
        assert_eq!(h, "in the upper-left region of the image");
    }

    #[test]
    fn region_hint_lower_right_corner() {
        let h = region_to_instruction_hint([700, 500, 100, 100], 900, 600);
        assert_eq!(h, "in the lower-right region of the image");
    }

    #[test]
    fn region_hint_dead_center_is_special_cased() {
        let h = region_to_instruction_hint([400, 250, 100, 100], 900, 600);
        assert_eq!(h, "in the center of the image");
    }

    #[test]
    fn instruction_edit_request_round_trips() {
        let req = InstructionEditRequest::new(
            "https://x/y.png",
            "replace red can with blue can, leave everything else unchanged",
        );
        let json = serde_json::to_string(&req).unwrap();
        let back: InstructionEditRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.source_image_url, "https://x/y.png");
        assert!(back.instruction.starts_with("replace red can"));
        assert!(back.mask_url.is_none());
    }

    #[test]
    fn face_detect_request_round_trips() {
        let req = FaceDetectRequest::new("https://x/y.png").with_min_confidence(0.7);
        let json = serde_json::to_string(&req).unwrap();
        let back: FaceDetectRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.image_url, "https://x/y.png");
        assert!((back.min_confidence - 0.7).abs() < 1e-6);
    }

    #[test]
    fn face_detect_result_round_trips() {
        let r = FaceDetectResult {
            provider: "roboflow-face-detection-mik1i".into(),
            image_width: 400,
            image_height: 352,
            detections: vec![FaceDetection {
                bbox: [130, 8, 141, 212],
                confidence: 0.89,
            }],
        };
        let json = serde_json::to_string(&r).unwrap();
        let back: FaceDetectResult = serde_json::from_str(&json).unwrap();
        assert_eq!(back.detections.len(), 1);
        assert_eq!(back.detections[0].bbox, [130, 8, 141, 212]);
    }

    #[test]
    fn low_denoise_img2img_request_round_trips() {
        let req = LowDenoiseImg2ImgRequest::new(
            "https://x/y.png",
            "portrait of a person, detailed skin texture",
            0.2,
        );
        let json = serde_json::to_string(&req).unwrap();
        let back: LowDenoiseImg2ImgRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.image_url, "https://x/y.png");
        assert!((back.strength - 0.2).abs() < 1e-6);
        assert!(back.num_inference_steps.is_none());
    }
}
