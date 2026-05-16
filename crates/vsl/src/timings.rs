//! Per-stage timing for the batch analysis pipeline.
//!
//! Every analysis stage that runs inside a job (probe, decode, backbone,
//! heads, focus, OCR, …) reports its elapsed time here. The aggregate
//! is shipped to Convex on the final progress ping so the editor can
//! show "analyzed in 14.3s · DINO 8s · heads 1.2s · focus 0.3s · …".
//!
//! Why an explicit struct rather than scattered tracing logs: the user
//! wants this measurable from the UI without grepping logs, and we want
//! to spot regressions when a new stage gets added.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Timings {
    pub probe_ms:           u64,
    pub decode_ms:          u64,
    pub backbone_ms:        u64,
    pub heads_ms:           u64,
    pub focus_ms:           u64,
    pub ocr_ms:             u64,
    pub face_rec_ms:        u64,
    pub pose_ms:            u64,
    pub depth_ms:           u64,
    pub clip_ms:            u64,
    pub aesthetic_ms:       u64,
    pub flow_ms:            u64,
    pub gaze_ms:            u64,
    pub audio_signals_ms:   u64,
    pub audio_classify_ms:  u64,
    pub segmentation_ms:    u64,
    pub tracking_ms:        u64,
    pub convex_write_ms:    u64,
    pub audio_ms:           u64,
    pub total_ms:           u64,
    pub frame_count:        u32,
}

/// Lightweight stopwatch helper. `let _g = t.section();` records elapsed
/// time into the field returned by `accessor` when the guard drops.
pub struct StopwatchGuard<'a> {
    field: &'a mut u64,
    start: std::time::Instant,
}
impl<'a> Drop for StopwatchGuard<'a> {
    fn drop(&mut self) {
        *self.field += self.start.elapsed().as_millis() as u64;
    }
}

impl Timings {
    pub fn time<'a>(field: &'a mut u64) -> StopwatchGuard<'a> {
        StopwatchGuard { field, start: std::time::Instant::now() }
    }
}
