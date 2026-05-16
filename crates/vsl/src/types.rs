//! Wire types — kept structurally identical to `types.ts` on the editor
//! side. When fields change here, update both that file and the validator
//! in `videoReframeInternal.ts`.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bbox {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedObject {
    pub tracking_id:        String,
    pub label:              String,
    pub confidence:         f32,
    pub bbox:               Bbox,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub face_bbox:          Option<Bbox>,
    pub is_primary_subject: bool,
    pub is_offscreen:       bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feature_hash:       Option<String>,
    /// ArcFace 512-d L2-normalized embedding. Present only on
    /// face-labelled objects after the face_rec stage runs. Cosine
    /// similarity ≥ ~0.55 ≈ same person.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub face_embedding:     Option<Vec<f32>>,
    /// 17 COCO-topology keypoints (nose, eyes, ears, shoulders, elbows,
    /// wrists, hips, knees, ankles), set by the `pose` stage on
    /// person/face objects matched by IoU. Coordinates are in source
    /// pixels; (0, 0, 0) means "not detected with confidence".
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub pose_keypoints:     Option<Vec<PoseKeypoint>>,
    /// Head-pose proxy derived from pose_keypoints (yaw / pitch / roll
    /// in radians). Powers lead-room composition — a face yawed right
    /// gets more space on its right. None when the gaze stage didn't
    /// run or the face had insufficient visible landmarks.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub gaze:               Option<Gaze>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Gaze {
    /// Horizontal head turn in radians. Negative = looking left,
    /// positive = looking right. Range ~[-0.7, 0.7] (~±40°).
    pub yaw:        f32,
    /// Vertical head turn in radians. Negative = looking up, positive
    /// = looking down.
    pub pitch:      f32,
    /// Head tilt in radians (eye-line off horizontal).
    pub roll:       f32,
    /// Product of input keypoint confidences. Below ~0.3 the estimate
    /// is unreliable; consumers can threshold.
    pub confidence: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PoseKeypoint {
    pub x:          f32,
    pub y:          f32,
    pub confidence: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextRegion {
    pub text:       String,
    pub bbox:       Bbox,
    pub confidence: f32,
    /// True when classified as added overlay text (chyron / lower-third /
    /// recurring-position) rather than text that lives in the scene.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub is_overlay: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameIndex {
    pub frame_idx:    u32,
    pub timestamp_ms: u64,
    pub objects:      Vec<DetectedObject>,
    pub text_regions: Vec<TextRegion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene_caption: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saliency_peak: Option<SaliencyPeak>,
    /// Normalized [0..1] focus score per cell of an N×N grid (row-major).
    /// `focus_grid` says how big N is. Empty when the focus stage didn't run.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub focus_map:    Vec<f32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub focus_grid:   Option<u32>,
    /// Normalized [0..1] relative depth per cell of a 16×16 grid
    /// (row-major). 1 = closest. None when the depth stage didn't run.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub depth_grid:   Option<Vec<f32>>,
    /// Optical-flow summary against the previous sampled frame.
    /// Empty for the first sampled frame and when the flow stage
    /// didn't run.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub flow:         Option<FlowSummary>,
    /// TransNetV2 probability this frame is a shot transition (0..1).
    /// Threshold ~0.5 to mark a cut.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub scene_cut_score: Option<f32>,
    /// CLIP ViT-B/32 image embedding (512-d, L2-normalized). Set when
    /// the `clip` capability ran. Foundation for auto-thumbnails,
    /// B-roll matching, and zero-shot search.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub clip_embedding: Option<Vec<f32>>,
    /// LAION-Aesthetics score for this frame, roughly 1..10 where
    /// higher = more aesthetic. Computed via CLIP-L/14 → MLP head.
    /// Powers auto-thumbnails (argmax) and crop-quality gating.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub aesthetic_score: Option<f32>,
    /// SAM3 instance segmentation masks. Each entry has a flat polygon
    /// outline. Empty / None when the SAM3 stage didn't run.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub masks:        Option<Vec<crate::analysis::Sam3Mask>>,
    pub confidence:    f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowSummary {
    /// Mean horizontal pixel motion (source coords). Positive = scene
    /// content moves right (camera panned left).
    pub dx:         f32,
    /// Mean vertical pixel motion. Positive = scene content moves down.
    pub dy:         f32,
    /// sqrt(dx² + dy²) — handy for "is the camera moving at all".
    pub magnitude:  f32,
    /// Positive = camera zooming in (or subject coming closer);
    /// negative = zooming out. Computed from divergence of cell flows.
    pub divergence: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaliencyPeak { pub x: f32, pub y: f32, pub strength: f32 }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioWord {
    pub text:     String,
    pub start_ms: u64,
    pub end_ms:   u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioSegment {
    pub start_ms:         u64,
    pub end_ms:           u64,
    pub speaker_id:       String,
    #[serde(skip_serializing_if = "Option::is_none")] pub text:            Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")] pub words:           Option<Vec<AudioWord>>,
    #[serde(skip_serializing_if = "Option::is_none")] pub lip_sync_face_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")] pub lip_sync_conf:    Option<f32>,
}
