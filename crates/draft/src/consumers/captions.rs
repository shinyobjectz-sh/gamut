//! Caption placement consumer.
//!
//! Replaces the Slice 2 caption-reflow plan with the more general path:
//! captions become first-class `OverlaySpec` consumers of the engine.
//! `find_empty_rect` finds the empty rect; `suggest_halo` gates
//! contrast; `project_rect` keeps the caption stable across the four
//! canonical aspect ratios.
//!
//! The consumer is a thin facade — every primitive lives in
//! `colorwave_compose`; this module just orchestrates them in the
//! conventional order so existing apps (colorwave-app, the reframe
//! worker) call one function.

use serde::{Deserialize, Serialize};

use colorwave_compose::ar::{project_rect, NormRect};
use colorwave_compose::frame::{AspectRatio, EdgeMap, Frame, VarianceMap};
use colorwave_compose::halo::{suggest_halo, HaloSpec};
use colorwave_compose::query::{find_empty_rect, PlacementCtx, Rect};
use colorwave_compose::stage::StageMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptionRequest {
    /// The caption text. Used for sizing + halo evaluation; the
    /// renderer is the consumer's responsibility.
    pub text:        String,
    /// Caption foreground colour. The halo solver picks the
    /// opposite tone if a halo is needed.
    pub fg_color:    [u8; 3],
    /// Minimum width / height of the caption box in pixels at the
    /// engine's analysis cap. Real renderers scale up.
    pub min_w:       u32,
    pub min_h:       u32,
    /// Desired aspect ratio. The placement is computed in this AR;
    /// the multi-AR variant projects through `project_rect`.
    pub ar:          AspectRatio,
    /// Subject's normalised position in the source AR (when known).
    /// Lets the multi-AR projection track the subject across crops.
    /// None → assume centre.
    pub subject_norm: Option<(f32, f32)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptionPlacement {
    pub ar:    AspectRatio,
    pub rect:  Rect,
    /// `None` if the underlying contrast already passes WCAG AA;
    /// `Some(spec)` if a halo is needed.
    pub halo:  Option<HaloSpec>,
}

#[derive(Debug, thiserror::Error)]
pub enum CaptionError {
    #[error("no valid placement found at the requested size {min_w}×{min_h}")]
    NoPlacement { min_w: u32, min_h: u32 },
}

/// Place a caption against a single frame in the request's AR.
///
/// Pipeline:
///   1. `find_empty_rect` over the engine's edge + variance maps
///      (with the stage-map's foreground-cell penalty for occlusion).
///   2. `suggest_halo` against the frame at the chosen rect.
///   3. Return both, or NoPlacement if the rect couldn't be found.
pub fn place_caption(
    req:    &CaptionRequest,
    frame:  &Frame,
    edge:   &EdgeMap,
    var:    &VarianceMap,
    stage:  &StageMap,
) -> Result<CaptionPlacement, CaptionError> {
    let ctx = PlacementCtx { width: frame.width, height: frame.height, edge, var, stage };
    let rect = find_empty_rect(&ctx, req.min_w, req.min_h)
        .ok_or(CaptionError::NoPlacement { min_w: req.min_w, min_h: req.min_h })?;

    // For halo evaluation we need the GlyphMask of the caption's
    // glyph boundary. Without ab_glyph rasterisation here (the caller
    // hands in the font; this module stays free of font deps), we
    // approximate: a synthetic rectangular mask the size of the
    // chosen rect. That over-estimates the halo (rect perimeter has
    // more "edge" than text glyphs do), which biases toward emitting
    // a halo when contrast is marginal — the safer side of the
    // tradeoff.
    let mask = rect_mask(&rect);
    let halo = suggest_halo(&mask, frame, req.fg_color, /*target=*/ 4.5);

    Ok(CaptionPlacement { ar: req.ar, rect, halo })
}

/// Place a caption across all four canonical aspect ratios. Returns
/// one `CaptionPlacement` per AR; the rects are subject-relative
/// stable (P3.4 invariant).
///
/// The caller supplies the engine maps for the *source* AR. The
/// projected rects are normalised against the source-AR frame; the
/// caller resolves them to physical pixels in the target AR's frame.
pub fn place_caption_multi_ar(
    req:    &CaptionRequest,
    frame:  &Frame,
    edge:   &EdgeMap,
    var:    &VarianceMap,
    stage:  &StageMap,
) -> Result<[(AspectRatio, NormRect, Option<HaloSpec>); 4], CaptionError> {
    // Find the placement in the source AR first.
    let primary = place_caption(req, frame, edge, var, stage)?;

    // Convert the source-AR rect to a normalised NormRect.
    let nrect = NormRect::new(
        primary.rect.x as f32 / frame.width  as f32,
        primary.rect.y as f32 / frame.height as f32,
        primary.rect.w as f32 / frame.width  as f32,
        primary.rect.h as f32 / frame.height as f32,
    );

    // Subject position: caller-supplied or assume centre.
    let subject = req.subject_norm.unwrap_or((0.5, 0.5));

    let from_ar = req.ar;
    Ok([
        (AspectRatio::R16x9, project_rect(from_ar, AspectRatio::R16x9, subject, nrect), primary.halo.clone()),
        (AspectRatio::R9x16, project_rect(from_ar, AspectRatio::R9x16, subject, nrect), primary.halo.clone()),
        (AspectRatio::R1x1,  project_rect(from_ar, AspectRatio::R1x1,  subject, nrect), primary.halo.clone()),
        (AspectRatio::R4x5,  project_rect(from_ar, AspectRatio::R4x5,  subject, nrect), primary.halo.clone()),
    ])
}

fn rect_mask(rect: &Rect) -> colorwave_compose::glyph::GlyphMask {
    use colorwave_compose::glyph::GlyphMask;
    GlyphMask::from_predicate(
        rect.x as i32, rect.y as i32, rect.w, rect.h,
        |_, _| true,  // every pixel of the rect is "inked" → its outer ring is the perimeter sample set
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use colorwave_compose::frame::{EdgeMap, Frame, VarianceMap};
    use colorwave_compose::stage::StageMap;

    fn solid_frame(width: u32, height: u32, rgb: [u8; 3]) -> Frame {
        let mut data = Vec::with_capacity((width * height * 3) as usize);
        for _ in 0..(width * height) { data.extend_from_slice(&rgb); }
        Frame::new(width, height, data)
    }

    fn flat_edge(w: u32, h: u32, v: f32) -> EdgeMap {
        EdgeMap { width: w, height: h, data: vec![v; (w * h) as usize] }
    }
    fn flat_var(w: u32, h: u32, v: f32) -> VarianceMap {
        VarianceMap { width: w, height: h, data: vec![v; (w * h) as usize] }
    }

    fn sample_request(ar: AspectRatio) -> CaptionRequest {
        CaptionRequest {
            text: "Hello World".into(),
            fg_color: [255, 255, 255],
            min_w: 10, min_h: 6,
            ar,
            subject_norm: Some((0.5, 0.5)),
        }
    }

    #[test]
    fn place_caption_returns_rect_on_uniform_frame() {
        let f = solid_frame(32, 18, [128, 128, 128]);
        let e = flat_edge(32, 18, 0.0);
        let v = flat_var(32, 18, 0.0);
        let s = StageMap::from_maps(&e, &v, None, 3, 3);
        let p = place_caption(&sample_request(AspectRatio::R16x9), &f, &e, &v, &s).unwrap();
        assert_eq!(p.ar, AspectRatio::R16x9);
        assert!(p.rect.w >= 10);
        assert!(p.rect.h >= 6);
    }

    #[test]
    fn place_caption_finds_low_edge_region() {
        // Edge mass concentrated in the right half → caption should
        // land in the left half.
        let f = solid_frame(32, 18, [200, 200, 200]);
        let mut edge_data = vec![0.0_f32; 32 * 18];
        for y in 0..18 {
            for x in 16..32 {
                edge_data[y * 32 + x] = 0.9;
            }
        }
        let e = EdgeMap { width: 32, height: 18, data: edge_data };
        let v = flat_var(32, 18, 0.0);
        let s = StageMap::from_maps(&e, &v, None, 3, 3);
        let p = place_caption(&sample_request(AspectRatio::R16x9), &f, &e, &v, &s).unwrap();
        assert!(p.rect.x + p.rect.w <= 16,
                "caption should land in low-edge left half: got {:?}", p.rect);
    }

    #[test]
    fn place_caption_emits_halo_when_contrast_marginal() {
        // Light grey bg + light grey fg → contrast fails AA → halo expected.
        let f = solid_frame(32, 18, [200, 200, 200]);
        let e = flat_edge(32, 18, 0.0);
        let v = flat_var(32, 18, 0.0);
        let s = StageMap::from_maps(&e, &v, None, 3, 3);
        let req = CaptionRequest {
            text: "marginal".into(),
            fg_color: [220, 220, 220], // marginally lighter than bg
            min_w: 10, min_h: 6,
            ar: AspectRatio::R16x9,
            subject_norm: None,
        };
        let p = place_caption(&req, &f, &e, &v, &s).unwrap();
        assert!(p.halo.is_some(), "expected halo on marginal contrast");
    }

    #[test]
    fn place_caption_skips_halo_when_contrast_passes() {
        // White-on-black: 21:1 contrast, no halo needed.
        let f = solid_frame(32, 18, [0, 0, 0]);
        let e = flat_edge(32, 18, 0.0);
        let v = flat_var(32, 18, 0.0);
        let s = StageMap::from_maps(&e, &v, None, 3, 3);
        let req = CaptionRequest {
            text: "high contrast".into(),
            fg_color: [255, 255, 255],
            min_w: 10, min_h: 6,
            ar: AspectRatio::R16x9,
            subject_norm: None,
        };
        let p = place_caption(&req, &f, &e, &v, &s).unwrap();
        assert!(p.halo.is_none(), "expected no halo on AA-passing contrast");
    }

    #[test]
    fn place_caption_returns_no_placement_on_oversized_request() {
        let f = solid_frame(32, 18, [128, 128, 128]);
        let e = flat_edge(32, 18, 0.0);
        let v = flat_var(32, 18, 0.0);
        let s = StageMap::from_maps(&e, &v, None, 3, 3);
        let req = CaptionRequest {
            text: "too big".into(),
            fg_color: [255, 255, 255],
            min_w: 1000, min_h: 1000,
            ar: AspectRatio::R16x9,
            subject_norm: None,
        };
        let r = place_caption(&req, &f, &e, &v, &s);
        assert!(matches!(r, Err(CaptionError::NoPlacement { .. })));
    }

    #[test]
    fn multi_ar_caption_returns_one_rect_per_canonical_ar() {
        let f = solid_frame(32, 18, [128, 128, 128]);
        let e = flat_edge(32, 18, 0.0);
        let v = flat_var(32, 18, 0.0);
        let s = StageMap::from_maps(&e, &v, None, 3, 3);
        let placements = place_caption_multi_ar(&sample_request(AspectRatio::R16x9), &f, &e, &v, &s).unwrap();
        let ars: Vec<AspectRatio> = placements.iter().map(|(ar, _, _)| *ar).collect();
        assert!(ars.contains(&AspectRatio::R16x9));
        assert!(ars.contains(&AspectRatio::R9x16));
        assert!(ars.contains(&AspectRatio::R1x1));
        assert!(ars.contains(&AspectRatio::R4x5));
    }

    #[test]
    fn multi_ar_caption_preserves_subject_relative_offset() {
        // Same content, different ARs: the rect's offset from the
        // subject should be invariant. We place a caption in 16:9 with
        // a non-centre subject, then check every projected rect's
        // centre is offset from (0.5, 0.5) by the same dx, dy.
        let f = solid_frame(32, 18, [180, 180, 180]);
        let e = flat_edge(32, 18, 0.0);
        let v = flat_var(32, 18, 0.0);
        let s = StageMap::from_maps(&e, &v, None, 3, 3);
        let req = CaptionRequest {
            text: "offset".into(),
            fg_color: [0, 0, 0],
            min_w: 6, min_h: 4,
            ar: AspectRatio::R16x9,
            subject_norm: Some((0.3, 0.4)),
        };
        let placements = place_caption_multi_ar(&req, &f, &e, &v, &s).unwrap();

        // Compute the source-AR rect's centre in normalised coords.
        let primary_rect = place_caption(&req, &f, &e, &v, &s).unwrap().rect;
        let src_cx = (primary_rect.x as f32 + primary_rect.w as f32 / 2.0) / f.width  as f32;
        let src_cy = (primary_rect.y as f32 + primary_rect.h as f32 / 2.0) / f.height as f32;
        let dx = src_cx - 0.3;
        let dy = src_cy - 0.4;

        for (ar, projected, _halo) in &placements {
            let proj_cx = projected.x + projected.w * 0.5;
            let proj_cy = projected.y + projected.h * 0.5;
            // Subject in the target AR is at (0.5, 0.5) by the
            // centre-on-subject crop convention.
            let proj_dx = proj_cx - 0.5;
            let proj_dy = proj_cy - 0.5;
            assert!((proj_dx - dx).abs() < 1e-3,
                    "{:?}: dx mismatch (expected {}, got {})", ar, dx, proj_dx);
            assert!((proj_dy - dy).abs() < 1e-3,
                    "{:?}: dy mismatch (expected {}, got {})", ar, dy, proj_dy);
        }
    }

    #[test]
    fn caption_request_round_trips_through_json() {
        let r = sample_request(AspectRatio::R16x9);
        let s = serde_json::to_string(&r).unwrap();
        let back: CaptionRequest = serde_json::from_str(&s).unwrap();
        assert_eq!(back.min_w, r.min_w);
        assert_eq!(back.fg_color, r.fg_color);
        assert_eq!(back.subject_norm, r.subject_norm);
    }
}
