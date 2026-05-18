//! Image-processing clusters — operations that take an image and emit
//! a modified image.
//!
//! - **`BgRemove`** — universal foreground/background split (birefnet).
//! - **`SegmentByText`** — text-prompted segmentation, returns alpha
//!   cut of *just* the subject named in the prompt (EVF-SAM).
//! - **`Txt2Img`** — generate stills (Flux Schnell). Used for
//!   environment plates in Path B.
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
}
