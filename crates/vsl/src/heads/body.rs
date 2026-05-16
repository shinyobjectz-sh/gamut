//! Body / person head — same MLP architecture as face/saliency heads,
//! trained against OpenCV HOG body labels (`tools/train-body-head.py`).
//!
//! Useful when face head misses but a person is still the subject:
//! action shots, distant subjects, side/back views. The BT picks
//! whichever subject has the largest area as primary; with both heads
//! emitting, the BT can fall back to body when face fails.

use super::{Head, HeadOutput, PatchInput, heatmap_to_bboxes, ort_anyhow};
use crate::types::DetectedObject;
use anyhow::{anyhow, Result};
use ort::session::Session;
use ort::value::Tensor;
use std::path::Path;
use std::sync::Mutex;

const SCORE_THRESHOLD: f32 = 0.45;

pub struct BodyHead {
    session: Mutex<Session>,
}

impl BodyHead {
    pub fn load(path: &Path) -> Result<Self> {
        // Tiny model → CPU. See heads/face.rs for the rationale.
        let session = crate::inference::open_session_cpu(path)?;
        Ok(Self { session: Mutex::new(session) })
    }
}

impl Head for BodyHead {
    fn name(&self) -> &str { "body" }

    fn run(&self, input: &PatchInput) -> Result<HeadOutput> {
        let patches = input.patches.clone();
        let n = patches.shape()[1];
        let n_side = (n as f64).sqrt() as usize;
        if n_side * n_side != n {
            return Err(anyhow!("body head expects square patch grid; got {n}"));
        }

        let in_tensor = Tensor::from_array(patches).map_err(ort_anyhow)?;
        let mut session = self.session.lock()
            .map_err(|_| anyhow!("body head session mutex poisoned"))?;
        let outputs = session
            .run(ort::inputs!["patches" => in_tensor])
            .map_err(ort_anyhow)?;
        let raw = outputs
            .get("scores")
            .ok_or_else(|| anyhow!("body head missing 'scores' output"))?;
        let (_shape, data) = raw.try_extract_tensor::<f32>().map_err(ort_anyhow)?;
        let scores: Vec<f32> = data.to_vec();

        let bboxes = heatmap_to_bboxes(&scores, n_side, SCORE_THRESHOLD, input);

        let mut objects = Vec::with_capacity(bboxes.len());
        for (i, (bbox, conf)) in bboxes.into_iter().enumerate() {
            objects.push(DetectedObject {
                tracking_id:        format!("body_{i}"),
                label:              "person".into(),
                confidence:         conf,
                face_bbox:          None,
                bbox,
                is_primary_subject: false,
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
