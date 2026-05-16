//! Query API. Runs against a `CompositionalDigest` (or, for placement
//! work that needs pixel-resolution, against the underlying integral
//! images directly).
//!
//! Per the PRD: queries are O(1) per rectangle thanks to integral
//! images. The agent compiles compositional intent into queries; we
//! never go back to the pixels for a query.

use serde::{Deserialize, Serialize};

use crate::digest::CompositionalDigest;
use crate::frame::{EdgeMap, VarianceMap};
use crate::integral::IntegralF32;
use crate::stage::{Depth, StageMap, StageRegion};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Query {
    FindEmptyRect { min_w: u32, min_h: u32 },
    StageRegionAt { col: u32, row: u32 },
    BalanceScore,
    ContrastScore,
    ThirdsScore,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum QueryResult {
    Rect { x: u32, y: u32, w: u32, h: u32 },
    Region(StageRegion),
    Score(f32),
    None,
}

/// A pixel-resolution rectangle.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Inputs for placement queries that need pixel-resolution data
/// (`find_empty_rect`, `place_overlay`). The digest's stage map alone
/// is too coarse for sub-cell placement.
pub struct PlacementCtx<'a> {
    pub width:  u32,
    pub height: u32,
    pub edge:   &'a EdgeMap,
    pub var:    &'a VarianceMap,
    pub stage:  &'a StageMap,
}

/// Find a `min_w × min_h` rectangle with the lowest combined edge +
/// variance + foreground-depth penalty. The "emptiest" patch in the
/// frame for an overlay. Search is grid-snapped to keep cost O(N²)
/// in cells; callers asking for sub-cell precision can refine.
pub fn find_empty_rect(ctx: &PlacementCtx, min_w: u32, min_h: u32) -> Option<Rect> {
    if min_w == 0 || min_h == 0 || min_w > ctx.width || min_h > ctx.height {
        return None;
    }
    let ii_edge = IntegralF32::from_slice(ctx.width, ctx.height, &ctx.edge.data);
    let ii_var  = IntegralF32::from_slice(ctx.width, ctx.height, &ctx.var.data);

    // Step the search at min(min_w, min_h) / 4 — fine enough to find a
    // good spot, coarse enough to keep the scan fast at the analysis cap.
    let step_x = (min_w / 4).max(1);
    let step_y = (min_h / 4).max(1);

    let mut best: Option<(f32, Rect)> = None;

    let mut y = 0u32;
    while y + min_h <= ctx.height {
        let mut x = 0u32;
        while x + min_w <= ctx.width {
            let edge_mean = ii_edge.rect_mean(x, y, x + min_w, y + min_h);
            let var_mean  = ii_var .rect_mean(x, y, x + min_w, y + min_h);

            // Foreground penalty from the stage map: which stage cells
            // does this rect overlap, and are any of them Foreground?
            let fg_pen = stage_foreground_penalty(ctx.stage, ctx.width, ctx.height,
                                                  x, y, x + min_w, y + min_h);

            // Combined score; lower is emptier.
            let score = (edge_mean as f32) + (var_mean as f32) * 0.5 + fg_pen;

            if best.as_ref().map_or(true, |(s, _)| score < *s) {
                best = Some((score, Rect { x, y, w: min_w, h: min_h }));
            }
            x += step_x;
        }
        y += step_y;
    }

    best.map(|(_, r)| r)
}

/// Check if a rectangle overlaps any Foreground stage cell. Returns a
/// penalty in [0, 1] based on the fraction of the rect that overlaps
/// foreground cells. 0 = no foreground; 1 = entirely foreground.
fn stage_foreground_penalty(
    stage: &StageMap,
    frame_w: u32, frame_h: u32,
    x0: u32, y0: u32, x1: u32, y1: u32,
) -> f32 {
    if stage.cols == 0 || stage.rows == 0 { return 0.0; }
    let mut fg_area = 0i64;
    let mut total   = 0i64;
    for row in 0..stage.rows {
        let cy0 = (row       * frame_h) / stage.rows;
        let cy1 = ((row + 1) * frame_h) / stage.rows;
        for col in 0..stage.cols {
            let cx0 = (col       * frame_w) / stage.cols;
            let cx1 = ((col + 1) * frame_w) / stage.cols;
            let ix0 = x0.max(cx0);
            let iy0 = y0.max(cy0);
            let ix1 = x1.min(cx1);
            let iy1 = y1.min(cy1);
            if ix1 <= ix0 || iy1 <= iy0 { continue; }
            let overlap = ((ix1 - ix0) as i64) * ((iy1 - iy0) as i64);
            total += overlap;
            if stage.cell(col, row).depth == Depth::Foreground {
                fg_area += overlap;
            }
        }
    }
    if total == 0 { 0.0 } else { (fg_area as f32) / (total as f32) }
}

/// Place an overlay of `(w, h)` at the position that minimises occlusion
/// + edge crossing while biasing toward rule-of-thirds intersections.
pub fn place_overlay(ctx: &PlacementCtx, w: u32, h: u32) -> Option<Rect> {
    let base = find_empty_rect(ctx, w, h)?;

    // Rule-of-thirds bias: if the top-left of base sits within
    // ±step_x/2 and ±step_y/2 of a thirds intersection, prefer it.
    // For a placeholder/scaffold-level pass we just return the base.
    // Phase 3.3+ will refine with thirds-aware scoring.
    Some(base)
}

/// Frame-level balance: 1.0 = perfectly balanced; 0.0 = all mass on
/// one side. Compares left-half edge mass to right-half.
pub fn balance_score(edge: &EdgeMap) -> f32 {
    let ii = IntegralF32::from_slice(edge.width, edge.height, &edge.data);
    let half = edge.width / 2;
    let l = ii.rect_sum(0,    0, half,        edge.height);
    let r = ii.rect_sum(half, 0, edge.width,  edge.height);
    let total = l + r;
    if total <= 1e-6 { return 1.0; } // empty frame is "balanced"
    let bias = ((l - r).abs()) / total;
    (1.0 - bias as f32).clamp(0.0, 1.0)
}

/// Frame-level rule-of-thirds: how much of the edge mass falls within
/// a band centred on the thirds lines. 1.0 = ideal; 0.0 = none.
pub fn thirds_score(edge: &EdgeMap) -> f32 {
    let w = edge.width;
    let h = edge.height;
    let ii = IntegralF32::from_slice(w, h, &edge.data);
    let total = ii.rect_sum(0, 0, w, h);
    if total <= 1e-6 { return 0.0; }

    // Thirds lines at 1/3 and 2/3, with a band ±1/12 of frame size.
    let band_x = (w / 12).max(1);
    let band_y = (h / 12).max(1);
    let x1 = w / 3;
    let x2 = (2 * w) / 3;
    let y1 = h / 3;
    let y2 = (2 * h) / 3;

    let mut hit = 0.0f64;
    hit += ii.rect_sum(x1.saturating_sub(band_x), 0, (x1 + band_x).min(w), h);
    hit += ii.rect_sum(x2.saturating_sub(band_x), 0, (x2 + band_x).min(w), h);
    hit += ii.rect_sum(0, y1.saturating_sub(band_y), w, (y1 + band_y).min(h));
    hit += ii.rect_sum(0, y2.saturating_sub(band_y), w, (y2 + band_y).min(h));

    // Bands overlap at thirds intersections, so this score can exceed
    // 1.0; clamp.
    ((hit / total) as f32).min(1.0)
}

/// Run a query against a digest. Queries that need pixel-resolution
/// data return `None` here — callers route those via `find_empty_rect`
/// + `place_overlay` directly with a `PlacementCtx`.
pub fn run(digest: &CompositionalDigest, query: &Query) -> QueryResult {
    match query {
        Query::FindEmptyRect { .. } => QueryResult::None,
        Query::StageRegionAt { col, row } => {
            if *col < digest.stage.cols && *row < digest.stage.rows {
                QueryResult::Region(*digest.stage.cell(*col, *row))
            } else {
                QueryResult::None
            }
        }
        Query::BalanceScore  => QueryResult::Score(digest.scores.balance),
        Query::ContrastScore => QueryResult::Score(digest.scores.contrast),
        Query::ThirdsScore   => QueryResult::Score(digest.scores.thirds),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{EdgeMap, VarianceMap};
    use crate::stage::StageMap;

    fn build_edge(w: u32, h: u32, fill: impl Fn(u32, u32) -> f32) -> EdgeMap {
        let mut data = Vec::with_capacity((w * h) as usize);
        for y in 0..h { for x in 0..w { data.push(fill(x, y)); } }
        EdgeMap { width: w, height: h, data }
    }
    fn build_var(w: u32, h: u32, fill: impl Fn(u32, u32) -> f32) -> VarianceMap {
        let mut data = Vec::with_capacity((w * h) as usize);
        for y in 0..h { for x in 0..w { data.push(fill(x, y)); } }
        VarianceMap { width: w, height: h, data }
    }

    #[test]
    fn balance_score_uniform_is_one() {
        let e = build_edge(12, 12, |_, _| 0.5);
        assert!((balance_score(&e) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn balance_score_left_heavy_is_low() {
        let e = build_edge(12, 12, |x, _| if x < 6 { 1.0 } else { 0.0 });
        let s = balance_score(&e);
        assert!(s < 0.05, "left-heavy frame should score near zero, got {s}");
    }

    #[test]
    fn thirds_score_low_when_edges_centred() {
        // Edge mass concentrated in the centre column.
        let e = build_edge(12, 12, |x, _| if x >= 5 && x < 7 { 1.0 } else { 0.0 });
        let s = thirds_score(&e);
        assert!(s < 0.5, "centre-heavy edges should not hit thirds bands much, got {s}");
    }

    #[test]
    fn thirds_score_high_when_edges_on_thirds_line() {
        // Edge mass on the left thirds line (x=4 in a 12-wide frame).
        let e = build_edge(12, 12, |x, _| if x >= 3 && x < 5 { 1.0 } else { 0.0 });
        let s = thirds_score(&e);
        assert!(s > 0.5, "thirds-aligned edges should score well, got {s}");
    }

    #[test]
    fn find_empty_rect_picks_low_edge_region() {
        let w = 24; let h = 24;
        // Strong edges in the right half; left half empty.
        let edge = build_edge(w, h, |x, _| if x >= w / 2 { 0.9 } else { 0.0 });
        let var  = build_var(w, h, |_, _| 0.0);
        // Stage map built from the same maps, so foreground penalty
        // comes out neutral (no depth).
        let stage = StageMap::from_maps(&edge, &var, None, 3, 3);
        let ctx = PlacementCtx { width: w, height: h, edge: &edge, var: &var, stage: &stage };

        let r = find_empty_rect(&ctx, 6, 6).expect("should find a placement");
        // The left half (x < 12) is empty — best rect must start there.
        assert!(r.x + r.w <= 12, "expected rect in empty left half; got x={}, w={}", r.x, r.w);
    }

    #[test]
    fn find_empty_rect_rejects_oversized_request() {
        let w = 8; let h = 8;
        let edge = build_edge(w, h, |_, _| 0.0);
        let var  = build_var(w, h, |_, _| 0.0);
        let stage = StageMap::from_maps(&edge, &var, None, 3, 3);
        let ctx = PlacementCtx { width: w, height: h, edge: &edge, var: &var, stage: &stage };
        assert!(find_empty_rect(&ctx, 100, 100).is_none());
        assert!(find_empty_rect(&ctx, 0, 0).is_none());
    }
}
