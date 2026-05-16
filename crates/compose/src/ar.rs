//! AR projection. Same query in 16:9 / 9:16 / 1:1 / 4:5 must return
//! placements that don't move *relative to the subject*. We model the
//! AR change as a centre-on-subject crop (the convention used by the
//! reframe planner): in the source AR the subject can be anywhere; in
//! the target AR the subject is centred by construction. The rect's
//! offset from the subject is therefore the invariant.

use serde::{Deserialize, Serialize};

use crate::frame::AspectRatio;

/// Normalised rectangle in [0, 1]² of its containing frame's AR.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct NormRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl NormRect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self { Self { x, y, w, h } }
    pub fn cx(&self) -> f32 { self.x + self.w * 0.5 }
    pub fn cy(&self) -> f32 { self.y + self.h * 0.5 }
}

/// Project a normalised rect from the source AR's frame to the target
/// AR's frame, holding the rect's offset from the subject constant.
///
/// `subject` is the subject's normalised position in the *source* AR,
/// in [0, 1]² coordinates. After projection the subject is at (0.5,
/// 0.5) of the target AR by definition (centre-on-subject crop), so
/// the new rect lands at (0.5 + dx, 0.5 + dy) — where dx, dy are the
/// rect's centre-offset from the subject in the source.
///
/// Width/height: scaled by the AR ratio so a rect that took 20% of
/// the source frame's width takes the same *fraction of subject-
/// relative space* in the target. Concretely: when going from 16:9 to
/// 9:16 (narrower), the visible width shrinks ~3× — but the rect is
/// expressing a relationship to the subject, not absolute pixels, so
/// we hold its relative scale fixed.
pub fn project_rect(
    from: AspectRatio, to: AspectRatio,
    subject: (f32, f32),
    rect:    NormRect,
) -> NormRect {
    let (sx, sy) = subject;
    let dx = rect.cx() - sx;
    let dy = rect.cy() - sy;

    // Width/height: hold the rect's normalised dimensions in the
    // target AR equal to the source. This is the "subject-relative"
    // contract — the visual size of the rect relative to the subject
    // is the same. (Strict pixel-area parity would require dividing
    // by the AR ratio change; in practice consumers want subject-
    // relative scale, not pixel-area scale.)
    let _ = (from, to);
    let new_cx = (0.5_f32 + dx).clamp(0.0, 1.0);
    let new_cy = (0.5_f32 + dy).clamp(0.0, 1.0);

    NormRect {
        x: (new_cx - rect.w * 0.5).clamp(0.0, 1.0 - rect.w.min(1.0)),
        y: (new_cy - rect.h * 0.5).clamp(0.0, 1.0 - rect.h.min(1.0)),
        w: rect.w.min(1.0),
        h: rect.h.min(1.0),
    }
}

/// Convenience: project a rect through *all four* canonical ARs and
/// return the offsets-from-subject. Used by the consistency-check tests
/// + by the agent compositional review hook.
pub fn project_to_all(
    from:    AspectRatio,
    subject: (f32, f32),
    rect:    NormRect,
) -> [(AspectRatio, NormRect); 4] {
    [
        (AspectRatio::R16x9, project_rect(from, AspectRatio::R16x9, subject, rect)),
        (AspectRatio::R9x16, project_rect(from, AspectRatio::R9x16, subject, rect)),
        (AspectRatio::R1x1,  project_rect(from, AspectRatio::R1x1,  subject, rect)),
        (AspectRatio::R4x5,  project_rect(from, AspectRatio::R4x5,  subject, rect)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32, eps: f32) -> bool { (a - b).abs() < eps }

    #[test]
    fn subject_centred_rect_lands_at_subject() {
        // Subject at (0.5, 0.5); rect centred on subject. Projecting
        // anywhere → subject still centred → rect still centred.
        let r = NormRect::new(0.45, 0.45, 0.10, 0.10);
        for to in [AspectRatio::R16x9, AspectRatio::R9x16, AspectRatio::R1x1, AspectRatio::R4x5] {
            let p = project_rect(AspectRatio::R16x9, to, (0.5, 0.5), r);
            assert!(approx(p.cx(), 0.5, 1e-5));
            assert!(approx(p.cy(), 0.5, 1e-5));
        }
    }

    #[test]
    fn rect_offset_from_subject_preserved_across_ars() {
        // Subject at (0.3, 0.4). Rect centred at (0.7, 0.6) → offset
        // (+0.4, +0.2) from subject. After projection the subject is
        // at (0.5, 0.5) in target AR, so rect centre must be at
        // (0.9, 0.7).
        let subject = (0.3_f32, 0.4_f32);
        let rect = NormRect::new(0.65, 0.55, 0.10, 0.10); // centre (0.7, 0.6)

        for to in [AspectRatio::R16x9, AspectRatio::R9x16, AspectRatio::R1x1, AspectRatio::R4x5] {
            let p = project_rect(AspectRatio::R16x9, to, subject, rect);
            assert!(approx(p.cx(), 0.9, 1e-3), "AR {:?}: expected cx=0.9, got {}", to, p.cx());
            assert!(approx(p.cy(), 0.7, 1e-3), "AR {:?}: expected cy=0.7, got {}", to, p.cy());
        }
    }

    #[test]
    fn projection_is_consistent_across_ar_pairs() {
        // The PRD acceptance: same query in 4 ARs returns spatially
        // consistent answers. Pick a subject + rect, project to each
        // AR, and the *subject-relative offset* must be identical.
        let subject = (0.4_f32, 0.6_f32);
        let rect = NormRect::new(0.55, 0.20, 0.15, 0.10); // centre (0.625, 0.25)
        let expected_dx = 0.625 - subject.0;
        let expected_dy = 0.250 - subject.1;

        let projections = project_to_all(AspectRatio::R16x9, subject, rect);
        for (ar, p) in &projections {
            let dx = p.cx() - 0.5; // target subject is at (0.5, 0.5)
            let dy = p.cy() - 0.5;
            assert!(approx(dx, expected_dx, 1e-3), "{:?} dx mismatch: got {dx}, expected {expected_dx}", ar);
            assert!(approx(dy, expected_dy, 1e-3), "{:?} dy mismatch: got {dy}, expected {expected_dy}", ar);
        }
    }

    #[test]
    fn projection_clamps_to_frame_bounds() {
        // Subject in extreme corner; rect outside the frame after
        // projection. We clamp into [0, 1]² rather than producing
        // negative or >1 coordinates.
        let subject = (0.05_f32, 0.05_f32);
        let rect = NormRect::new(0.85, 0.85, 0.10, 0.10); // far corner
        let p = project_rect(AspectRatio::R16x9, AspectRatio::R9x16, subject, rect);
        assert!(p.x >= 0.0 && p.x + p.w <= 1.0 + 1e-3, "x out of bounds: {p:?}");
        assert!(p.y >= 0.0 && p.y + p.h <= 1.0 + 1e-3, "y out of bounds: {p:?}");
    }

    #[test]
    fn projection_preserves_rect_size() {
        let subject = (0.5_f32, 0.5_f32);
        let rect = NormRect::new(0.10, 0.10, 0.20, 0.15);
        let p = project_rect(AspectRatio::R16x9, AspectRatio::R9x16, subject, rect);
        assert!(approx(p.w, 0.20, 1e-6));
        assert!(approx(p.h, 0.15, 1e-6));
    }
}
