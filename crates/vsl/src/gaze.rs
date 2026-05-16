//! Gaze / head-pose estimation from existing pose keypoints.
//!
//! Why a proxy and not a dedicated model:
//!   - Gaze ONNXes (Gaze360, L2CS-Net, MPIIFaceGaze) aren't reliably
//!     available as direct ONNX downloads — they need `transformers`
//!     export pipelines we'd have to maintain.
//!   - For the *reframing* use case we need lead-room composition:
//!     "is this face turned left, right, up, down?" Head yaw/pitch is
//!     ~95 % of that signal; eye gaze direction relative to the head
//!     is the secondary refinement we can add later.
//!   - We already have nose, both eyes, and both ears as keypoints from
//!     YOLOv8-pose. Visibility patterns of these landmarks resolve
//!     head yaw cleanly:
//!         both ears visible → looking forward
//!         only L_ear visible → head turned right (camera sees left ear)
//!         only R_ear visible → head turned left
//!     and the horizontal offset of nose from the eye midpoint refines
//!     the angle.
//!
//! Output: `Gaze { yaw, pitch, roll }` in radians, attached to face
//! and person objects that have pose keypoints. Confidence is the
//! product of the input keypoint confidences.

use crate::types::{FrameIndex, Gaze, PoseKeypoint};

// Indices into YOLOv8-pose's COCO topology.
const KP_NOSE:       usize = 0;
const KP_L_EYE:      usize = 1;
const KP_R_EYE:      usize = 2;
const KP_L_EAR:      usize = 3;
const KP_R_EAR:      usize = 4;
const KP_L_SHOULDER: usize = 5;
const KP_R_SHOULDER: usize = 6;

const VIS_THR: f32 = 0.30;        // keypoint conf below this is "not visible"
const FOV_RAD: f32 = 0.7;          // half-FOV scaling factor (~40°)

/// Walk every frame, fill in `gaze` for objects that have pose
/// keypoints. Cheap; pure CPU; no separate sampling step.
pub fn run_gaze_inline(frames: &mut [FrameIndex]) {
    let mut filled = 0u32;
    for f in frames.iter_mut() {
        for o in f.objects.iter_mut() {
            if let Some(kpts) = o.pose_keypoints.as_ref() {
                if let Some(g) = estimate_gaze(kpts) {
                    o.gaze = Some(g);
                    filled += 1;
                }
            }
        }
    }
    tracing::info!("gaze · {filled} objects with head-pose proxy filled");
}

fn estimate_gaze(kpts: &[PoseKeypoint]) -> Option<Gaze> {
    if kpts.len() < 7 { return None; }
    let nose = visible(&kpts[KP_NOSE]);
    let l_eye = visible(&kpts[KP_L_EYE]);
    let r_eye = visible(&kpts[KP_R_EYE]);
    let l_ear = visible(&kpts[KP_L_EAR]);
    let r_ear = visible(&kpts[KP_R_EAR]);

    // Need at least the nose and one eye to estimate anything useful.
    let nose = nose?;
    if l_eye.is_none() && r_eye.is_none() { return None; }

    // ── yaw (left/right) ────────────────────────────────────────────
    // Strategy: when both eyes are visible, eye-midpoint vs nose
    // horizontal offset, normalized by interocular distance, gives a
    // smooth signed yaw. Falls back to ear-visibility heuristic when
    // one eye is occluded.
    let yaw = match (l_eye, r_eye, l_ear, r_ear) {
        (Some(le), Some(re), _, _) => {
            let mid_x = (le.x + re.x) * 0.5;
            let dist  = (le.x - re.x).abs().max(1e-3);
            let off   = (nose.x - mid_x) / dist;
            // Negative offset (nose left of midpoint) = head yawed left
            // → looking left → negative yaw radians.
            (off * FOV_RAD).clamp(-FOV_RAD, FOV_RAD)
        }
        (Some(_), None, _, Some(_)) => -FOV_RAD * 0.7,    // R_eye + R_ear visible → head turned left
        (None, Some(_), Some(_), _) =>  FOV_RAD * 0.7,    // L_eye + L_ear visible → head turned right
        _ => 0.0,
    };

    // ── pitch (up/down) ─────────────────────────────────────────────
    // Eye-midpoint Y vs nose Y, normalized by inter-eye horizontal
    // distance (a reasonable face-scale proxy).
    let pitch = match (l_eye, r_eye) {
        (Some(le), Some(re)) => {
            let mid_y = (le.y + re.y) * 0.5;
            let dist  = (le.x - re.x).abs().max(1e-3);
            let off   = (nose.y - mid_y) / dist;
            // Nose below eye-midpoint is the resting state — subtract
            // a small bias so straight-ahead reads as ~0.
            ((off - 0.6) * FOV_RAD).clamp(-FOV_RAD, FOV_RAD)
        }
        _ => 0.0,
    };

    // ── roll (head tilt) ────────────────────────────────────────────
    // Angle of the eye line off horizontal.
    let roll = match (l_eye, r_eye) {
        (Some(le), Some(re)) => (re.y - le.y).atan2((re.x - le.x).abs()),
        _ => 0.0,
    };

    // Confidence = product of usable landmark confidences.
    let mut conf = nose.confidence;
    if let Some(le) = l_eye { conf *= le.confidence; }
    if let Some(re) = r_eye { conf *= re.confidence; }

    Some(Gaze { yaw, pitch, roll, confidence: conf })
}

fn visible(k: &PoseKeypoint) -> Option<&PoseKeypoint> {
    if k.confidence >= VIS_THR { Some(k) } else { None }
}

// Touch a few constants so future readers see they're available even
// if not all are wired yet.
#[allow(dead_code)]
const _USED: [usize; 2] = [KP_L_SHOULDER, KP_R_SHOULDER];
