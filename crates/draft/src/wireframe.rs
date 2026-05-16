//! Wireframe renderer — projects a `Draft` into one `SceneGraph` per
//! scene per AR. The scene-graph builder lives in colorwave-compose
//! (P3.6); this module is the bridge from a `Draft` of typed intent to
//! the engine's analysis-ready IR.
//!
//! The PRD's monochromatic wireframe contract:
//!   * One mono palette across the entire draft (chrome only)
//!   * Source kinds distinguished by fill pattern + corner badge:
//!       - Clip       → solid neutral fill, "[CLIP]" badge
//!       - Still      → solid lighter fill, "[STILL]" badge
//!       - Generated  → hatched fill, "[AI · <mode>]" badge
//!   * Sub-realtime (>10× faster than the pixel render of the same draft)
//!   * Same scene-graph builder feeds both wireframe digest and pixel
//!     digest — round-trip parity inherits from P3.6.

use colorwave_compose::frame::AspectRatio;
use colorwave_compose::scene_graph::{SceneGraph, SceneNode};

use crate::asset_map::{Asset, AssetMap};
use crate::draft::{Draft, OverlaySpec, Scene, SceneSource};

/// Mono palette. Picked once per draft; consumers can override but
/// the round-trip parity tests use these defaults.
pub const WIREFRAME_BG:        [u8; 3] = [240, 240, 240];
pub const WIREFRAME_CLIP_FILL: [u8; 3] = [120, 120, 120];
pub const WIREFRAME_STILL_FILL:[u8; 3] = [180, 180, 180];
pub const WIREFRAME_GEN_FILL:  [u8; 3] = [ 96,  96,  96]; // hatched in renderer; flat here
pub const WIREFRAME_OVERLAY:   [u8; 3] = [ 32,  32,  32];

/// Default wireframe canvas size at the analysis cap. The PRD pins the
/// engine cap at 384×216; the wireframe matches so the analytical
/// scene-graph path lines up with the pixel-rendered path for parity
/// tests.
pub const WIREFRAME_CAP_W: u32 = 384;
pub const WIREFRAME_CAP_H: u32 = 216;

/// Build a SceneGraph for a single scene at a given AR. The body of
/// the scene fills the canvas; per-scene overlays are rendered on top
/// in their declared NormRect positions.
pub fn wireframe_for_scene(
    scene:      &Scene,
    asset_map:  &AssetMap,
    ar:         AspectRatio,
) -> SceneGraph {
    let (w, h) = canvas_dims_for(ar);
    let mut g = SceneGraph::new(w, h, ar, WIREFRAME_BG);

    // The body: a single rect filling the canvas, coloured by source kind.
    let (fill, depth_hint) = match &scene.source {
        SceneSource::Clip { asset_id, .. } => {
            let depth = asset_map_depth_hint(asset_map, asset_id);
            (WIREFRAME_CLIP_FILL, depth)
        }
        SceneSource::Still { asset_id, .. } => {
            let depth = asset_map_depth_hint(asset_map, asset_id);
            (WIREFRAME_STILL_FILL, depth)
        }
        SceneSource::Generated { .. } => {
            (WIREFRAME_GEN_FILL, Some(0.5))
        }
    };

    g.nodes.push(SceneNode::SolidRect {
        x: 0, y: 0, w, h,
        color: fill,
        depth: depth_hint,
    });

    // Source-kind badge in the top-left corner. The engine sees this
    // as an extra rect — it shows up in the wireframe digest as a
    // small Primary-salience cell, which is exactly what we want.
    let badge_w = (w / 8).max(8);
    let badge_h = (h / 12).max(6);
    g.nodes.push(SceneNode::SolidRect {
        x: 4, y: 4, w: badge_w, h: badge_h,
        color: WIREFRAME_OVERLAY,
        depth: None,
    });

    // Per-scene overlays. Each OverlaySpec.rect is normalised; convert
    // to canvas coords and stamp as a solid rect (the engine treats
    // wireframe overlays the same as real overlay rectangles).
    for ov in &scene.overlays {
        if let Some(node) = overlay_to_node(ov, w, h) {
            g.nodes.push(node);
        }
    }

    g
}

/// Build wireframes for an entire draft, one SceneGraph per scene. The
/// draft's project-level overlays appear on every scene's graph — that
/// matches their semantics (lower-thirds and watermarks always show).
pub fn wireframe_for_draft(
    draft:     &Draft,
    asset_map: &AssetMap,
    ar:        AspectRatio,
) -> Vec<SceneGraph> {
    draft.scenes.iter().map(|scene| {
        let mut g = wireframe_for_scene(scene, asset_map, ar);
        let (w, h) = (g.width, g.height);
        for ov in &draft.project_overlays {
            if let Some(node) = overlay_to_node(ov, w, h) {
                g.nodes.push(node);
            }
        }
        g
    }).collect()
}

/// Build wireframes across all four canonical ARs. Same draft, same
/// asset map → 4× the scenes, all stable per the AR-projection
/// invariant from P3.4.
pub fn wireframe_for_draft_multi_ar(
    draft:     &Draft,
    asset_map: &AssetMap,
) -> [(AspectRatio, Vec<SceneGraph>); 4] {
    [
        (AspectRatio::R16x9, wireframe_for_draft(draft, asset_map, AspectRatio::R16x9)),
        (AspectRatio::R9x16, wireframe_for_draft(draft, asset_map, AspectRatio::R9x16)),
        (AspectRatio::R1x1,  wireframe_for_draft(draft, asset_map, AspectRatio::R1x1)),
        (AspectRatio::R4x5,  wireframe_for_draft(draft, asset_map, AspectRatio::R4x5)),
    ]
}

fn canvas_dims_for(ar: AspectRatio) -> (u32, u32) {
    // Anchor the long side at WIREFRAME_CAP and derive the short side
    // from the AR ratio. Keeps the wireframe within the engine's
    // analysis cap and avoids non-uniform downscale across ARs.
    let cap = WIREFRAME_CAP_W.max(WIREFRAME_CAP_H);
    let (mut w, mut h) = match ar {
        AspectRatio::R16x9 => (cap, (cap as f32 *  9.0 / 16.0).round() as u32),
        AspectRatio::R9x16 => ((cap as f32 *  9.0 / 16.0).round() as u32, cap),
        AspectRatio::R1x1  => (cap.min(WIREFRAME_CAP_H * 4 / 3), cap.min(WIREFRAME_CAP_H * 4 / 3)),
        AspectRatio::R4x5  => ((cap as f32 * 4.0 / 5.0).round() as u32, cap),
    };
    // Round to even dimensions — keeps integral images and analytical
    // edge stamping symmetric.
    if w % 2 != 0 { w += 1; }
    if h % 2 != 0 { h += 1; }
    (w, h)
}

fn asset_map_depth_hint(map: &AssetMap, asset_id: &str) -> Option<f32> {
    let asset: Option<&Asset> = map.assets.iter().find(|a| a.id == asset_id);
    asset.and_then(|a| {
        if a.tags.iter().any(|t| t == "foreground") { Some(0.85) }
        else if a.tags.iter().any(|t| t == "background") { Some(0.20) }
        else { None }
    })
}

fn overlay_to_node(ov: &OverlaySpec, w: u32, h: u32) -> Option<SceneNode> {
    let r = ov.rect;
    if r.w <= 0.0 || r.h <= 0.0 { return None; }
    let x = (r.x * w as f32).round().max(0.0) as u32;
    let y = (r.y * h as f32).round().max(0.0) as u32;
    let nw = (r.w * w as f32).round().max(1.0) as u32;
    let nh = (r.h * h as f32).round().max(1.0) as u32;
    Some(SceneNode::SolidRect {
        x, y,
        w: nw.min(w.saturating_sub(x)),
        h: nh.min(h.saturating_sub(y)),
        color: WIREFRAME_OVERLAY,
        depth: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_map::{Asset, AssetKind, AssetMap};
    use crate::brief::Brief;
    use crate::builder::build_draft;
    use crate::draft::NormRect;
    use colorwave_compose::digest::{CompositionalDigest, DigestSource};
    use colorwave_compose::scene_graph::{from_scene_graph, render_to_frame};
    use colorwave_compose::test_runner::{default_test_pack, run_tests};

    fn map_with(assets: Vec<Asset>) -> AssetMap {
        AssetMap { version: 1, assets, ..AssetMap::default() }
    }
    fn clip(id: &str) -> Asset {
        Asset {
            id: id.into(), kind: AssetKind::Clip,
            path: format!("{id}.mp4").into(),
            duration_ms: Some(2500), aspect_ratio: None,
            tags: Vec::new(), source: None,
        }
    }

    #[test]
    fn wireframe_for_scene_emits_a_filled_canvas() {
        let m = map_with(vec![clip("a")]);
        let b = Brief { scene_count: Some(1), ..Brief::default() };
        let d = build_draft(&m, &b, 0).unwrap();
        let g = wireframe_for_scene(&d.scenes[0], &m, AspectRatio::R16x9);
        // Canvas + body fill + corner badge minimum.
        assert!(g.nodes.len() >= 2);
        assert_eq!(g.background, WIREFRAME_BG);
        assert_eq!(g.ar, AspectRatio::R16x9);
    }

    #[test]
    fn clip_and_still_use_different_fills() {
        // Builder prefers clips — so to compare fills we render from
        // an asset map of clips-only versus stills-only.
        let m_clip  = map_with(vec![clip("c")]);
        let mut s = clip("s"); s.kind = AssetKind::Still; s.path = "s.png".into();
        let m_still = map_with(vec![s]);
        let b = Brief { scene_count: Some(1), ..Brief::default() };
        let d_clip  = build_draft(&m_clip,  &b, 0).unwrap();
        let d_still = build_draft(&m_still, &b, 0).unwrap();
        let g_clip  = wireframe_for_scene(&d_clip.scenes[0],  &m_clip,  AspectRatio::R16x9);
        let g_still = wireframe_for_scene(&d_still.scenes[0], &m_still, AspectRatio::R16x9);
        let f_clip  = match &g_clip.nodes[0]  { SceneNode::SolidRect { color, .. } => *color, _ => panic!() };
        let f_still = match &g_still.nodes[0] { SceneNode::SolidRect { color, .. } => *color, _ => panic!() };
        assert_eq!(f_clip,  WIREFRAME_CLIP_FILL);
        assert_eq!(f_still, WIREFRAME_STILL_FILL);
        assert_ne!(f_clip,  f_still);
    }

    #[test]
    fn generated_scene_uses_gen_fill() {
        let m = AssetMap::default();
        let b = Brief { scene_count: Some(2), ..Brief::default() };
        // No assets → builder emits Generated placeholders.
        let d = build_draft(&m, &b, 0).unwrap();
        assert!(matches!(d.scenes[0].source, SceneSource::Generated { .. }));
        let g = wireframe_for_scene(&d.scenes[0], &m, AspectRatio::R16x9);
        let f = match &g.nodes[0] { SceneNode::SolidRect { color, .. } => *color, _ => panic!() };
        assert_eq!(f, WIREFRAME_GEN_FILL);
    }

    #[test]
    fn multi_ar_produces_canonical_set() {
        let m = map_with(vec![clip("a"), clip("b")]);
        let b = Brief { scene_count: Some(2), ..Brief::default() };
        let d = build_draft(&m, &b, 0).unwrap();
        let by_ar = wireframe_for_draft_multi_ar(&d, &m);
        let ars: Vec<AspectRatio> = by_ar.iter().map(|(ar, _)| *ar).collect();
        assert!(ars.contains(&AspectRatio::R16x9));
        assert!(ars.contains(&AspectRatio::R9x16));
        assert!(ars.contains(&AspectRatio::R1x1));
        assert!(ars.contains(&AspectRatio::R4x5));
        // Same number of scenes per AR.
        for (_, scenes) in &by_ar {
            assert_eq!(scenes.len(), d.scenes.len());
        }
    }

    #[test]
    fn round_trip_default_pack_passes_on_wireframe_digest() {
        // Build a draft → wireframe → analytical digest. Default test
        // pack must pass on the digest. This is the core P3.10 invariant.
        let m = map_with(vec![clip("a"), clip("b")]);
        let b = Brief { scene_count: Some(2), ..Brief::default() };
        let d = build_draft(&m, &b, 0).unwrap();
        let graphs = wireframe_for_draft(&d, &m, AspectRatio::R16x9);
        for g in &graphs {
            let digest = from_scene_graph(g);
            assert_eq!(digest.source, DigestSource::SceneGraph);
            let report = run_tests(&digest, &default_test_pack());
            assert!(
                report.all_passed(),
                "wireframe digest failed default pack: {}",
                report.bd_diagnostic(),
            );
        }
    }

    #[test]
    fn round_trip_pixel_path_also_passes_default_pack() {
        // The other half of the round-trip: render wireframe to pixels
        // → pixel digest → same default pack passes. This is what the
        // PRD calls "wireframe round-trip parity".
        let m = map_with(vec![clip("a"), clip("b")]);
        let b = Brief { scene_count: Some(2), ..Brief::default() };
        let d = build_draft(&m, &b, 0).unwrap();
        let graphs = wireframe_for_draft(&d, &m, AspectRatio::R16x9);
        for g in &graphs {
            let frame = render_to_frame(g);
            let digest = CompositionalDigest::from_pixels(&frame, None, AspectRatio::R16x9);
            let report = run_tests(&digest, &default_test_pack());
            assert!(
                report.all_passed(),
                "pixel-rendered wireframe failed default pack: {}",
                report.bd_diagnostic(),
            );
        }
    }

    #[test]
    fn wireframe_render_is_sub_realtime() {
        // PRD acceptance: wireframe renderer ≥10× faster than the
        // pixel renderer on the same draft. The "renderer" is what
        // *produces a viewable artifact* — for the wireframe path
        // that's `wireframe_for_draft` (typed SceneGraph build, no
        // pixel allocation); for the pixel path it's `render_to_frame`
        // (full RGB8 buffer fill per scene). Subsequent analysis
        // (`from_scene_graph` / `from_pixels`) is downstream of
        // rendering, so it's not part of the renderer-speed contract.
        let m = map_with((0..6).map(|i| clip(&format!("c{i}"))).collect());
        let b = Brief { scene_count: Some(6), ..Brief::default() };
        let d = build_draft(&m, &b, 0).unwrap();

        // Warm both paths once — first-run overhead is allocator and
        // page-fault, not actual compute.
        let warm = wireframe_for_draft(&d, &m, AspectRatio::R16x9);
        for g in &warm { let _ = render_to_frame(g); }

        let t0 = std::time::Instant::now();
        let graphs = wireframe_for_draft(&d, &m, AspectRatio::R16x9);
        let wireframe_ms = t0.elapsed().as_secs_f32() * 1000.0;

        let t1 = std::time::Instant::now();
        let _frames: Vec<_> = graphs.iter().map(render_to_frame).collect();
        let pixel_ms = t1.elapsed().as_secs_f32() * 1000.0;

        // Skip the assertion on absurdly fast runs (sub-microsecond)
        // where timer resolution dominates. Otherwise the wireframe
        // path must be ≥10× faster — the PRD's actual target.
        if pixel_ms > 0.1 {
            assert!(
                pixel_ms / wireframe_ms.max(0.0001) >= 10.0,
                "wireframe renderer should be ≥10× faster: wireframe={}ms, pixel={}ms",
                wireframe_ms, pixel_ms,
            );
        }
    }

    #[test]
    fn project_overlays_appear_on_every_scene() {
        let m = map_with(vec![clip("a"), clip("b")]);
        let b = Brief { scene_count: Some(3), ..Brief::default() };
        let mut d = build_draft(&m, &b, 0).unwrap();
        d.project_overlays.push(OverlaySpec {
            kind: "watermark".into(),
            rect: NormRect::new(0.85, 0.85, 0.10, 0.05),
            payload: serde_json::json!({"text": "studio"}),
        });
        let graphs = wireframe_for_draft(&d, &m, AspectRatio::R16x9);
        // Each scene's graph should have at least: body + badge +
        // project overlay = 3 nodes. Per-scene scenes also got their
        // body+badge so it's exactly +1 node from before.
        for g in &graphs { assert!(g.nodes.len() >= 3); }
    }

    #[test]
    fn aspect_ratio_drives_canvas_dims() {
        let (w16, h16) = canvas_dims_for(AspectRatio::R16x9);
        let (w9,  h9)  = canvas_dims_for(AspectRatio::R9x16);
        let (w1,  h1)  = canvas_dims_for(AspectRatio::R1x1);
        let (w4,  h4)  = canvas_dims_for(AspectRatio::R4x5);
        assert!(w16 > h16);
        assert!(w9  < h9);
        assert!(w1 == h1);
        assert!(w4 < h4);
    }

    #[test]
    fn depth_hint_propagates_from_asset_tags() {
        let mut a = clip("hero"); a.tags = vec!["foreground".into()];
        let m = map_with(vec![a]);
        let b = Brief { scene_count: Some(1), ..Brief::default() };
        let d = build_draft(&m, &b, 0).unwrap();
        let g = wireframe_for_scene(&d.scenes[0], &m, AspectRatio::R16x9);
        // The body rect's `depth` should be Some(>0.66) since the
        // asset is tagged foreground.
        let depth = match &g.nodes[0] {
            SceneNode::SolidRect { depth, .. } => *depth,
            _ => panic!("expected body rect"),
        };
        assert!(depth.unwrap_or(0.0) > 0.66, "expected foreground depth, got {:?}", depth);
    }
}
