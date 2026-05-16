//! Optical-flow summary for camera ego-motion estimation.
//!
//! What the planner gets per sampled frame:
//!   - dx, dy:       mean horizontal / vertical motion (source pixels)
//!   - magnitude:    sqrt(dx² + dy²)
//!   - divergence:   positive = camera zooming in (or subject coming
//!                   toward camera); negative = zooming out
//!
//! Why pure-Rust block-matching instead of RAFT/PWCNet ONNX:
//!   - The planner only needs *global* motion stats, not a dense flow
//!     field. A 16×16 block-match grid captures camera pan/tilt/zoom
//!     with one decode + ~5 ms of correlation work per frame.
//!   - RAFT-small (~5 MB ONNX) can be swapped in later if a future
//!     consumer wants dense flow. The interface here stays.
//!
//! Per-frame flow:
//!   1. Sample at the same cadence as DINO (250 ms). Native res down-
//!      sampled to 320×180 for correlation (cheap, pan-stable).
//!   2. For each cell of a 16×16 grid, find the (dx, dy) ∈ [-MAX, MAX]
//!      that minimises sum-of-absolute-differences against the
//!      previous frame's same cell.
//!   3. Drop outlier cells (low-texture regions — variance below a
//!      threshold — give noisy matches), aggregate the rest into the
//!      summary.

use anyhow::Result;

use crate::types::{FlowSummary, FrameIndex};

const FLOW_W: usize = 320;
const FLOW_H: usize = 180;
const GRID:   usize = 16;
const SEARCH: i32   = 12;       // ±12 px search window in 320×180 space
const MIN_VAR: f32  = 8.0;      // SAD-of-self per cell; below this the
                                 // cell is too flat to give a reliable match

pub fn run_flow_native(
    video_path: &str,
    every_ms:   u64,
    frames:     &mut [FrameIndex],
) -> Result<()> {
    let mut sampler = crate::sampler::Sampler::open(video_path, every_ms, None)?;
    let mut prev_gray: Option<Vec<u8>> = None;
    let mut prev_native_w: u32 = 0;
    let mut prev_native_h: u32 = 0;
    let mut sampled = 0u32;
    let mut filled  = 0u32;

    while let Some(s) = sampler.next_frame()? {
        sampled += 1;
        let gray = downsample_to_gray(&s.rgb, s.native_w, s.native_h);

        if let Some(prev) = prev_gray.as_ref() {
            let summary = block_match_summary(prev, &gray);
            // Map [-SEARCH, +SEARCH] (320×180 space) back to native
            // pixels so the consumer sees source-relative motion.
            let scale_x = s.native_w as f32 / FLOW_W as f32;
            let scale_y = s.native_h as f32 / FLOW_H as f32;
            let scaled = FlowSummary {
                dx:         summary.dx * scale_x,
                dy:         summary.dy * scale_y,
                magnitude:  summary.magnitude * (scale_x + scale_y) * 0.5,
                divergence: summary.divergence,
            };
            if let Some(idx) = nearest_frame_idx(frames, s.timestamp_ms) {
                frames[idx].flow = Some(scaled);
                filled += 1;
            }
        }
        prev_gray = Some(gray);
        prev_native_w = s.native_w;
        prev_native_h = s.native_h;
    }
    let _ = (prev_native_w, prev_native_h);    // silence dead-store
    tracing::info!("flow · {sampled} frames sampled · {filled} flow summaries");
    Ok(())
}

// ---------------------------------------------------------------------------
// Block-matching SAD search
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct LocalSum { dx: f32, dy: f32, magnitude: f32, divergence: f32 }

fn block_match_summary(prev: &[u8], curr: &[u8]) -> LocalSum {
    let cell_w = FLOW_W / GRID;
    let cell_h = FLOW_H / GRID;
    let mut dx_sum = 0.0f32;
    let mut dy_sum = 0.0f32;
    let mut div_sum = 0.0f32;
    let mut accepted = 0u32;

    for gy in 0..GRID {
        for gx in 0..GRID {
            let cx = (gx * cell_w + cell_w / 2) as i32;
            let cy = (gy * cell_h + cell_h / 2) as i32;
            // Skip cells too close to the frame edge — search window
            // would clip and bias toward zero motion.
            if cx - SEARCH - cell_w as i32 / 2 < 0 ||
               cy - SEARCH - cell_h as i32 / 2 < 0 ||
               cx + SEARCH + cell_w as i32 / 2 >= FLOW_W as i32 ||
               cy + SEARCH + cell_h as i32 / 2 >= FLOW_H as i32 {
                continue;
            }

            // Reject low-texture cells — flat sky / wall — they match
            // anywhere with similarly low SAD and corrupt the mean.
            if cell_variance(curr, cx as usize, cy as usize, cell_w, cell_h) < MIN_VAR {
                continue;
            }

            let (best_dx, best_dy) = best_match(prev, curr, cx, cy, cell_w, cell_h);
            // Divergence contribution: cell to the right of center
            // moving further right (positive dx where gx > GRID/2) is
            // zoom-in; symmetrically up/down.
            let cx_norm = (gx as f32 + 0.5) / GRID as f32 - 0.5;
            let cy_norm = (gy as f32 + 0.5) / GRID as f32 - 0.5;
            div_sum += cx_norm * best_dx as f32 + cy_norm * best_dy as f32;
            dx_sum += best_dx as f32;
            dy_sum += best_dy as f32;
            accepted += 1;
        }
    }
    if accepted == 0 {
        return LocalSum { dx: 0.0, dy: 0.0, magnitude: 0.0, divergence: 0.0 };
    }
    let n = accepted as f32;
    let dx = dx_sum / n;
    let dy = dy_sum / n;
    LocalSum {
        dx, dy,
        magnitude:  (dx * dx + dy * dy).sqrt(),
        divergence: div_sum / n,
    }
}

fn best_match(prev: &[u8], curr: &[u8], cx: i32, cy: i32, w: usize, h: usize) -> (i32, i32) {
    let half_w = w as i32 / 2;
    let half_h = h as i32 / 2;
    let mut best_sad = u32::MAX;
    let mut best = (0i32, 0i32);
    // Start from (0, 0) so static frames aren't biased by ties at
    // search-edge offsets.
    for dy in -SEARCH..=SEARCH {
        for dx in -SEARCH..=SEARCH {
            let mut sad = 0u32;
            for y in 0..h {
                for x in 0..w {
                    let cur_x = cx - half_w + x as i32;
                    let cur_y = cy - half_h + y as i32;
                    let prev_x = cur_x + dx;
                    let prev_y = cur_y + dy;
                    let a = curr[cur_y as usize * FLOW_W + cur_x as usize] as i32;
                    let b = prev[prev_y as usize * FLOW_W + prev_x as usize] as i32;
                    sad += (a - b).unsigned_abs();
                }
            }
            // Tiny tie-break preference for smaller motion.
            let bias = (dx.abs() + dy.abs()) as u32;
            let sad = sad + bias;
            if sad < best_sad {
                best_sad = sad;
                best = (dx, dy);
            }
        }
    }
    best
}

fn cell_variance(img: &[u8], cx: usize, cy: usize, w: usize, h: usize) -> f32 {
    let half_w = w / 2;
    let half_h = h / 2;
    let mut sum  = 0.0f32;
    let mut sumsq = 0.0f32;
    let mut count = 0u32;
    for y in cy - half_h..cy + half_h {
        for x in cx - half_w..cx + half_w {
            let v = img[y * FLOW_W + x] as f32;
            sum   += v;
            sumsq += v * v;
            count += 1;
        }
    }
    if count == 0 { return 0.0; }
    let mean = sum / count as f32;
    (sumsq / count as f32) - mean * mean
}

// ---------------------------------------------------------------------------
// Decoder helpers
// ---------------------------------------------------------------------------

fn downsample_to_gray(rgb: &[u8], src_w: u32, src_h: u32) -> Vec<u8> {
    let img = image::RgbImage::from_raw(src_w, src_h, rgb.to_vec()).expect("rgb");
    let resized = image::imageops::resize(
        &img, FLOW_W as u32, FLOW_H as u32, image::imageops::FilterType::Triangle,
    );
    // Luma 601: 0.299 R + 0.587 G + 0.114 B.
    let mut out = vec![0u8; FLOW_W * FLOW_H];
    for (i, p) in resized.pixels().enumerate() {
        out[i] = (0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32) as u8;
    }
    out
}

fn nearest_frame_idx(frames: &[FrameIndex], ts_ms: u64) -> Option<usize> {
    let mut best: Option<(usize, u64)> = None;
    for (i, f) in frames.iter().enumerate() {
        let dt = f.timestamp_ms.abs_diff(ts_ms);
        match best {
            Some((_, bd)) if dt >= bd => {}
            _ => best = Some((i, dt)),
        }
    }
    best.map(|(i, _)| i)
}
