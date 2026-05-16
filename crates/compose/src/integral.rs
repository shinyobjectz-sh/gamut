//! Integral images (summed-area tables) for O(1) rectangle queries.
//!
//! Used by `find_empty_rect`, `place_overlay`, the contrast / variance
//! stage-map fills, and the edge-contrast halo solver. One construction,
//! many queries — the whole point of the pipeline is that we touch pixels
//! once and then answer compositional questions analytically.

/// Integral image over an arbitrary `f32` map. Construction is O(W*H);
/// every rectangle sum afterwards is O(1).
#[derive(Debug, Clone)]
pub struct IntegralF32 {
    pub width:  u32,
    pub height: u32,
    /// `(width+1) * (height+1)` table. The +1 row/column is a sentinel of
    /// zeros so corner queries don't need to bounds-check.
    pub data:   Vec<f64>,
}

impl IntegralF32 {
    pub fn from_slice(width: u32, height: u32, src: &[f32]) -> Self {
        debug_assert_eq!(src.len(), (width * height) as usize);
        let w = (width + 1) as usize;
        let h = (height + 1) as usize;
        let mut data = vec![0.0_f64; w * h];
        for y in 0..(height as usize) {
            let mut row_sum = 0.0_f64;
            for x in 0..(width as usize) {
                row_sum += src[y * (width as usize) + x] as f64;
                data[(y + 1) * w + (x + 1)] = data[y * w + (x + 1)] + row_sum;
            }
        }
        Self { width, height, data }
    }

    /// Sum over the half-open rect `[x0, x1) × [y0, y1)`. Out-of-bounds
    /// coords are clamped — a query bigger than the image returns the
    /// full-image sum.
    pub fn rect_sum(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> f64 {
        let x0 = x0.min(self.width)  as usize;
        let y0 = y0.min(self.height) as usize;
        let x1 = x1.min(self.width)  as usize;
        let y1 = y1.min(self.height) as usize;
        if x1 <= x0 || y1 <= y0 {
            return 0.0;
        }
        let w = (self.width + 1) as usize;
        let a = self.data[y1 * w + x1];
        let b = self.data[y0 * w + x1];
        let c = self.data[y1 * w + x0];
        let d = self.data[y0 * w + x0];
        a - b - c + d
    }

    /// Mean over the rect (sum / area). Returns 0 for empty rects.
    pub fn rect_mean(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> f64 {
        let area = ((x1.saturating_sub(x0)) as f64) * ((y1.saturating_sub(y0)) as f64);
        if area == 0.0 { 0.0 } else { self.rect_sum(x0, y0, x1, y1) / area }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_sum_full_image_uniform() {
        let src = vec![1.0_f32; 16];
        let ii = IntegralF32::from_slice(4, 4, &src);
        assert!((ii.rect_sum(0, 0, 4, 4) - 16.0).abs() < 1e-9);
    }

    #[test]
    fn rect_sum_partial_uniform() {
        let src = vec![2.0_f32; 16]; // 4×4 of 2s
        let ii = IntegralF32::from_slice(4, 4, &src);
        // 2×2 sub-rect → 4 cells × 2 = 8
        assert!((ii.rect_sum(1, 1, 3, 3) - 8.0).abs() < 1e-9);
    }

    #[test]
    fn rect_sum_known_values() {
        // 3×2:
        //   1 2 3
        //   4 5 6
        let src: Vec<f32> = vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
        let ii = IntegralF32::from_slice(3, 2, &src);
        assert!((ii.rect_sum(0, 0, 3, 2) - 21.0).abs() < 1e-9);
        // top-left 2×1 = 1+2 = 3
        assert!((ii.rect_sum(0, 0, 2, 1) - 3.0).abs() < 1e-9);
        // bottom-right 2×1 = 5+6 = 11
        assert!((ii.rect_sum(1, 1, 3, 2) - 11.0).abs() < 1e-9);
        // single cell (2,1) = 6
        assert!((ii.rect_sum(2, 1, 3, 2) - 6.0).abs() < 1e-9);
    }

    #[test]
    fn rect_mean() {
        let src: Vec<f32> = (1..=12).map(|v| v as f32).collect();
        let ii = IntegralF32::from_slice(4, 3, &src);
        // full-image mean = 78/12 = 6.5
        assert!((ii.rect_mean(0, 0, 4, 3) - 6.5).abs() < 1e-9);
    }

    #[test]
    fn rect_sum_empty_rect_is_zero() {
        let src = vec![5.0_f32; 9];
        let ii = IntegralF32::from_slice(3, 3, &src);
        assert_eq!(ii.rect_sum(2, 2, 2, 2), 0.0);
        assert_eq!(ii.rect_sum(3, 0, 0, 3), 0.0); // inverted bounds → 0
    }

    #[test]
    fn rect_sum_clamps_out_of_bounds() {
        let src = vec![1.0_f32; 4];
        let ii = IntegralF32::from_slice(2, 2, &src);
        // huge query gets clamped to full-image sum
        assert!((ii.rect_sum(0, 0, 100, 100) - 4.0).abs() < 1e-9);
    }
}
