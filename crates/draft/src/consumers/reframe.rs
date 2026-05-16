//! Reframe planner integration.
//!
//! The existing reframe planner (packages/gamut/crates/vsl) becomes one
//! consumer of stage-map regions. Instead of bespoke crop heuristics,
//! it asks the engine: "given this stage map and a target AR, what
//! crop window centres the subject?"
//!
//! This module ships the typed call. Wiring the existing planner to
//! call it (replacing its bespoke logic) is a follow-on within the
//! reframe worker — out of scope here; in scope is the API that
//! makes the migration mechanical.

use serde::{Deserialize, Serialize};

use colorwave_compose::frame::AspectRatio;
use colorwave_compose::stage::{Depth, StageMap};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReframeRequest {
    /// Source frame dimensions in pixels.
    pub source_w: u32,
    pub source_h: u32,
    pub source_ar: AspectRatio,
    pub target_ar: AspectRatio,
    /// Where to centre the crop. None = compute from the stage map's
    /// foreground centroid; explicit override wins for shots where the
    /// subject is outside any cell labelled Foreground (a recurring
    /// failure mode of pure stage-map heuristics on talking-head footage).
    pub subject_norm_override: Option<(f32, f32)>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VslReframeSubject {
    /// Candidate frame this subject came from. The crop planner is
    /// frame-agnostic, but keeping the index lets agent/eval artifacts
    /// explain which VSL observation drove the decision.
    pub frame_index: u32,
    /// Optional timestamp for clips where frame index is not stable
    /// across transcodes.
    #[serde(default)]
    pub timestamp_ms: Option<u64>,
    /// VSL-derived subject centre in normalised source-frame coords.
    pub subject_norm: (f32, f32),
    /// Confidence for the chosen object/person/face track.
    #[serde(default)]
    pub confidence: Option<f32>,
    /// Normalised bbox area. Tiny subjects should not dominate a crop
    /// when a stronger stage-map signal exists.
    #[serde(default)]
    pub bbox_area: Option<f32>,
    /// Optical-flow magnitude or track instability. Lower is better for
    /// stable social reframes.
    #[serde(default)]
    pub motion_magnitude: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CropPlan {
    /// The crop rectangle in source-frame pixel coordinates.
    pub rect: PixelRect,
    /// The subject's normalised position within the *target* AR after
    /// the crop is applied. Always (0.5, 0.5) by the centre-on-subject
    /// convention; carried explicitly so consumers can verify.
    pub subject_post_crop: (f32, f32),
    /// PLANNER_VERSION at the time the plan was computed.
    pub planner_version: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PixelRect { pub x: u32, pub y: u32, pub w: u32, pub h: u32 }

/// PRD: "PLANNER_VERSION bumps; stale-decision pip surfaces in the
/// library." Bump this when the *output shape* of the planner changes
/// — semantic refinements that don't change the shape don't bump.
pub const PLANNER_VERSION: u32 = 3;

pub fn choose_vsl_subject(subjects: &[VslReframeSubject]) -> Option<VslReframeSubject> {
    subjects.iter()
        .filter(|s| {
            let (x, y) = s.subject_norm;
            x.is_finite() && y.is_finite() && (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)
        })
        .max_by(|a, b| {
            score_vsl_subject(a)
                .partial_cmp(&score_vsl_subject(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .cloned()
}

pub fn plan_crop_with_vsl(
    req: &ReframeRequest,
    stage: &StageMap,
    subjects: &[VslReframeSubject],
) -> (CropPlan, Option<VslReframeSubject>) {
    let chosen = choose_vsl_subject(subjects);
    if req.subject_norm_override.is_some() || chosen.is_none() {
        return (plan_crop(req, stage), None);
    }

    let mut vsl_req = req.clone();
    vsl_req.subject_norm_override = chosen.as_ref().map(|s| s.subject_norm);
    (plan_crop(&vsl_req, stage), chosen)
}

fn score_vsl_subject(s: &VslReframeSubject) -> f32 {
    let confidence = s.confidence.unwrap_or(0.0).clamp(0.0, 1.0);
    let area = s.bbox_area.unwrap_or(0.0).clamp(0.0, 1.0);
    let motion_penalty = s.motion_magnitude
        .map(|m| (m / 32.0).clamp(0.0, 1.0))
        .unwrap_or(0.0);

    confidence * 2.0 + area - motion_penalty * 0.5
}

/// Compute a crop plan for the requested target AR.
///
/// 1. Subject location: explicit override > stage-map foreground centroid > frame centre.
/// 2. Crop dimensions: largest rectangle in the source frame that
///    matches the target AR ratio.
/// 3. Position: centre the crop on the subject, clamped to the source
///    frame bounds.
pub fn plan_crop(req: &ReframeRequest, stage: &StageMap) -> CropPlan {
    let subject_norm = req.subject_norm_override
        .or_else(|| stage_foreground_centroid(stage))
        .unwrap_or((0.5, 0.5));

    let (cw, ch) = target_crop_dims(req.source_w, req.source_h, req.target_ar);

    let cx_pix = (subject_norm.0 * req.source_w as f32) as i32;
    let cy_pix = (subject_norm.1 * req.source_h as f32) as i32;

    let half_w = (cw / 2) as i32;
    let half_h = (ch / 2) as i32;

    let raw_x = cx_pix - half_w;
    let raw_y = cy_pix - half_h;

    let x = raw_x.max(0).min((req.source_w as i32 - cw as i32).max(0)) as u32;
    let y = raw_y.max(0).min((req.source_h as i32 - ch as i32).max(0)) as u32;

    CropPlan {
        rect: PixelRect { x, y, w: cw, h: ch },
        subject_post_crop: (0.5, 0.5),
        planner_version: PLANNER_VERSION,
    }
}

/// Largest rectangle inside (source_w × source_h) matching the target
/// AR ratio.
fn target_crop_dims(source_w: u32, source_h: u32, target: AspectRatio) -> (u32, u32) {
    let r = target.ratio();
    let src_r = source_w as f32 / source_h as f32;
    if r >= src_r {
        // Target is wider than source: clamp width to source, derive height.
        let h = (source_w as f32 / r).floor() as u32;
        (source_w, h.max(1))
    } else {
        // Target is taller than source: clamp height, derive width.
        let w = (source_h as f32 * r).floor() as u32;
        (w.max(1), source_h)
    }
}

/// Centroid of the Foreground stage cells in normalised [0,1]² coords.
/// Returns None if there are no Foreground cells.
fn stage_foreground_centroid(stage: &StageMap) -> Option<(f32, f32)> {
    let cols = stage.cols as f32;
    let rows = stage.rows as f32;
    let mut sum_x = 0.0_f32;
    let mut sum_y = 0.0_f32;
    let mut n = 0_u32;
    for row in 0..stage.rows {
        for col in 0..stage.cols {
            if stage.cell(col, row).depth == Depth::Foreground {
                sum_x += (col as f32 + 0.5) / cols;
                sum_y += (row as f32 + 0.5) / rows;
                n += 1;
            }
        }
    }
    if n == 0 { None } else { Some((sum_x / n as f32, sum_y / n as f32)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use colorwave_compose::frame::DepthMap;

    fn stage_with_fg_cell(col: u32, row: u32) -> StageMap {
        // Build a depth map that produces Foreground only at (col, row)
        // when binned into a 3×3 stage map.
        let w = 9; let h = 9;
        let mut data = vec![0.0_f32; (w * h) as usize];
        let cx0 = (col       * w) / 3;
        let cx1 = ((col + 1) * w) / 3;
        let cy0 = (row       * h) / 3;
        let cy1 = ((row + 1) * h) / 3;
        for y in cy0..cy1 {
            for x in cx0..cx1 {
                data[(y * w + x) as usize] = 1.0;
            }
        }
        let depth = DepthMap { width: w, height: h, data };
        let edge = colorwave_compose::frame::EdgeMap { width: w, height: h, data: vec![0.0; (w*h) as usize] };
        let var  = colorwave_compose::frame::VarianceMap { width: w, height: h, data: vec![0.0; (w*h) as usize] };
        StageMap::from_maps(&edge, &var, Some(&depth), 3, 3)
    }

    #[test]
    fn crop_plan_centres_on_foreground_centroid() {
        // Foreground at top-right cell → centroid ~ (0.83, 0.17).
        let stage = stage_with_fg_cell(2, 0);
        let req = ReframeRequest {
            source_w: 192, source_h: 108, source_ar: AspectRatio::R16x9,
            target_ar: AspectRatio::R9x16, subject_norm_override: None,
        };
        let plan = plan_crop(&req, &stage);
        // Target is 9x16 → narrower than 16x9 source. Crop width
        // should be 108 * (9/16) ≈ 60. Crop should centre on the
        // top-right area of the source frame.
        assert!(plan.rect.x > 100, "expected crop in right half, got x={}", plan.rect.x);
        assert!(plan.rect.w < req.source_w, "expected narrower crop than source");
        assert_eq!(plan.subject_post_crop, (0.5, 0.5));
    }

    #[test]
    fn explicit_override_beats_stage_centroid() {
        let stage = stage_with_fg_cell(0, 0);  // would imply top-left
        let req = ReframeRequest {
            source_w: 192, source_h: 108, source_ar: AspectRatio::R16x9,
            target_ar: AspectRatio::R9x16,
            subject_norm_override: Some((0.9, 0.5)),  // override → right side
        };
        let plan = plan_crop(&req, &stage);
        // Crop should land on the right per the override.
        assert!(plan.rect.x > 100, "override should win over centroid: x={}", plan.rect.x);
    }

    #[test]
    fn vsl_subject_beats_ambiguous_centre_stage_map() {
        let stage = StageMap::empty(3, 3);
        let req = ReframeRequest {
            source_w: 192, source_h: 108, source_ar: AspectRatio::R16x9,
            target_ar: AspectRatio::R9x16, subject_norm_override: None,
        };
        let (baseline, _) = plan_crop_with_vsl(&req, &stage, &[]);
        let (with_vsl, chosen) = plan_crop_with_vsl(&req, &stage, &[
            VslReframeSubject {
                frame_index: 4,
                timestamp_ms: Some(133),
                subject_norm: (0.85, 0.5),
                confidence: Some(0.94),
                bbox_area: Some(0.22),
                motion_magnitude: Some(2.0),
            },
        ]);

        assert!(baseline.rect.x < 80, "baseline should stay near centre: {:?}", baseline.rect);
        assert!(with_vsl.rect.x > 120, "VSL subject should move crop right: {:?}", with_vsl.rect);
        assert_eq!(chosen.unwrap().frame_index, 4);
    }

    #[test]
    fn explicit_override_still_wins_over_vsl_subject() {
        let stage = StageMap::empty(3, 3);
        let req = ReframeRequest {
            source_w: 192, source_h: 108, source_ar: AspectRatio::R16x9,
            target_ar: AspectRatio::R9x16,
            subject_norm_override: Some((0.1, 0.5)),
        };
        let (plan, chosen) = plan_crop_with_vsl(&req, &stage, &[
            VslReframeSubject {
                frame_index: 8,
                timestamp_ms: None,
                subject_norm: (0.9, 0.5),
                confidence: Some(1.0),
                bbox_area: Some(0.3),
                motion_magnitude: Some(0.0),
            },
        ]);

        assert_eq!(chosen, None);
        assert_eq!(plan.rect.x, 0);
    }

    #[test]
    fn crop_plan_clamps_into_frame_bounds() {
        let stage = stage_with_fg_cell(0, 0);  // top-left
        let req = ReframeRequest {
            source_w: 192, source_h: 108, source_ar: AspectRatio::R16x9,
            target_ar: AspectRatio::R9x16, subject_norm_override: None,
        };
        let plan = plan_crop(&req, &stage);
        assert!(plan.rect.x + plan.rect.w <= req.source_w);
        assert!(plan.rect.y + plan.rect.h <= req.source_h);
    }

    #[test]
    fn no_foreground_falls_back_to_centre() {
        let edge = colorwave_compose::frame::EdgeMap { width: 9, height: 9, data: vec![0.0; 81] };
        let var  = colorwave_compose::frame::VarianceMap { width: 9, height: 9, data: vec![0.0; 81] };
        let stage = StageMap::from_maps(&edge, &var, None, 3, 3);
        let req = ReframeRequest {
            source_w: 192, source_h: 108, source_ar: AspectRatio::R16x9,
            target_ar: AspectRatio::R9x16, subject_norm_override: None,
        };
        let plan = plan_crop(&req, &stage);
        // Centred crop in a 16:9 → 9:16 case should land near x=66 (192-60)/2.
        let target_w = (108.0_f32 * 9.0 / 16.0).floor() as u32;
        let expected_x = (req.source_w - target_w) / 2;
        assert!((plan.rect.x as i32 - expected_x as i32).abs() <= 1);
    }

    #[test]
    fn target_crop_dims_for_canonical_ars() {
        // 192×108 (16:9 source).
        let (w, h) = target_crop_dims(192, 108, AspectRatio::R9x16);
        assert!(w < h);
        let (w, h) = target_crop_dims(192, 108, AspectRatio::R1x1);
        assert_eq!(w, h);
        let (w, h) = target_crop_dims(192, 108, AspectRatio::R16x9);
        // Same AR → returns full source dims (or full source width for
        // matching AR; here source IS 16:9 so we get the full frame).
        assert_eq!((w, h), (192, 108));
    }

    #[test]
    fn planner_version_constant_is_bumped_for_p3_13d() {
        // PRD: "PLANNER_VERSION bumps". Slice 2's planner was at 2;
        // P3.13d's structural rewrite is version 3.
        assert_eq!(PLANNER_VERSION, 3);
    }

    #[test]
    fn crop_plan_round_trips_through_json() {
        let plan = CropPlan {
            rect: PixelRect { x: 10, y: 20, w: 50, h: 80 },
            subject_post_crop: (0.5, 0.5),
            planner_version: PLANNER_VERSION,
        };
        let s = serde_json::to_string(&plan).unwrap();
        let back: CropPlan = serde_json::from_str(&s).unwrap();
        assert_eq!(back, plan);
    }
}
