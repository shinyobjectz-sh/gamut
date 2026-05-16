//! CPU reference implementations of the pixel passes that the GPU
//! shaders mirror. Used as the ground truth for shader tests, and as
//! the production path on machines without a GPU stack (CI minimal
//! images, headless containers — anything compiled without `gpu`).

use crate::frame::{EdgeMap, Frame, VarianceMap};

/// Sobel edge magnitude. Output is `f32` per pixel, normalised so a
/// strong edge ≈ 1.0. Boundary pixels are zeroed (the hot loop only
/// covers interior pixels) — fine for our use case since the digest's
/// stage map is built from interior cells anyway.
pub fn sobel_edge_cpu(frame: &Frame) -> EdgeMap {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let lum = frame.luminance_u8();
    let mut data = vec![0.0_f32; w * h];

    // Normalisation: max possible Sobel magnitude with our 3×3 kernels
    // on luminance ∈ [0,255] is sqrt((4*255)^2 + (4*255)^2) ≈ 1442.5.
    // We divide by that so the output sits in roughly [0,1].
    const NORM: f32 = 1442.5;

    for y in 1..(h.saturating_sub(1)) {
        for x in 1..(w.saturating_sub(1)) {
            let p = |dx: i32, dy: i32| {
                lum[((y as i32 + dy) as usize) * w + ((x as i32 + dx) as usize)] as f32
            };
            // Standard Sobel kernels.
            let gx = -p(-1,-1) -2.0*p(-1,0) -p(-1,1)
                     +p( 1,-1) +2.0*p( 1,0) +p( 1,1);
            let gy = -p(-1,-1) -2.0*p(0,-1) -p(1,-1)
                     +p(-1, 1) +2.0*p(0, 1) +p(1, 1);
            data[y * w + x] = ((gx * gx + gy * gy).sqrt()) / NORM;
        }
    }

    EdgeMap { width: frame.width, height: frame.height, data }
}

/// Local variance over a `radius`-cell neighbourhood. `radius=2` →
/// 5×5 window. Computed via two integral images (mean and mean-of-
/// squares), so cost is O(W*H) regardless of window size.
pub fn local_variance_cpu(frame: &Frame, radius: u32) -> VarianceMap {
    use crate::integral::IntegralF32;

    let w = frame.width as usize;
    let h = frame.height as usize;
    let lum = frame.luminance_u8();

    let mut lum_f = Vec::with_capacity(w * h);
    let mut sq_f  = Vec::with_capacity(w * h);
    for &v in &lum {
        let f = v as f32;
        lum_f.push(f);
        sq_f.push(f * f);
    }

    let ii_mean = IntegralF32::from_slice(frame.width, frame.height, &lum_f);
    let ii_sq   = IntegralF32::from_slice(frame.width, frame.height, &sq_f);

    let mut data = vec![0.0_f32; w * h];
    let r = radius as i32;
    for y in 0..(h as i32) {
        for x in 0..(w as i32) {
            let x0 = (x - r).max(0) as u32;
            let y0 = (y - r).max(0) as u32;
            let x1 = ((x + r + 1).max(0) as u32).min(frame.width);
            let y1 = ((y + r + 1).max(0) as u32).min(frame.height);
            let mean = ii_mean.rect_mean(x0, y0, x1, y1);
            let msq  = ii_sq.rect_mean(x0, y0, x1, y1);
            // Var(X) = E[X^2] - (E[X])^2; clamp to 0 to absorb FP drift.
            // Normalise by 255^2 so output sits roughly in [0,1].
            let var = (msq - mean * mean).max(0.0) / (255.0 * 255.0);
            data[(y as usize) * w + (x as usize)] = var as f32;
        }
    }

    VarianceMap { width: frame.width, height: frame.height, data }
}

/// Bilinear depth upsample to a target (w, h). Source is the 16×16
/// depth grid produced by VSL; targets are the analysis-cap resolution
/// (default 384×216) so depth integrates with the other pixel maps.
pub fn upsample_depth_cpu(
    src_w: u32, src_h: u32, src: &[f32],
    dst_w: u32, dst_h: u32,
) -> Vec<f32> {
    debug_assert_eq!(src.len(), (src_w * src_h) as usize);
    let mut out = vec![0.0_f32; (dst_w * dst_h) as usize];
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return out;
    }
    let sx = (src_w as f32 - 1.0) / (dst_w as f32 - 1.0).max(1.0);
    let sy = (src_h as f32 - 1.0) / (dst_h as f32 - 1.0).max(1.0);
    for y in 0..dst_h {
        let fy = (y as f32) * sy;
        let y0 = fy.floor() as u32;
        let y1 = (y0 + 1).min(src_h - 1);
        let ty = fy - y0 as f32;
        for x in 0..dst_w {
            let fx = (x as f32) * sx;
            let x0 = fx.floor() as u32;
            let x1 = (x0 + 1).min(src_w - 1);
            let tx = fx - x0 as f32;
            let v00 = src[(y0 * src_w + x0) as usize];
            let v01 = src[(y0 * src_w + x1) as usize];
            let v10 = src[(y1 * src_w + x0) as usize];
            let v11 = src[(y1 * src_w + x1) as usize];
            let v0 = v00 * (1.0 - tx) + v01 * tx;
            let v1 = v10 * (1.0 - tx) + v11 * tx;
            out[(y * dst_w + x) as usize] = v0 * (1.0 - ty) + v1 * ty;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: u32, height: u32, rgb: [u8; 3]) -> Frame {
        let mut data = Vec::with_capacity((width * height * 3) as usize);
        for _ in 0..(width * height) { data.extend_from_slice(&rgb); }
        Frame::new(width, height, data)
    }

    #[test]
    fn sobel_zero_on_solid() {
        let f = solid(8, 8, [128, 128, 128]);
        let edge = sobel_edge_cpu(&f);
        // A flat image has no edges.
        for v in &edge.data { assert!(*v < 1e-6); }
    }

    #[test]
    fn sobel_nonzero_on_step() {
        // Vertical edge halfway across.
        let mut data = Vec::new();
        for _ in 0..8 {
            for x in 0..8 {
                let v = if x < 4 { 0 } else { 255 };
                data.extend_from_slice(&[v, v, v]);
            }
        }
        let f = Frame::new(8, 8, data);
        let edge = sobel_edge_cpu(&f);
        // The interior column at x=3 or x=4 must light up; pick a sample.
        let (w, h) = (8, 8);
        let center_idx = (h / 2) * w + 4;
        assert!(edge.data[center_idx as usize] > 0.1, "expected strong edge response, got {}", edge.data[center_idx as usize]);
    }

    #[test]
    fn variance_zero_on_solid() {
        let f = solid(8, 8, [200, 200, 200]);
        let v = local_variance_cpu(&f, 2);
        for x in &v.data { assert!(*x < 1e-6, "variance should be zero on solid frame"); }
    }

    #[test]
    fn upsample_identity_when_same_size() {
        let src: Vec<f32> = (0..16).map(|v| v as f32 / 16.0).collect();
        let out = upsample_depth_cpu(4, 4, &src, 4, 4);
        for (a, b) in src.iter().zip(out.iter()) {
            assert!((a - b).abs() < 1e-6, "upsample at same size should be identity");
        }
    }

    #[test]
    fn upsample_bilinear_midpoint() {
        // 2×1 source [0.0, 1.0] upsampled to 3×1 → [0.0, 0.5, 1.0].
        let src = vec![0.0_f32, 1.0];
        let out = upsample_depth_cpu(2, 1, &src, 3, 1);
        assert!((out[0] - 0.0).abs() < 1e-6);
        assert!((out[1] - 0.5).abs() < 1e-6);
        assert!((out[2] - 1.0).abs() < 1e-6);
    }
}
