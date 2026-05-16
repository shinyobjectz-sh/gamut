//! Product overlay consumer.
//!
//! Product cards / sponsorship chrome / lower-thirds placed as
//! `OverlaySpec`. The engine answers two questions per placement:
//!   1. Does this rect occlude a detected subject?
//!   2. Is the contrast strong enough that the panel reads, or do we
//!      need a translucent backing?
//!
//! Both fall out of primitives the engine already exposes
//! (`find_empty_rect` with stage-foreground penalty + WCAG contrast
//! at the chosen rect's interior). This consumer wires them together.

use serde::{Deserialize, Serialize};

use colorwave_compose::ar::{project_rect, NormRect};
use colorwave_compose::frame::{AspectRatio, EdgeMap, Frame, VarianceMap};
use colorwave_compose::halo::wcag_relative_luminance;
use colorwave_compose::query::{find_empty_rect, PlacementCtx, Rect};
use colorwave_compose::stage::{Depth, StageMap};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductOverlayRequest {
    pub min_w: u32,
    pub min_h: u32,
    pub ar:    AspectRatio,
    /// Foreground colour of the overlay's text/chrome. Drives
    /// contrast-gated panel decision.
    pub fg_color: [u8; 3],
    /// Whether to ALWAYS emit a translucent backing panel (some
    /// brands require it regardless of underlying contrast).
    #[serde(default)]
    pub force_panel: bool,
    /// Subject's normalised position in the source AR. Used by the
    /// multi-AR projection to keep the overlay subject-relative.
    pub subject_norm: Option<(f32, f32)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductOverlayPlacement {
    pub ar:           AspectRatio,
    pub rect:         Rect,
    /// `None` if no panel is needed; `Some(spec)` otherwise.
    pub panel:        Option<PanelSpec>,
    /// True if the chosen rect overlaps any Foreground stage cell.
    /// Drafting raises this to the agent so it can flag occlusion
    /// even when the rect is the best available.
    pub occludes_foreground: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PanelSpec {
    /// RGB fill of the panel.
    pub color:   [u8; 3],
    /// Opacity in [0, 0.85]. Hard-capped because fully opaque panels
    /// undermine the underlying frame's intent — the agent should
    /// either fully redact or stay translucent.
    pub opacity: f32,
    /// Padding inside the rect's edges, in pixels.
    pub padding_px: u32,
    /// Corner radius in pixels.
    pub corner_radius_px: u32,
}

impl PanelSpec {
    pub fn clamp(mut self) -> Self {
        self.opacity = self.opacity.clamp(0.0, 0.85);
        self
    }
}

#[derive(Debug, thiserror::Error)]
pub enum OverlayError {
    #[error("no valid placement at {min_w}×{min_h}")]
    NoPlacement { min_w: u32, min_h: u32 },
}

/// Place a product overlay against a single frame in the request's AR.
///
/// Pipeline:
///   1. `find_empty_rect` (with stage-foreground penalty so the result
///      already prefers non-occluding rects when one's available).
///   2. Compute occlusion flag explicitly so the consumer surfaces it
///      whether or not it could be avoided.
///   3. Decide panel: emit when force_panel or contrast at the rect
///      interior fails AA.
pub fn place_product_overlay(
    req:    &ProductOverlayRequest,
    frame:  &Frame,
    edge:   &EdgeMap,
    var:    &VarianceMap,
    stage:  &StageMap,
) -> Result<ProductOverlayPlacement, OverlayError> {
    let ctx = PlacementCtx { width: frame.width, height: frame.height, edge, var, stage };
    let rect = find_empty_rect(&ctx, req.min_w, req.min_h)
        .ok_or(OverlayError::NoPlacement { min_w: req.min_w, min_h: req.min_h })?;

    let occludes_foreground = rect_overlaps_foreground(stage, frame.width, frame.height, &rect);
    let need_panel = req.force_panel || !rect_passes_contrast(frame, &rect, req.fg_color);

    let panel = if need_panel {
        Some(default_panel(&rect_mean_rgb(frame, &rect), req.fg_color).clamp())
    } else { None };

    Ok(ProductOverlayPlacement { ar: req.ar, rect, panel, occludes_foreground })
}

/// Place a product overlay across all four canonical ARs.
pub fn place_product_overlay_multi_ar(
    req:    &ProductOverlayRequest,
    frame:  &Frame,
    edge:   &EdgeMap,
    var:    &VarianceMap,
    stage:  &StageMap,
) -> Result<[(AspectRatio, NormRect, Option<PanelSpec>, bool); 4], OverlayError> {
    let primary = place_product_overlay(req, frame, edge, var, stage)?;
    let nrect = NormRect::new(
        primary.rect.x as f32 / frame.width  as f32,
        primary.rect.y as f32 / frame.height as f32,
        primary.rect.w as f32 / frame.width  as f32,
        primary.rect.h as f32 / frame.height as f32,
    );
    let subject = req.subject_norm.unwrap_or((0.5, 0.5));
    let from_ar = req.ar;
    Ok([
        (AspectRatio::R16x9, project_rect(from_ar, AspectRatio::R16x9, subject, nrect), primary.panel.clone(), primary.occludes_foreground),
        (AspectRatio::R9x16, project_rect(from_ar, AspectRatio::R9x16, subject, nrect), primary.panel.clone(), primary.occludes_foreground),
        (AspectRatio::R1x1,  project_rect(from_ar, AspectRatio::R1x1,  subject, nrect), primary.panel.clone(), primary.occludes_foreground),
        (AspectRatio::R4x5,  project_rect(from_ar, AspectRatio::R4x5,  subject, nrect), primary.panel.clone(), primary.occludes_foreground),
    ])
}

fn rect_overlaps_foreground(stage: &StageMap, w: u32, h: u32, rect: &Rect) -> bool {
    if stage.cols == 0 || stage.rows == 0 { return false; }
    let (x0, y0, x1, y1) = (rect.x, rect.y, rect.x + rect.w, rect.y + rect.h);
    for row in 0..stage.rows {
        let cy0 = (row       * h) / stage.rows;
        let cy1 = ((row + 1) * h) / stage.rows;
        for col in 0..stage.cols {
            let cx0 = (col       * w) / stage.cols;
            let cx1 = ((col + 1) * w) / stage.cols;
            let ix0 = x0.max(cx0); let iy0 = y0.max(cy0);
            let ix1 = x1.min(cx1); let iy1 = y1.min(cy1);
            if ix1 <= ix0 || iy1 <= iy0 { continue; }
            if stage.cell(col, row).depth == Depth::Foreground { return true; }
        }
    }
    false
}

fn rect_mean_rgb(frame: &Frame, rect: &Rect) -> [u8; 3] {
    let (x1, y1) = (rect.x + rect.w, rect.y + rect.h);
    let mut sum = [0u64; 3];
    let mut n   = 0u64;
    for y in rect.y..y1.min(frame.height) {
        for x in rect.x..x1.min(frame.width) {
            let idx = (y * frame.width + x) as usize * 3;
            sum[0] += frame.rgb[idx]     as u64;
            sum[1] += frame.rgb[idx + 1] as u64;
            sum[2] += frame.rgb[idx + 2] as u64;
            n += 1;
        }
    }
    if n == 0 { return [128, 128, 128]; }
    [(sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8]
}

fn rect_passes_contrast(frame: &Frame, rect: &Rect, fg: [u8; 3]) -> bool {
    let bg = rect_mean_rgb(frame, rect);
    let l_fg = wcag_relative_luminance(fg);
    let l_bg = wcag_relative_luminance(bg);
    let ratio = (l_fg.max(l_bg) + 0.05) / (l_fg.min(l_bg) + 0.05);
    ratio >= 4.5
}

/// Default panel: the inverse of the underlying mean RGB at low
/// opacity. Pads modestly + small corner radius so the panel doesn't
/// look pasted on.
fn default_panel(_bg_rgb: &[u8; 3], fg: [u8; 3]) -> PanelSpec {
    // Panel colour: opposite tone of fg. Light fg → dark panel; dark
    // fg → light panel. Same logic as the halo solver (P3.3).
    let l_fg = wcag_relative_luminance(fg);
    let panel_color = if l_fg < 0.5 { [255, 255, 255] } else { [0, 0, 0] };
    PanelSpec {
        color: panel_color,
        opacity: 0.55,
        padding_px: 6,
        corner_radius_px: 6,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn req_at(ar: AspectRatio, fg: [u8; 3], force_panel: bool) -> ProductOverlayRequest {
        ProductOverlayRequest {
            min_w: 12, min_h: 6, ar, fg_color: fg, force_panel, subject_norm: Some((0.5, 0.5)),
        }
    }

    #[test]
    fn place_product_overlay_returns_rect_and_panel_on_marginal_contrast() {
        // Marginal contrast: light fg on light bg → panel needed.
        let f = solid_frame(48, 27, [200, 200, 200]);
        let e = flat_edge(48, 27, 0.0);
        let v = flat_var(48, 27, 0.0);
        let s = StageMap::from_maps(&e, &v, None, 3, 3);
        let p = place_product_overlay(&req_at(AspectRatio::R16x9, [220, 220, 220], false), &f, &e, &v, &s).unwrap();
        assert!(p.panel.is_some(), "expected panel on marginal contrast");
    }

    #[test]
    fn no_panel_when_contrast_passes_and_not_forced() {
        let f = solid_frame(48, 27, [10, 10, 10]);
        let e = flat_edge(48, 27, 0.0);
        let v = flat_var(48, 27, 0.0);
        let s = StageMap::from_maps(&e, &v, None, 3, 3);
        let p = place_product_overlay(&req_at(AspectRatio::R16x9, [255, 255, 255], false), &f, &e, &v, &s).unwrap();
        assert!(p.panel.is_none(), "expected no panel on AA-passing contrast");
    }

    #[test]
    fn force_panel_emits_panel_even_when_contrast_passes() {
        let f = solid_frame(48, 27, [10, 10, 10]);
        let e = flat_edge(48, 27, 0.0);
        let v = flat_var(48, 27, 0.0);
        let s = StageMap::from_maps(&e, &v, None, 3, 3);
        let p = place_product_overlay(&req_at(AspectRatio::R16x9, [255, 255, 255], true), &f, &e, &v, &s).unwrap();
        assert!(p.panel.is_some());
        // Opacity capped at 0.85 by clamp().
        assert!(p.panel.as_ref().unwrap().opacity <= 0.85);
    }

    #[test]
    fn occlusion_flag_set_when_rect_overlaps_foreground() {
        // Build a depth map with the entire frame as foreground →
        // any rect will overlap.
        let f = solid_frame(48, 27, [128, 128, 128]);
        let e = flat_edge(48, 27, 0.0);
        let v = flat_var(48, 27, 0.0);
        let depth = colorwave_compose::frame::DepthMap {
            width: 48, height: 27,
            data: vec![1.0_f32; 48 * 27],
        };
        let s = StageMap::from_maps(&e, &v, Some(&depth), 3, 3);
        let p = place_product_overlay(&req_at(AspectRatio::R16x9, [255, 255, 255], false), &f, &e, &v, &s).unwrap();
        assert!(p.occludes_foreground);
    }

    #[test]
    fn occlusion_flag_clear_when_no_foreground_cells() {
        let f = solid_frame(48, 27, [128, 128, 128]);
        let e = flat_edge(48, 27, 0.0);
        let v = flat_var(48, 27, 0.0);
        let s = StageMap::from_maps(&e, &v, None, 3, 3);
        let p = place_product_overlay(&req_at(AspectRatio::R16x9, [255, 255, 255], false), &f, &e, &v, &s).unwrap();
        assert!(!p.occludes_foreground);
    }

    #[test]
    fn multi_ar_returns_one_per_canonical_ar() {
        let f = solid_frame(48, 27, [128, 128, 128]);
        let e = flat_edge(48, 27, 0.0);
        let v = flat_var(48, 27, 0.0);
        let s = StageMap::from_maps(&e, &v, None, 3, 3);
        let placements = place_product_overlay_multi_ar(&req_at(AspectRatio::R16x9, [0, 0, 0], false), &f, &e, &v, &s).unwrap();
        let ars: Vec<AspectRatio> = placements.iter().map(|(ar, _, _, _)| *ar).collect();
        assert!(ars.contains(&AspectRatio::R16x9));
        assert!(ars.contains(&AspectRatio::R9x16));
        assert!(ars.contains(&AspectRatio::R1x1));
        assert!(ars.contains(&AspectRatio::R4x5));
    }

    #[test]
    fn no_placement_on_oversized_request() {
        let f = solid_frame(16, 9, [128, 128, 128]);
        let e = flat_edge(16, 9, 0.0);
        let v = flat_var(16, 9, 0.0);
        let s = StageMap::from_maps(&e, &v, None, 3, 3);
        let r = place_product_overlay(&ProductOverlayRequest {
            min_w: 100, min_h: 100, ar: AspectRatio::R16x9,
            fg_color: [255, 255, 255], force_panel: false, subject_norm: None,
        }, &f, &e, &v, &s);
        assert!(matches!(r, Err(OverlayError::NoPlacement { .. })));
    }

    #[test]
    fn panel_clamps_opacity_at_0_85() {
        let p = PanelSpec { color: [0, 0, 0], opacity: 1.5, padding_px: 4, corner_radius_px: 4 }.clamp();
        assert!((p.opacity - 0.85).abs() < 1e-6);
    }

    #[test]
    fn panel_color_is_opposite_tone_of_fg() {
        // White fg (light) → dark panel.
        let dark = default_panel(&[128, 128, 128], [255, 255, 255]);
        assert_eq!(dark.color, [0, 0, 0]);
        // Black fg (dark) → light panel.
        let light = default_panel(&[128, 128, 128], [0, 0, 0]);
        assert_eq!(light.color, [255, 255, 255]);
    }
}
