//! Face head — small MLP over DINOv3 patch features, emits a per-patch
//! face-presence score. The head's ONNX graph signature:
//!
//!   input:  "patches"  (B, N, D)  f32      — DINOv3 patch tokens
//!   output: "scores"   (B, N)     f32      — sigmoid face-probability
//!
//! Trained by `tools/train-face-head.py` over Unsplash photos auto-labeled
//! by MediaPipe (see `tools/auto-label-faces.py`).
//!
//! Inference flow:
//!   patches (B, N, D)
//!     → ONNX MLP
//!     → scores (B, N)
//!     → reshape to (n_side × n_side)
//!     → threshold + cluster (in heads/mod.rs)
//!     → DetectedObject list with face_bbox set + label "face"

use super::{Head, HeadOutput, PatchInput, heatmap_to_bboxes, ort_anyhow};
use crate::types::DetectedObject;
use anyhow::{anyhow, Result};
use ort::session::Session;
use ort::value::Tensor;
use std::path::Path;
use std::sync::Mutex;

const SCORE_THRESHOLD: f32 = 0.5;

pub struct FaceHead {
    session: Mutex<Session>,
}

impl FaceHead {
    pub fn load(path: &Path) -> Result<Self> {
        // Tiny model — CPU beats CoreML by ~5× because CoreML's per-call
        // dispatch overhead dominates the actual inference. See
        // inference::open_session_cpu for the measurement.
        let session = crate::inference::open_session_cpu(path)?;
        Ok(Self { session: Mutex::new(session) })
    }
}

impl Head for FaceHead {
    fn name(&self) -> &str { "face" }

    fn run(&self, input: &PatchInput) -> Result<HeadOutput> {
        let patches = input.patches.clone();
        let n = patches.shape()[1];
        let n_side = (n as f64).sqrt() as usize;
        if n_side * n_side != n {
            return Err(anyhow!("face head expects square patch grid; got {n} patches"));
        }

        let in_tensor = Tensor::from_array(patches).map_err(ort_anyhow)?;
        let mut session = self.session.lock()
            .map_err(|_| anyhow!("face head session mutex poisoned"))?;
        let outputs = session
            .run(ort::inputs!["patches" => in_tensor])
            .map_err(ort_anyhow)?;
        let raw = outputs
            .get("scores")
            .ok_or_else(|| anyhow!("face head missing 'scores' output"))?;
        let (_shape, data) = raw.try_extract_tensor::<f32>().map_err(ort_anyhow)?;
        let scores: Vec<f32> = data.to_vec();

        let bboxes = heatmap_to_bboxes(&scores, n_side, SCORE_THRESHOLD, input);

        let mut objects = Vec::with_capacity(bboxes.len());
        for (i, (bbox, conf)) in bboxes.into_iter().enumerate() {
            objects.push(DetectedObject {
                tracking_id:        format!("face_{i}"),
                label:              "face".into(),
                confidence:         conf,
                face_bbox:          Some(bbox.clone()),
                bbox,
                is_primary_subject: false,         // set by Heads::run_all
                is_offscreen:       false,
                feature_hash:       None,
                face_embedding:     None,
                pose_keypoints:     None,
                gaze:               None,
            });
        }

        Ok(HeadOutput { objects, ..Default::default() })
    }
}
