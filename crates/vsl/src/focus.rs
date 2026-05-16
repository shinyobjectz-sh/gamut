//! Focus / sharpness map.
//!
//! Per-frame: divide the image into an N×N grid; compute the variance of
//! the Laplacian filter response inside each cell. High variance = sharp
//! edges = in focus. Low variance = blur. The result is a normalized
//! heatmap the planner can use as a "where is the focal subject?"
//! signal — useful when face / body heads miss but something in the
//! frame is clearly in focus (product shots, animal close-ups, etc.).
//!
//! No ML, no external deps. Runs in ~1–3 ms on a 512×512 RGB buffer.

const KERNEL_LAP: [i32; 9] = [
    0,  1, 0,
    1, -4, 1,
    0,  1, 0,
];

/// Compute an N×N focus map from a tightly-packed RGB24 buffer.
/// Returns variance values normalized to [0, 1] in row-major order
/// (cell (r, c) at index r*grid + c).
pub fn compute_focus_map(rgb: &[u8], width: u32, height: u32, grid: usize) -> Vec<f32> {
    let w = width as usize;
    let h = height as usize;
    if rgb.len() != w * h * 3 || grid == 0 {
        return vec![0.0; grid * grid];
    }

    // Grayscale via luma weights (Rec. 601). Integer math; cheap.
    let mut gray = vec![0i32; w * h];
    for i in 0..w * h {
        let r = rgb[i * 3]     as i32;
        let g = rgb[i * 3 + 1] as i32;
        let b = rgb[i * 3 + 2] as i32;
        gray[i] = (299 * r + 587 * g + 114 * b) / 1000;
    }

    // 3×3 Laplacian. Skip the 1-pixel border — those cells slightly
    // under-weight the very edges of the frame, which is fine.
    let mut lap = vec![0i32; w * h];
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let i = y * w + x;
            let mut acc = 0i32;
            for ky in 0..3 {
                for kx in 0..3 {
                    let g = gray[(y + ky - 1) * w + (x + kx - 1)];
                    acc += g * KERNEL_LAP[ky * 3 + kx];
                }
            }
            lap[i] = acc;
        }
    }

    // Per-cell variance. Welford-style would be more numerically stable;
    // for our integer Laplacian values (range ~ ±1000) the naive sum-of-
    // squares formulation is plenty.
    let mut cells = vec![0f32; grid * grid];
    let mut max = 0f32;
    for cy in 0..grid {
        for cx in 0..grid {
            let x0 = cx * w / grid;
            let x1 = ((cx + 1) * w / grid).max(x0 + 1);
            let y0 = cy * h / grid;
            let y1 = ((cy + 1) * h / grid).max(y0 + 1);

            let mut sum = 0f64;
            let mut sum_sq = 0f64;
            let mut n = 0u32;
            for y in y0..y1 {
                for x in x0..x1 {
                    let v = lap[y * w + x] as f64;
                    sum += v;
                    sum_sq += v * v;
                    n += 1;
                }
            }
            let mean = sum / n as f64;
            let var = (sum_sq / n as f64 - mean * mean).max(0.0) as f32;
            cells[cy * grid + cx] = var;
            if var > max { max = var; }
        }
    }

    // Normalize. If max is ~0 (totally flat frame), leave zeros.
    if max > 0.0 {
        for v in cells.iter_mut() { *v /= max; }
    }
    cells
}
