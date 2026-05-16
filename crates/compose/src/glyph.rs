//! Glyph rasterisation + perimeter sampling.
//!
//! The edge-contrast / halo path needs to evaluate readability *at the
//! glyph perimeter*, not at the text bounding box. A glyph's "outline"
//! is what reads — bbox-mean contrast hides the case where 90% of the
//! bbox is clear and 10% is illegible.
//!
//! The rasteriser is `ab_glyph` (pure Rust, no system-font dependency:
//! the caller hands in font bytes). Tests can also build masks
//! programmatically via `GlyphMask::from_pixels` to exercise the
//! perimeter math without spinning up a font.

use ab_glyph::{Font, FontRef, PxScale, ScaleFont};

/// A binary mask of inked glyph pixels. Origin is top-left at
/// `(origin_x, origin_y)` in frame coordinates.
#[derive(Debug, Clone)]
pub struct GlyphMask {
    pub origin_x: i32,
    pub origin_y: i32,
    pub width:    u32,
    pub height:   u32,
    /// One byte per pixel: 0 = empty; nonzero = inked. (We keep this as
    /// `u8` rather than `bool` so callers can build masks directly from
    /// rasteriser coverage values without re-thresholding.)
    pub pixels:   Vec<u8>,
}

impl GlyphMask {
    /// Build a mask from a function that decides whether each pixel is
    /// inked. Useful for tests + synthetic fixtures.
    pub fn from_predicate(
        origin_x: i32, origin_y: i32, width: u32, height: u32,
        f: impl Fn(u32, u32) -> bool,
    ) -> Self {
        let n = (width * height) as usize;
        let mut pixels = Vec::with_capacity(n);
        for y in 0..height {
            for x in 0..width {
                pixels.push(if f(x, y) { 255 } else { 0 });
            }
        }
        Self { origin_x, origin_y, width, height, pixels }
    }

    /// Rasterise `text` at `scale_px` from a TTF/OTF font byte slice,
    /// laid out left-to-right with no kerning beyond ab_glyph's default.
    /// `(origin_x, origin_y)` places the rasterised text in frame
    /// coordinates; the mask covers the bounding box of the text run.
    pub fn rasterise_text(
        font_bytes: &[u8],
        text: &str,
        scale_px: f32,
        origin_x: i32,
        origin_y: i32,
    ) -> anyhow::Result<Self> {
        let font = FontRef::try_from_slice(font_bytes)
            .map_err(|e| anyhow::anyhow!("font parse failed: {e}"))?;
        let scale = PxScale::from(scale_px);
        let scaled = font.as_scaled(scale);

        // Two-pass layout: first measure to size the mask, then draw.
        let mut x_cursor = 0.0_f32;
        let mut min_x =  f32::INFINITY;
        let mut min_y =  f32::INFINITY;
        let mut max_x = -f32::INFINITY;
        let mut max_y = -f32::INFINITY;

        struct LaidGlyph { glyph: ab_glyph::Glyph }
        let mut laid: Vec<LaidGlyph> = Vec::with_capacity(text.len());

        for ch in text.chars() {
            let id = scaled.glyph_id(ch);
            let advance = scaled.h_advance(id);
            let glyph = id.with_scale_and_position(scale, ab_glyph::point(x_cursor, scaled.ascent()));
            if let Some(o) = scaled.outline_glyph(glyph.clone()) {
                let bb = o.px_bounds();
                min_x = min_x.min(bb.min.x);
                min_y = min_y.min(bb.min.y);
                max_x = max_x.max(bb.max.x);
                max_y = max_y.max(bb.max.y);
            }
            laid.push(LaidGlyph { glyph });
            x_cursor += advance;
        }

        if !min_x.is_finite() {
            // No drawable glyphs (whitespace only or empty string).
            return Ok(Self { origin_x, origin_y, width: 0, height: 0, pixels: Vec::new() });
        }

        let pad = 1; // 1-px guard around glyph extents
        let w = ((max_x - min_x).ceil() as i32 + 2 * pad).max(1) as u32;
        let h = ((max_y - min_y).ceil() as i32 + 2 * pad).max(1) as u32;
        let mut pixels = vec![0u8; (w * h) as usize];

        let mask_x0 = min_x.floor() as i32 - pad;
        let mask_y0 = min_y.floor() as i32 - pad;

        for lg in &laid {
            if let Some(outlined) = scaled.outline_glyph(lg.glyph.clone()) {
                let bb = outlined.px_bounds();
                let bx0 = bb.min.x.floor() as i32;
                let by0 = bb.min.y.floor() as i32;
                outlined.draw(|gx, gy, cov| {
                    let px = gx as i32 + bx0 - mask_x0;
                    let py = gy as i32 + by0 - mask_y0;
                    if px < 0 || py < 0 || (px as u32) >= w || (py as u32) >= h { return; }
                    let idx = (py as u32 * w + px as u32) as usize;
                    let v = (cov * 255.0).round().clamp(0.0, 255.0) as u8;
                    if v > pixels[idx] { pixels[idx] = v; }
                });
            }
        }

        Ok(Self {
            origin_x: origin_x + mask_x0,
            origin_y: origin_y + mask_y0,
            width:  w,
            height: h,
            pixels,
        })
    }

    /// Return the perimeter sample positions in *frame* coordinates.
    /// A perimeter pixel is an inked pixel with at least one non-inked
    /// 4-neighbour (or sitting on the mask border, which we treat as
    /// adjacency to "outside").
    pub fn perimeter_samples(&self) -> Vec<(i32, i32)> {
        let mut out = Vec::new();
        let w = self.width as i32;
        let h = self.height as i32;
        for y in 0..h {
            for x in 0..w {
                let idx = (y * w + x) as usize;
                if self.pixels[idx] == 0 { continue; }
                let inked = |xx: i32, yy: i32| -> bool {
                    if xx < 0 || yy < 0 || xx >= w || yy >= h { return false; }
                    self.pixels[(yy * w + xx) as usize] != 0
                };
                let surrounded = inked(x-1, y) && inked(x+1, y) && inked(x, y-1) && inked(x, y+1);
                if !surrounded {
                    out.push((self.origin_x + x, self.origin_y + y));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_predicate_simple_box() {
        // 5×5 mask with the 3×3 centre inked.
        let m = GlyphMask::from_predicate(10, 20, 5, 5, |x, y| {
            x >= 1 && x <= 3 && y >= 1 && y <= 3
        });
        // 9 inked pixels.
        let inked = m.pixels.iter().filter(|&&v| v != 0).count();
        assert_eq!(inked, 9);
        // Origin offset preserved.
        assert_eq!(m.origin_x, 10);
        assert_eq!(m.origin_y, 20);
    }

    #[test]
    fn perimeter_samples_box_outline() {
        // 3×3 inked block fully surrounded by empty pixels — perimeter
        // is the 8 outer cells (corners + edges) of the block. The
        // single centre cell has all 4-neighbours inked → not perimeter.
        let m = GlyphMask::from_predicate(0, 0, 5, 5, |x, y| {
            x >= 1 && x <= 3 && y >= 1 && y <= 3
        });
        let p = m.perimeter_samples();
        assert_eq!(p.len(), 8);
        // The centre pixel (2, 2) must NOT be in the perimeter.
        assert!(!p.iter().any(|&(x, y)| x == 2 && y == 2));
    }

    #[test]
    fn perimeter_includes_mask_edge_pixels() {
        // Every pixel inked → border counts as "outside", so all border
        // pixels are perimeter. 5×5 → 16 border cells.
        let m = GlyphMask::from_predicate(0, 0, 5, 5, |_, _| true);
        let p = m.perimeter_samples();
        assert_eq!(p.len(), 16);
    }

    #[test]
    fn perimeter_origin_offset_passes_through() {
        // 3×3 inked block with non-zero origin.
        let m = GlyphMask::from_predicate(100, 200, 3, 3, |_, _| true);
        let p = m.perimeter_samples();
        // 8 perimeter cells; all should be offset from the origin.
        for (x, y) in &p {
            assert!(*x >= 100 && *x <= 102);
            assert!(*y >= 200 && *y <= 202);
        }
    }
}
