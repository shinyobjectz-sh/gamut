//! The stage map. Theatrical naming convention from the PRD —
//! every cell carries (StageX, StageY, Depth, Salience, Density).
//!
//! Construction takes the pixel maps from `pixels.rs` and bins them into
//! categorical labels using thresholds relative to the frame's overall
//! statistics (so the labels are scale-free and don't drift across
//! exposure / contrast variations).

use serde::{Deserialize, Serialize};

use crate::frame::{DepthMap, EdgeMap, VarianceMap};
use crate::integral::IntegralF32;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum StageX { StageLeft, Centre, StageRight }

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum StageY { Top, Middle, Bottom }

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum Depth { Foreground, Midground, Background }

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum Salience { Primary, Secondary, Quiet }

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum Density { Busy, Calm }

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct StageRegion {
    pub x:        StageX,
    pub y:        StageY,
    pub depth:    Depth,
    pub salience: Salience,
    pub density:  Density,
}

/// Numeric features behind the categorical labels. Kept alongside the
/// labels so the query layer can do continuous comparisons without
/// going back to pixels.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
pub struct StageCellStats {
    pub edge_mean:  f32,
    pub var_mean:   f32,
    pub depth_mean: f32, // 0.0 if no depth map provided
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageMap {
    pub cols:  u32,
    pub rows:  u32,
    pub cells: Vec<StageRegion>,
    pub stats: Vec<StageCellStats>,
    /// Frame-level averages. Used by `find_empty_rect` to decide what
    /// "low edge density" means for *this* frame, and exposed publicly
    /// because consumers (halo solver, gen quality validator) want
    /// frame-relative thresholds.
    pub frame_edge_mean:  f32,
    pub frame_var_mean:   f32,
    pub frame_depth_mean: f32,
}

impl StageMap {
    pub fn empty(cols: u32, rows: u32) -> Self {
        let default_region = StageRegion {
            x:        StageX::Centre,
            y:        StageY::Middle,
            depth:    Depth::Midground,
            salience: Salience::Quiet,
            density:  Density::Calm,
        };
        let n = (cols * rows) as usize;
        Self {
            cols, rows,
            cells: vec![default_region; n],
            stats: vec![StageCellStats::default(); n],
            frame_edge_mean:  0.0,
            frame_var_mean:   0.0,
            frame_depth_mean: 0.0,
        }
    }

    pub fn cell(&self, col: u32, row: u32) -> &StageRegion {
        &self.cells[(row * self.cols + col) as usize]
    }

    pub fn stats_at(&self, col: u32, row: u32) -> &StageCellStats {
        &self.stats[(row * self.cols + col) as usize]
    }

    /// Build a stage map from the pixel maps. Cells default to 3×3 (the
    /// PRD's standard stage grid) but the caller can ask for finer for
    /// placement work that needs more spatial resolution.
    pub fn from_maps(
        edge:  &EdgeMap,
        var:   &VarianceMap,
        depth: Option<&DepthMap>,
        cols:  u32,
        rows:  u32,
    ) -> Self {
        debug_assert_eq!(edge.width,  var.width);
        debug_assert_eq!(edge.height, var.height);
        let w = edge.width;
        let h = edge.height;

        // Integral images for O(1) cell-mean queries. Edge and variance
        // are already normalised in [0, 1]; depth (if present) is also
        // [0, 1] from VSL.
        let ii_edge = IntegralF32::from_slice(w, h, &edge.data);
        let ii_var  = IntegralF32::from_slice(w, h, &var.data);
        let ii_depth = depth.map(|d| {
            // Depth grid may be at a different resolution than the
            // pixel maps. Caller is responsible for upsampling — we
            // assume it matches here. If it doesn't, treat as no depth.
            if d.width == w && d.height == h {
                Some(IntegralF32::from_slice(w, h, &d.data))
            } else { None }
        }).flatten();

        let frame_edge_mean  = ii_edge.rect_mean(0, 0, w, h) as f32;
        let frame_var_mean   = ii_var.rect_mean(0, 0, w, h)  as f32;
        let frame_depth_mean = ii_depth.as_ref().map(|i| i.rect_mean(0, 0, w, h) as f32).unwrap_or(0.0);

        // Cell-relative thresholds for edge / variance (so labels
        // don't drift across exposure / scene-content variation).
        // For depth we use absolute thresholds since VSL hands us a
        // normalised [0, 1] grid — relative bands collapse on
        // low-contrast depth scenes (e.g. a flat backdrop where
        // mean ± 0.15 leaves no room for "background").
        let edge_primary_t   = (frame_edge_mean * 2.0).max(0.05);
        let edge_quiet_t     = (frame_edge_mean * 0.5).max(0.005);
        let var_busy_t       = (frame_var_mean * 1.5).max(0.005);
        let depth_fg_t       = 0.66_f32;
        let depth_bg_t       = 0.33_f32;

        let mut cells = Vec::with_capacity((cols * rows) as usize);
        let mut stats = Vec::with_capacity((cols * rows) as usize);

        for row in 0..rows {
            for col in 0..cols {
                let x0 = (col       * w) / cols;
                let x1 = ((col + 1) * w) / cols;
                let y0 = (row       * h) / rows;
                let y1 = ((row + 1) * h) / rows;

                let edge_m  = ii_edge.rect_mean(x0, y0, x1, y1) as f32;
                let var_m   = ii_var.rect_mean(x0, y0, x1, y1)  as f32;
                let depth_m = ii_depth.as_ref().map(|i| i.rect_mean(x0, y0, x1, y1) as f32).unwrap_or(0.0);

                let stage_x = if cols >= 3 {
                    if col * 3 < cols                 { StageX::StageLeft  }
                    else if col * 3 >= cols * 2       { StageX::StageRight }
                    else                              { StageX::Centre    }
                } else { StageX::Centre };

                let stage_y = if rows >= 3 {
                    if row * 3 < rows                 { StageY::Top    }
                    else if row * 3 >= rows * 2       { StageY::Bottom }
                    else                              { StageY::Middle }
                } else { StageY::Middle };

                let depth_lbl = if depth.is_none() {
                    Depth::Midground
                } else if depth_m >= depth_fg_t {
                    Depth::Foreground
                } else if depth_m <= depth_bg_t {
                    Depth::Background
                } else {
                    Depth::Midground
                };

                let salience = if edge_m > edge_primary_t {
                    Salience::Primary
                } else if edge_m <= edge_quiet_t {
                    Salience::Quiet
                } else {
                    Salience::Secondary
                };

                let density = if var_m > var_busy_t { Density::Busy } else { Density::Calm };

                cells.push(StageRegion {
                    x: stage_x, y: stage_y, depth: depth_lbl, salience, density,
                });
                stats.push(StageCellStats {
                    edge_mean:  edge_m,
                    var_mean:   var_m,
                    depth_mean: depth_m,
                });
            }
        }

        Self {
            cols, rows, cells, stats,
            frame_edge_mean, frame_var_mean, frame_depth_mean,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{EdgeMap, VarianceMap};

    fn flat_map(w: u32, h: u32, v: f32) -> (EdgeMap, VarianceMap) {
        let n = (w * h) as usize;
        let edge = EdgeMap { width: w, height: h, data: vec![v; n] };
        let var  = VarianceMap { width: w, height: h, data: vec![v; n] };
        (edge, var)
    }

    #[test]
    fn empty_map_default_labels() {
        let m = StageMap::empty(3, 3);
        assert_eq!(m.cells.len(), 9);
        assert_eq!(m.cells[4].x, StageX::Centre);
        assert_eq!(m.cells[4].y, StageY::Middle);
    }

    #[test]
    fn from_maps_3x3_labels_all_calm_quiet_when_uniform() {
        let (edge, var) = flat_map(12, 12, 0.0);
        let m = StageMap::from_maps(&edge, &var, None, 3, 3);
        assert_eq!(m.cells.len(), 9);
        // Uniform zero means every cell is at mean → labels degenerate.
        // Every cell with edge ~ 0 fires Quiet (under the .max(.04) floor).
        for c in &m.cells { assert_eq!(c.salience, Salience::Quiet); }
        for c in &m.cells { assert_eq!(c.density,  Density::Calm); }
        for c in &m.cells { assert_eq!(c.depth,    Depth::Midground); }
    }

    #[test]
    fn from_maps_picks_primary_in_high_edge_cell() {
        // Edge mass concentrated in the top-left cell.
        let w = 12; let h = 12; let n = (w * h) as usize;
        let mut edge_data = vec![0.0_f32; n];
        for y in 0..4 {
            for x in 0..4 { edge_data[(y * w + x) as usize] = 0.8; }
        }
        let edge = EdgeMap { width: w, height: h, data: edge_data };
        let var  = VarianceMap { width: w, height: h, data: vec![0.0; n] };

        let m = StageMap::from_maps(&edge, &var, None, 3, 3);
        // Top-left cell.
        let tl = m.cell(0, 0);
        assert_eq!(tl.x, StageX::StageLeft);
        assert_eq!(tl.y, StageY::Top);
        assert_eq!(tl.salience, Salience::Primary, "cell stats: {:?}", m.stats_at(0, 0));
    }

    #[test]
    fn from_maps_assigns_depth_bands_with_depth_input() {
        // Depth = 1.0 in the bottom-right cell (foreground), 0.0 elsewhere.
        let w = 9; let h = 9; let n = (w * h) as usize;
        let edge = EdgeMap { width: w, height: h, data: vec![0.0; n] };
        let var  = VarianceMap { width: w, height: h, data: vec![0.0; n] };
        let mut depth_data = vec![0.0_f32; n];
        for y in 6..9 {
            for x in 6..9 { depth_data[(y * w + x) as usize] = 1.0; }
        }
        let depth = DepthMap { width: w, height: h, data: depth_data };

        let m = StageMap::from_maps(&edge, &var, Some(&depth), 3, 3);
        assert_eq!(m.cell(2, 2).depth, Depth::Foreground);
        assert_eq!(m.cell(2, 2).x, StageX::StageRight);
        assert_eq!(m.cell(2, 2).y, StageY::Bottom);
        // Some cell elsewhere should be background.
        let bg_count = m.cells.iter().filter(|c| c.depth == Depth::Background).count();
        assert!(bg_count > 0, "expected at least one background cell");
    }
}
