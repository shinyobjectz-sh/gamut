//! Saliency head — small MLP over DINOv3 patch features, emits a per-patch
//! "where would a human point" score. Trained on user clicks recorded by
//! the labeling studio (`reframeLabels` rows with `kind = "subject_pick"`).
//!
//! ONNX graph signature (matches face head — the only difference is the
//! semantic interpretation of the output):
//!
//!   input:  "patches"  (B, N, D)  f32
//!   output: "scores"   (B, N)     f32  — sigmoid attention probability
//!
//! Inference flow:
//!   patches → MLP → scores → reshape to (n_side × n_side)
//!     → argmax patch = saliency peak (in patch coords)
//!     → also threshold + cluster for any "salient blob" objects
//!
//! The peak feeds the editor's BT saliency branch directly; the cluster
//! bboxes go into FrameIndex.objects with label "salient".

use super::{Head, HeadOutput, PatchInput, heatmap_to_bboxes, ort_anyhow};
use crate::types::{DetectedObject, SaliencyPeak};
use anyhow::{anyhow, Result};
use ort::session::Session;
use ort::value::Tensor;
use std::path::Path;
use std::sync::Mutex;

// Bootstrap-trained heads on photo-only data tend to score lower on video
// frames (mild distribution shift). Tuned permissively for v0; once
// real user clicks supervise the head, retighten in v1.
const CLUSTER_THRESHOLD: f32 = 0.30;
const PEAK_FLOOR:        f32 = 0.05;    // emit peak unless scores are completely flat

pub struct SaliencyHead {
    session: Mutex<Session>,
}

impl SaliencyHead {
    pub fn load(path: &Path) -> Result<Self> {
        // Tiny model → CPU. See heads/face.rs for the rationale.
        let session = crate::inference::open_session_cpu(path)?;
        Ok(Self { session: Mutex::new(session) })
    }
}

impl Head for SaliencyHead {
    fn name(&self) -> &str { "saliency" }

    fn run(&self, input: &PatchInput) -> Result<HeadOutput> {
        let patches = input.patches.clone();
        let n = patches.shape()[1];
        let n_side = (n as f64).sqrt() as usize;
        if n_side * n_side != n {
            return Err(anyhow!("saliency head expects square patch grid; got {n}"));
        }

        let in_tensor = Tensor::from_array(patches).map_err(ort_anyhow)?;
        let mut session = self.session.lock()
            .map_err(|_| anyhow!("saliency head session mutex poisoned"))?;
        let outputs = session
            .run(ort::inputs!["patches" => in_tensor])
            .map_err(ort_anyhow)?;
        let raw = outputs
            .get("scores")
            .ok_or_else(|| anyhow!("saliency head missing 'scores' output"))?;
        let (_shape, data) = raw.try_extract_tensor::<f32>().map_err(ort_anyhow)?;
        let scores: Vec<f32> = data.to_vec();

        // Peak: argmax patch → center of that patch in native pixel space.
        let (peak_idx, peak_score) = scores.iter().enumerate()
            .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(i, v)| (i, *v))
            .ok_or_else(|| anyhow!("saliency head produced empty scores"))?;
        // Cheap visibility into how confident the head is on this frame.
        // Helps tune thresholds + spot distribution-shift collapse.
        tracing::debug!("saliency peak score = {peak_score:.3}");

        let saliency_peak = if peak_score >= PEAK_FLOOR {
            let (row, col) = (peak_idx / n_side, peak_idx % n_side);
            let patch_px_x = input.img_w as f32 / n_side as f32;
            let patch_px_y = input.img_h as f32 / n_side as f32;
            let scale_x = input.native_w as f32 / input.img_w as f32;
            let scale_y = input.native_h as f32 / input.img_h as f32;
            Some(SaliencyPeak {
                x:        (col as f32 + 0.5) * patch_px_x * scale_x,
                y:        (row as f32 + 0.5) * patch_px_y * scale_y,
                strength: peak_score,
            })
        } else {
            None
        };

        // Cluster bboxes for any "salient blob" — useful as a fallback
        // when the face head misses or the subject is non-face (object,
        // animal, scene element).
        let bboxes = heatmap_to_bboxes(&scores, n_side, CLUSTER_THRESHOLD, input);
        let mut objects = Vec::with_capacity(bboxes.len());
        for (i, (bbox, conf)) in bboxes.into_iter().enumerate() {
            objects.push(DetectedObject {
                tracking_id:        format!("salient_{i}"),
                label:              "salient".into(),
                confidence:         conf,
                face_bbox:          None,
                bbox,
                is_primary_subject: false,         // Heads::run_all decides
                is_offscreen:       false,
                feature_hash:       None,
                face_embedding:     None,
                pose_keypoints:     None,
                gaze:               None,
            });
        }

        Ok(HeadOutput { objects, saliency_peak })
    }
}
