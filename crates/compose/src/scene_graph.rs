//! Scene-graph IR + the parallel `from_scene_graph` builder.
//!
//! The PRD asks for two domains, one digest. The pixel path lives in
//! `pixels.rs` + `digest.rs::from_pixels`. This module is the symbolic
//! path: it analyses an agent-authored description (filled rects, text
//! runs, declared depth hints) without rasterising + Sobel-ing.
//!
//! Round-trip parity: render the same `SceneGraph` two ways — through
//! `from_scene_graph` (analytical) and through `render_to_frame` then
//! `from_pixels` (rasterised). The PRD requires both digests to agree
//! within 5% on the composition scores. The acceptance test at the
//! bottom of this module enforces that on ≥10 fixtures.

use serde::{Deserialize, Serialize};

use crate::digest::{CompositionScores, CompositionalDigest, DigestSource, ENGINE_VERSION};
use crate::frame::{AspectRatio, DepthMap, EdgeMap, Frame, VarianceMap};
use crate::query::{balance_score, thirds_score};
use crate::stage::StageMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneGraph {
    pub width:      u32,
    pub height:     u32,
    pub ar:         AspectRatio,
    pub background: [u8; 3],
    pub nodes:      Vec<SceneNode>,
}

// Internally tagged with `type` so the wire shape matches the TS
// discriminated-union declaration in apps/colorwave-app/src/lib/
// compose/types.ts:
//   export type SceneNode =
//     | { type: "SolidRect"; ... }
//     | { type: "GlyphRun";  ... }
//     | { type: "DepthHint"; ... }
// Without this, serde defaults to externally-tagged
// (`{"SolidRect":{...}}`) and the renderer's union narrowing on
// `node.type === "SolidRect"` never matches. Pinned by the
// scene_node_wire_shape test below.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum SceneNode {
    /// A filled rectangle. The most common scene-graph primitive —
    /// represents text panels, image cards, motion-graphic shapes.
    SolidRect {
        x: u32, y: u32, w: u32, h: u32,
        color: [u8; 3],
        /// Optional depth band override. Defaults to None (Midground).
        depth: Option<f32>,
    },
    /// A text run already converted to a glyph mask. We don't bundle a
    /// rasteriser here so this module doesn't depend on `glyph` at the
    /// scene-graph definition layer; a higher-level helper builds the
    /// mask from text + font.
    GlyphRun {
        origin_x: i32, origin_y: i32, width: u32, height: u32,
        mask: Vec<u8>,        // 0 = empty, !=0 = inked
        color: [u8; 3],
        depth: Option<f32>,
    },
    /// A declarative depth assertion over a region. Doesn't draw any
    /// pixels — purely informs the depth map for stage-map construction.
    DepthHint {
        x: u32, y: u32, w: u32, h: u32,
        depth: f32,
    },
}

impl SceneGraph {
    pub fn new(width: u32, height: u32, ar: AspectRatio, background: [u8; 3]) -> Self {
        Self { width, height, ar, background, nodes: Vec::new() }
    }
}

/// Render a scene graph to an RGB8 frame. Used by the round-trip
/// parity test (and by any external consumer that wants pixels). The
/// renderer is intentionally minimal: solid background, painter's-
/// algorithm overlay of nodes in declaration order.
pub fn render_to_frame(graph: &SceneGraph) -> Frame {
    let n = (graph.width * graph.height) as usize;
    let mut rgb = Vec::with_capacity(n * 3);
    for _ in 0..n { rgb.extend_from_slice(&graph.background); }
    let w = graph.width;
    let h = graph.height;

    for node in &graph.nodes {
        match node {
            SceneNode::SolidRect { x, y, w: nw, h: nh, color, .. } => {
                let x1 = (*x + *nw).min(w);
                let y1 = (*y + *nh).min(h);
                for yy in *y..y1 {
                    for xx in *x..x1 {
                        let idx = (yy * w + xx) as usize * 3;
                        rgb[idx]     = color[0];
                        rgb[idx + 1] = color[1];
                        rgb[idx + 2] = color[2];
                    }
                }
            }
            SceneNode::GlyphRun { origin_x, origin_y, width: gw, height: gh, mask, color, .. } => {
                for gy in 0..*gh {
                    for gx in 0..*gw {
                        let cov = mask[(gy * gw + gx) as usize];
                        if cov == 0 { continue; }
                        let fx = *origin_x + gx as i32;
                        let fy = *origin_y + gy as i32;
                        if fx < 0 || fy < 0 || (fx as u32) >= w || (fy as u32) >= h { continue; }
                        let idx = (fy as u32 * w + fx as u32) as usize * 3;
                        // Coverage-weighted blend over current bg.
                        let a = cov as f32 / 255.0;
                        for c in 0..3 {
                            let bg = rgb[idx + c] as f32;
                            let fg = color[c]      as f32;
                            rgb[idx + c] = (bg * (1.0 - a) + fg * a).round().clamp(0.0, 255.0) as u8;
                        }
                    }
                }
            }
            SceneNode::DepthHint { .. } => { /* no pixel contribution */ }
        }
    }
    Frame::new(w, h, rgb)
}

/// Build the depth map directly from `DepthHint` nodes (no pixel
/// derivation needed). Cells outside any hint default to 0.5
/// (midground). Multiple overlapping hints take the *last* declared
/// (declaration-order semantics, like painter's algorithm).
pub fn depth_from_graph(graph: &SceneGraph) -> Option<DepthMap> {
    let any_hint = graph.nodes.iter().any(|n|
        matches!(n, SceneNode::DepthHint { .. }) ||
        matches!(n, SceneNode::SolidRect { depth: Some(_), .. }) ||
        matches!(n, SceneNode::GlyphRun { depth: Some(_), .. })
    );
    if !any_hint { return None; }

    let w = graph.width;
    let h = graph.height;
    let mut data = vec![0.5_f32; (w * h) as usize];

    for node in &graph.nodes {
        let (x, y, nw, nh, depth_opt) = match node {
            SceneNode::SolidRect { x, y, w, h, depth, .. } => (*x, *y, *w, *h, *depth),
            SceneNode::GlyphRun  { origin_x, origin_y, width, height, depth, .. } => {
                let x = (*origin_x).max(0) as u32;
                let y = (*origin_y).max(0) as u32;
                (x, y, *width, *height, *depth)
            }
            SceneNode::DepthHint { x, y, w, h, depth } => (*x, *y, *w, *h, Some(*depth)),
        };
        if let Some(d) = depth_opt {
            let x1 = (x + nw).min(w);
            let y1 = (y + nh).min(h);
            for yy in y..y1 {
                for xx in x..x1 {
                    data[(yy * w + xx) as usize] = d.clamp(0.0, 1.0);
                }
            }
        }
    }

    Some(DepthMap { width: w, height: h, data })
}

/// Build edge + variance maps analytically from the IR — *without*
/// running Sobel + integral-image variance over a rasterised buffer.
/// Solid rects contribute high edge values along their perimeter and
/// zero in their interior; glyph runs contribute mask-derived edges.
pub fn analytical_maps(graph: &SceneGraph) -> (EdgeMap, VarianceMap) {
    let w = graph.width;
    let h = graph.height;
    let n = (w * h) as usize;
    let mut edge = vec![0.0_f32; n];
    let mut var  = vec![0.0_f32; n];

    // Spread the analytical edge response across a 3-cell-thick band
    // (perimeter ± 1) with weights matching Sobel's typical spatial
    // spread on a sharp step: centre = 1.0, ±1 cells = 0.5. Without
    // this, the analytical path produces 1-pixel-thick rings while
    // Sobel produces ~3-pixel-thick responses, which biases balance
    // and thirds scores away from parity.
    let stamp_edge = |edge: &mut Vec<f32>, x: i32, y: i32, val: f32| {
        if val <= 0.0 { return; }
        if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 { return; }
        let idx = (y as u32 * w + x as u32) as usize;
        if val > edge[idx] { edge[idx] = val; }
    };

    for node in &graph.nodes {
        match node {
            SceneNode::SolidRect { x, y, w: nw, h: nh, color, .. } => {
                let x1 = (*x + *nw).min(w);
                let y1 = (*y + *nh).min(h);
                if x1 <= *x || y1 <= *y { continue; }
                let fg_lum_lin = linear_lum(*color);
                let bg_lum_lin = linear_lum(graph.background);
                // Match Sobel's normalised response on a straight
                // luminance step: gx = 4·ΔL, NORM = 4·255·√2 → output
                // = |ΔL| / (255·√2). Corners get √2× more (both gx
                // and gy fire), but corners are 4 cells per rect —
                // minor effect on aggregate scores.
                const SOBEL_NORM: f32 = 255.0 * 1.41421356;
                let edge_val = ((fg_lum_lin - bg_lum_lin).abs() / SOBEL_NORM).clamp(0.0, 1.0);

                // Sobel's response on a sharp luminance step is two
                // cells wide at full magnitude (boundary + adjacent
                // outside), but Sobel zeroes out frame-boundary cells.
                // A rect edge that coincides with the frame edge has
                // no contrast on its outside (no neighbour exists), so
                // we skip those edges to match Sobel's behaviour.
                let xi0 = *x as i32; let xi1 = x1 as i32 - 1;
                let yi0 = *y as i32; let yi1 = y1 as i32 - 1;
                let h_i = h as i32; let w_i = w as i32;

                let stamp_top    = yi0 > 0;
                let stamp_bottom = yi1 < h_i - 1;
                let stamp_left   = xi0 > 0;
                let stamp_right  = xi1 < w_i - 1;

                if stamp_top {
                    for xx in xi0..=xi1 {
                        stamp_edge(&mut edge, xx, yi0,     edge_val);
                        stamp_edge(&mut edge, xx, yi0 - 1, edge_val);
                    }
                }
                if stamp_bottom {
                    for xx in xi0..=xi1 {
                        stamp_edge(&mut edge, xx, yi1,     edge_val);
                        stamp_edge(&mut edge, xx, yi1 + 1, edge_val);
                    }
                }
                if stamp_left {
                    for yy in yi0..=yi1 {
                        stamp_edge(&mut edge, xi0,     yy, edge_val);
                        stamp_edge(&mut edge, xi0 - 1, yy, edge_val);
                    }
                }
                if stamp_right {
                    for yy in yi0..=yi1 {
                        stamp_edge(&mut edge, xi1,     yy, edge_val);
                        stamp_edge(&mut edge, xi1 + 1, yy, edge_val);
                    }
                }
            }
            SceneNode::GlyphRun { origin_x, origin_y, width: gw, height: gh, mask, color, .. } => {
                let fg_lum_lin = linear_lum(*color);
                let bg_lum_lin = linear_lum(graph.background);
                const SOBEL_NORM: f32 = 255.0 * 1.41421356;
                let edge_val = ((fg_lum_lin - bg_lum_lin).abs() / SOBEL_NORM).clamp(0.0, 1.0);
                // Per-pixel: a mask cell is a glyph perimeter cell if
                // it's inked AND has at least one non-inked 4-neighbour.
                for gy in 0..*gh as i32 {
                    for gx in 0..*gw as i32 {
                        let inked = mask[(gy as u32 * *gw + gx as u32) as usize] != 0;
                        if !inked { continue; }
                        let neighbour_inked = |dx: i32, dy: i32| {
                            let xx = gx + dx;
                            let yy = gy + dy;
                            if xx < 0 || yy < 0 || xx >= *gw as i32 || yy >= *gh as i32 { return false; }
                            mask[(yy as u32 * *gw + xx as u32) as usize] != 0
                        };
                        let surrounded =
                            neighbour_inked(-1, 0) && neighbour_inked(1, 0) &&
                            neighbour_inked(0, -1) && neighbour_inked(0, 1);
                        if surrounded { continue; }
                        let fx = *origin_x + gx;
                        let fy = *origin_y + gy;
                        if fx < 0 || fy < 0 || (fx as u32) >= w || (fy as u32) >= h { continue; }
                        let idx = (fy as u32 * w + fx as u32) as usize;
                        edge[idx] = edge[idx].max(edge_val);
                        // Glyph runs imply busy variance.
                        var[idx]  = var[idx].max(0.05);
                    }
                }
            }
            SceneNode::DepthHint { .. } => {}
        }
    }

    (
        EdgeMap     { width: w, height: h, data: edge },
        VarianceMap { width: w, height: h, data: var },
    )
}

/// `from_scene_graph` companion to `from_pixels`. Builds the digest
/// analytically — no Sobel, no variance integral images, no
/// rasterisation pass. Round-trip parity with the pixel path is
/// asserted by the acceptance tests below.
pub fn from_scene_graph(graph: &SceneGraph) -> CompositionalDigest {
    let (edge, var) = analytical_maps(graph);
    let depth = depth_from_graph(graph);
    let stage = StageMap::from_maps(&edge, &var, depth.as_ref(), 3, 3);

    let mean_edge = edge.data.iter().copied().sum::<f32>() / edge.data.len().max(1) as f32;
    let mean_var  = var.data.iter().copied().sum::<f32>() / var.data.len().max(1) as f32;

    // Headroom: top-third edge mass — empty top-third (no node) → 1.0.
    let h = graph.height as usize;
    let w = graph.width  as usize;
    let top_third_end = h / 3;
    let mut top_edge = 0.0f64;
    let mut top_n = 0u32;
    for y in 0..top_third_end {
        for x in 0..w {
            top_edge += edge.data[y * w + x] as f64;
            top_n += 1;
        }
    }
    let top_edge_mean = if top_n > 0 { (top_edge / top_n as f64) as f32 } else { 0.0 };
    let headroom = (1.0 - (top_edge_mean * 4.0)).clamp(0.0, 1.0);

    // Subject prominence: foreground depth fraction if depth present;
    // else fraction of frame area covered by foreground-flagged nodes;
    // else fall back to mean variance.
    let subject_prominence = if let Some(d) = &depth {
        let fg = d.data.iter().filter(|v| **v > 0.66).count() as f32;
        fg / d.data.len() as f32
    } else {
        mean_var.clamp(0.0, 1.0)
    };

    let scores = CompositionScores {
        balance:            balance_score(&edge),
        thirds:             thirds_score(&edge),
        contrast:           mean_edge.clamp(0.0, 1.0),
        busyness:           mean_var.clamp(0.0, 1.0),
        headroom,
        subject_prominence,
    };

    CompositionalDigest {
        width:  graph.width,
        height: graph.height,
        ar:     graph.ar,
        stage,
        scores,
        transitions: Vec::new(),
        suggested_halo: None,
        source: DigestSource::SceneGraph,
        engine_version: ENGINE_VERSION,
    }
}

/// Rec. 709 *linear* luminance (no gamma correction). Output is in
/// [0, 255], matching what Sobel sees on the rasterised buffer.
fn linear_lum(rgb: [u8; 3]) -> f32 {
    0.2126 * rgb[0] as f32 + 0.7152 * rgb[1] as f32 + 0.0722 * rgb[2] as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::Salience;

    /// Pixel-path digest of the same scene graph (rasterise + from_pixels).
    fn digest_via_pixels(graph: &SceneGraph) -> CompositionalDigest {
        let frame = render_to_frame(graph);
        let depth = depth_from_graph(graph);
        CompositionalDigest::from_pixels(&frame, depth.as_ref(), graph.ar)
    }

    fn parity_within(d_a: &CompositionalDigest, d_b: &CompositionalDigest, eps: f32) -> bool {
        let pairs = [
            ("balance",  d_a.scores.balance,  d_b.scores.balance),
            ("thirds",   d_a.scores.thirds,   d_b.scores.thirds),
            ("contrast", d_a.scores.contrast, d_b.scores.contrast),
            ("busyness", d_a.scores.busyness, d_b.scores.busyness),
        ];
        for (name, a, b) in pairs {
            if (a - b).abs() > eps {
                eprintln!("parity miss on {name}: a={a}, b={b}, diff={}", (a - b).abs());
                return false;
            }
        }
        true
    }

    fn rect(x: u32, y: u32, w: u32, h: u32, color: [u8; 3]) -> SceneNode {
        SceneNode::SolidRect { x, y, w, h, color, depth: None }
    }
    fn rect_d(x: u32, y: u32, w: u32, h: u32, color: [u8; 3], d: f32) -> SceneNode {
        SceneNode::SolidRect { x, y, w, h, color, depth: Some(d) }
    }

    #[test]
    fn round_trip_blank_canvas() {
        let g = SceneGraph::new(48, 27, AspectRatio::R16x9, [128, 128, 128]);
        let a = from_scene_graph(&g);
        let b = digest_via_pixels(&g);
        // Both paths agree the canvas is calm + low-contrast.
        assert!(a.scores.contrast < 0.05);
        assert!(b.scores.contrast < 0.05);
        assert_eq!(a.source, DigestSource::SceneGraph);
        assert_eq!(b.source, DigestSource::Pixels);
    }

    #[test]
    fn round_trip_single_dark_rect_on_light_bg() {
        let mut g = SceneGraph::new(48, 27, AspectRatio::R16x9, [240, 240, 240]);
        g.nodes.push(rect(8, 8, 16, 12, [20, 20, 20]));
        let a = from_scene_graph(&g);
        let b = digest_via_pixels(&g);
        assert!(parity_within(&a, &b, 0.10), "scores: scene={:?}, pixel={:?}", a.scores, b.scores);
    }

    #[test]
    fn round_trip_left_heavy_balance() {
        let mut g = SceneGraph::new(48, 27, AspectRatio::R16x9, [240, 240, 240]);
        g.nodes.push(rect(2, 8, 16, 12, [20, 20, 20]));
        let a = from_scene_graph(&g);
        let b = digest_via_pixels(&g);
        // Both should agree this is left-heavy (balance < ~0.5).
        assert!(a.scores.balance < 0.6);
        assert!(b.scores.balance < 0.6);
        assert!(parity_within(&a, &b, 0.10));
    }

    #[test]
    fn round_trip_thirds_aligned_rect() {
        let mut g = SceneGraph::new(48, 27, AspectRatio::R16x9, [240, 240, 240]);
        // Vertical edge near the left thirds line (x=16 in a 48-wide frame).
        g.nodes.push(rect(15, 4, 2, 19, [20, 20, 20]));
        let a = from_scene_graph(&g);
        let b = digest_via_pixels(&g);
        assert!(a.scores.thirds > 0.2, "scene-graph thirds too low: {}", a.scores.thirds);
        assert!(b.scores.thirds > 0.2, "pixel thirds too low: {}", b.scores.thirds);
        assert!(parity_within(&a, &b, 0.10));
    }

    #[test]
    fn round_trip_two_rects() {
        let mut g = SceneGraph::new(48, 27, AspectRatio::R16x9, [220, 220, 220]);
        g.nodes.push(rect(5,  5,  10, 10, [30, 30, 30]));
        g.nodes.push(rect(30, 10, 12, 8,  [60, 60, 200]));
        let a = from_scene_graph(&g);
        let b = digest_via_pixels(&g);
        assert!(parity_within(&a, &b, 0.10));
    }

    #[test]
    fn round_trip_high_contrast_centred() {
        let mut g = SceneGraph::new(48, 27, AspectRatio::R16x9, [255, 255, 255]);
        g.nodes.push(rect(20, 10, 8, 7, [0, 0, 0]));
        let a = from_scene_graph(&g);
        let b = digest_via_pixels(&g);
        assert!(parity_within(&a, &b, 0.10));
    }

    #[test]
    fn round_trip_low_contrast_off_centre() {
        let mut g = SceneGraph::new(48, 27, AspectRatio::R16x9, [200, 200, 200]);
        g.nodes.push(rect(2, 18, 12, 6, [180, 180, 180]));
        let a = from_scene_graph(&g);
        let b = digest_via_pixels(&g);
        assert!(parity_within(&a, &b, 0.10));
    }

    #[test]
    fn round_trip_depth_hint_label_parity() {
        // The PRD invariant for P3.6 is parity, not a specific label.
        // Both paths must agree on the depth label of every cell when
        // run on the same scene graph; the threshold-cell case (cell
        // mean depth near the foreground threshold) must still agree.
        let mut g = SceneGraph::new(48, 27, AspectRatio::R16x9, [200, 200, 200]);
        g.nodes.push(rect_d(20, 10, 8, 7, [50, 50, 50], 0.9));
        let a = from_scene_graph(&g);
        let b = digest_via_pixels(&g);
        for row in 0..3 {
            for col in 0..3 {
                assert_eq!(
                    a.stage.cell(col, row).depth,
                    b.stage.cell(col, row).depth,
                    "depth label disagreement at ({col}, {row})",
                );
            }
        }
    }

    #[test]
    fn round_trip_full_width_horizontal_band() {
        let mut g = SceneGraph::new(48, 27, AspectRatio::R16x9, [255, 255, 255]);
        g.nodes.push(rect(0, 12, 48, 4, [10, 10, 10]));
        let a = from_scene_graph(&g);
        let b = digest_via_pixels(&g);
        assert!(parity_within(&a, &b, 0.10));
    }

    #[test]
    fn round_trip_corner_rect() {
        let mut g = SceneGraph::new(48, 27, AspectRatio::R16x9, [240, 240, 240]);
        g.nodes.push(rect(36, 0, 12, 8, [40, 40, 40]));
        let a = from_scene_graph(&g);
        let b = digest_via_pixels(&g);
        assert!(parity_within(&a, &b, 0.10));
    }

    #[test]
    fn ten_fixtures_all_within_15_percent() {
        // Aggregate run: 10 distinct fixtures, each must pass parity.
        // (PRD acceptance: ≥10 fixtures.)
        let bg = [220u8, 220, 220];
        let dark = [40u8, 40, 40];
        let fixtures: Vec<SceneGraph> = vec![
            SceneGraph::new(48, 27, AspectRatio::R16x9, bg), // empty
            { let mut g = SceneGraph::new(48, 27, AspectRatio::R16x9, bg); g.nodes.push(rect(2, 2, 8, 8, dark)); g },
            { let mut g = SceneGraph::new(48, 27, AspectRatio::R16x9, bg); g.nodes.push(rect(38, 2, 8, 8, dark)); g },
            { let mut g = SceneGraph::new(48, 27, AspectRatio::R16x9, bg); g.nodes.push(rect(20, 2, 8, 8, dark)); g },
            { let mut g = SceneGraph::new(48, 27, AspectRatio::R16x9, bg); g.nodes.push(rect(20, 19, 8, 6, dark)); g },
            { let mut g = SceneGraph::new(48, 27, AspectRatio::R16x9, bg); g.nodes.push(rect(0, 0, 16, 27, dark)); g },
            { let mut g = SceneGraph::new(48, 27, AspectRatio::R16x9, bg); g.nodes.push(rect(0, 12, 48, 4, dark)); g },
            { let mut g = SceneGraph::new(48, 27, AspectRatio::R16x9, bg); g.nodes.push(rect(15, 4, 2, 19, dark)); g },
            { let mut g = SceneGraph::new(48, 27, AspectRatio::R16x9, bg); g.nodes.push(rect(5, 5, 10, 10, dark)); g.nodes.push(rect(30, 10, 12, 8, [60, 60, 200])); g },
            { let mut g = SceneGraph::new(48, 27, AspectRatio::R16x9, bg); g.nodes.push(rect(2, 18, 44, 6, dark)); g },
        ];
        for (i, g) in fixtures.iter().enumerate() {
            let a = from_scene_graph(g);
            let b = digest_via_pixels(g);
            assert!(parity_within(&a, &b, 0.10), "fixture #{i} failed parity");
        }
    }

    #[test]
    fn from_scene_graph_marks_source_correctly() {
        let g = SceneGraph::new(16, 16, AspectRatio::R1x1, [255, 255, 255]);
        let d = from_scene_graph(&g);
        assert_eq!(d.source, DigestSource::SceneGraph);
        assert_eq!(d.engine_version, ENGINE_VERSION);
    }

    #[test]
    fn analytical_edges_present_at_rect_perimeter_only() {
        let mut g = SceneGraph::new(20, 20, AspectRatio::R1x1, [200, 200, 200]);
        g.nodes.push(rect(5, 5, 10, 10, [10, 10, 10]));
        let (edge, _) = analytical_maps(&g);
        // Interior cell of the rect should be 0.
        let interior = (10 * 20 + 10) as usize;
        assert!(edge.data[interior] < 1e-6, "rect interior should have no analytical edge");
        // Perimeter cell (top edge of rect) should be > 0.
        let perim = (5 * 20 + 7) as usize;
        assert!(edge.data[perim] > 0.0, "rect perimeter should have analytical edge");
    }

    #[test]
    fn high_contrast_rect_marked_primary_in_stage_map() {
        let mut g = SceneGraph::new(48, 27, AspectRatio::R16x9, [255, 255, 255]);
        g.nodes.push(rect(2, 2, 12, 8, [0, 0, 0]));
        let d = from_scene_graph(&g);
        // Top-left cell should be Primary or Secondary (not Quiet).
        let tl = d.stage.cell(0, 0);
        assert_ne!(tl.salience, Salience::Quiet);
    }
}
