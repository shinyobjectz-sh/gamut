//! Edge-contrast scoring + halo solver.
//!
//! Per the PRD: contrast must be evaluated at the *glyph perimeter*,
//! not the bounding box. A halo is the smallest blur+opacity treatment
//! that lifts every perimeter sample above the WCAG threshold.

use serde::{Deserialize, Serialize};

use crate::frame::Frame;
use crate::glyph::GlyphMask;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HaloSpec {
    /// Blur radius in pixels at the analysis cap. Renderers scale to
    /// their target resolution.
    pub blur_radius_px: f32,
    /// Hard cap at 0.6. Anything more becomes obviously a halo.
    pub opacity:        f32,
    /// Fill colour. Almost always near-black or near-white based on the
    /// underlying brightness.
    pub color:          [u8; 3],
    /// Negative offset toward the glyph centre. Positive values pull the
    /// halo *inside* the glyph perimeter (subtle text emboss).
    pub inset:          f32,
}

impl HaloSpec {
    /// Construction-side guardrail mirroring the PRD's risk mitigation:
    /// opacity hard-capped at 0.6.
    pub fn clamp(mut self) -> Self {
        self.opacity = self.opacity.clamp(0.0, 0.6);
        self.blur_radius_px = self.blur_radius_px.max(0.0);
        self
    }
}

/// Standard WCAG 2.x relative luminance from sRGB triplet in [0, 255].
pub fn wcag_relative_luminance(rgb: [u8; 3]) -> f32 {
    fn channel(c: u8) -> f32 {
        let cs = (c as f32) / 255.0;
        if cs <= 0.03928 { cs / 12.92 } else { ((cs + 0.055) / 1.055).powf(2.4) }
    }
    let r = channel(rgb[0]);
    let g = channel(rgb[1]);
    let b = channel(rgb[2]);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// WCAG 2.x contrast ratio between two relative luminances. Output in
/// [1, 21]; ≥ 4.5 is "AA-compliant" for normal text.
pub fn wcag_contrast(l_a: f32, l_b: f32) -> f32 {
    let lighter = l_a.max(l_b);
    let darker  = l_a.min(l_b);
    (lighter + 0.05) / (darker + 0.05)
}

/// Evaluate contrast at every perimeter sample of a glyph mask.
/// Returns one ratio per sample (in declaration order from
/// `perimeter_samples`). Out-of-frame samples count as the worst-
/// case ratio (1.0) — text running off-frame can't be read.
pub fn contrast_at_samples(
    mask:  &GlyphMask,
    frame: &Frame,
    fg:    [u8; 3],
) -> Vec<f32> {
    let l_fg = wcag_relative_luminance(fg);
    let mut out = Vec::new();
    for (x, y) in mask.perimeter_samples() {
        if x < 0 || y < 0 || (x as u32) >= frame.width || (y as u32) >= frame.height {
            out.push(1.0);
            continue;
        }
        let idx = ((y as u32) * frame.width + (x as u32)) as usize * 3;
        let bg = [frame.rgb[idx], frame.rgb[idx + 1], frame.rgb[idx + 2]];
        let l_bg = wcag_relative_luminance(bg);
        out.push(wcag_contrast(l_fg, l_bg));
    }
    out
}

/// Aggregate score: minimum contrast ratio across all samples. The
/// agent should ask for `min_contrast`, not `mean_contrast`, because a
/// single illegible region damns the whole overlay.
pub fn min_contrast(samples: &[f32]) -> f32 {
    samples.iter().copied().fold(f32::INFINITY, f32::min)
}

/// Are *all* perimeter samples above `target`?
pub fn passes_target(samples: &[f32], target: f32) -> bool {
    samples.iter().all(|&v| v >= target)
}

/// Suggest the smallest halo that lifts every perimeter sample above
/// `target_ratio` (default WCAG AA = 4.5). Solver is a coarse-to-fine
/// search over (blur, opacity) where higher blur/opacity → stronger
/// halo. Halo colour picks the opposite-tone of the foreground (black
/// for light text, white for dark text) so the contrast lift is always
/// in the *right direction* against any background.
///
/// The solver simulates the halo's effect on each sample by adding a
/// `halo_color` contribution, mixed with the underlying frame colour
/// at the sample by `opacity`. This is an approximation — the real
/// halo is a Gaussian blur, but for the threshold question (does
/// contrast cross 4.5?) the local-mix approximation is within ~5% of
/// the true rendered result on text overlays at the analysis cap.
pub fn suggest_halo(
    mask:  &GlyphMask,
    frame: &Frame,
    fg:    [u8; 3],
    target_ratio: f32,
) -> Option<HaloSpec> {
    let target_ratio = target_ratio.max(1.0);
    let raw_samples = contrast_at_samples(mask, frame, fg);

    // Already passing? No halo needed.
    if passes_target(&raw_samples, target_ratio) {
        return None;
    }

    // Pick halo colour: opposite tone of foreground. If fg is dark
    // (luminance < 0.5), halo is white; otherwise halo is black.
    let l_fg = wcag_relative_luminance(fg);
    let halo_color: [u8; 3] = if l_fg < 0.5 { [255, 255, 255] } else { [0, 0, 0] };

    // Coarse-to-fine search. Blur in {2, 4, 6, 8, 10, 12} px;
    // opacity in {0.15, 0.3, 0.45, 0.6}. Smaller is better — return
    // the first (blur, opacity) that lifts every sample to target.
    let blurs   = [2.0_f32, 4.0, 6.0, 8.0, 10.0, 12.0];
    let opacits = [0.15_f32, 0.3, 0.45, 0.6];

    for &op in &opacits {
        for &blur in &blurs {
            if simulated_passes(&raw_samples, mask, frame, fg, halo_color, op, blur, target_ratio) {
                return Some(HaloSpec {
                    blur_radius_px: blur,
                    opacity:        op,
                    color:          halo_color,
                    inset:          0.0,
                }.clamp());
            }
        }
    }

    // Even at the strongest setting the worst sample doesn't pass;
    // surface the best-effort halo (cap-clamped) so the agent can make
    // a tradeoff decision rather than getting nothing back.
    Some(HaloSpec {
        blur_radius_px: 12.0,
        opacity:        0.6,
        color:          halo_color,
        inset:          0.0,
    }.clamp())
}

/// Simulate whether a (blur, opacity) halo of `halo_color` lifts every
/// perimeter sample above `target`. The model mixes the halo colour
/// with the frame colour at the sample by `opacity`, then re-evaluates
/// contrast against the foreground.
///
/// The blur radius isn't modelled directly — its effect is to soften
/// the colour the sample sees from the surrounding region. We model
/// that by averaging a `(2*blur+1)`-radius neighbourhood of the frame
/// before the mix.
fn simulated_passes(
    _raw_samples: &[f32],
    mask:  &GlyphMask,
    frame: &Frame,
    fg:    [u8; 3],
    halo_color: [u8; 3],
    opacity: f32,
    blur:    f32,
    target:  f32,
) -> bool {
    let l_fg = wcag_relative_luminance(fg);
    let r = blur.round().max(1.0) as i32;
    let w = frame.width  as i32;
    let h = frame.height as i32;

    for (sx, sy) in mask.perimeter_samples() {
        // Average the (2r+1)^2 neighbourhood around the sample as the
        // proxy for the blurred underlying frame.
        let mut sum = [0i64; 3];
        let mut n   = 0i64;
        for dy in -r..=r {
            let yy = sy + dy;
            if yy < 0 || yy >= h { continue; }
            for dx in -r..=r {
                let xx = sx + dx;
                if xx < 0 || xx >= w { continue; }
                let idx = ((yy as u32) * frame.width + (xx as u32)) as usize * 3;
                sum[0] += frame.rgb[idx]     as i64;
                sum[1] += frame.rgb[idx + 1] as i64;
                sum[2] += frame.rgb[idx + 2] as i64;
                n += 1;
            }
        }
        if n == 0 { return false; }
        let blurred = [
            (sum[0] / n) as u8,
            (sum[1] / n) as u8,
            (sum[2] / n) as u8,
        ];
        // Mix halo over blurred bg by opacity.
        let mix = |c_bg: u8, c_h: u8| -> u8 {
            let bg = c_bg as f32;
            let hc = c_h  as f32;
            (bg * (1.0 - opacity) + hc * opacity).round().clamp(0.0, 255.0) as u8
        };
        let mixed = [
            mix(blurred[0], halo_color[0]),
            mix(blurred[1], halo_color[1]),
            mix(blurred[2], halo_color[2]),
        ];
        let l_mixed = wcag_relative_luminance(mixed);
        if wcag_contrast(l_fg, l_mixed) < target { return false; }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Frame;
    use crate::glyph::GlyphMask;

    fn solid(width: u32, height: u32, rgb: [u8; 3]) -> Frame {
        let mut data = Vec::with_capacity((width * height * 3) as usize);
        for _ in 0..(width * height) { data.extend_from_slice(&rgb); }
        Frame::new(width, height, data)
    }

    #[test]
    fn opacity_clamps_at_0_6() {
        let h = HaloSpec { blur_radius_px: 4.0, opacity: 0.95, color: [0,0,0], inset: 0.0 }.clamp();
        assert!((h.opacity - 0.6).abs() < 1e-6);
    }

    #[test]
    fn blur_clamps_non_negative() {
        let h = HaloSpec { blur_radius_px: -3.0, opacity: 0.4, color: [0,0,0], inset: 0.0 }.clamp();
        assert!(h.blur_radius_px >= 0.0);
    }

    #[test]
    fn wcag_known_pairs() {
        // Black on white — the textbook 21:1.
        let l_w = wcag_relative_luminance([255, 255, 255]);
        let l_b = wcag_relative_luminance([0, 0, 0]);
        let r = wcag_contrast(l_w, l_b);
        assert!((r - 21.0).abs() < 0.05, "expected ~21:1, got {r}");
    }

    #[test]
    fn wcag_same_colour_is_one() {
        let l = wcag_relative_luminance([128, 128, 128]);
        assert!((wcag_contrast(l, l) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn no_halo_when_already_legible() {
        // White text on black background — already 21:1, no halo needed.
        let frame = solid(20, 20, [0, 0, 0]);
        let mask = GlyphMask::from_predicate(5, 5, 5, 5, |x, y| (x == 2) || (y == 2));
        let halo = suggest_halo(&mask, &frame, [255, 255, 255], 4.5);
        assert!(halo.is_none(), "should not propose a halo when contrast already passes");
    }

    #[test]
    fn halo_when_marginal_contrast() {
        // Light grey text on slightly lighter grey bg — fails AA.
        let frame = solid(20, 20, [180, 180, 180]);
        let mask = GlyphMask::from_predicate(5, 5, 5, 5, |x, y| (x == 2) || (y == 2));
        let halo = suggest_halo(&mask, &frame, [200, 200, 200], 4.5)
            .expect("expected a halo for marginal contrast");
        assert!(halo.opacity > 0.0);
        assert!(halo.opacity <= 0.6, "opacity must respect cap, got {}", halo.opacity);
        assert!(halo.blur_radius_px > 0.0);
        // Foreground is light → halo should be black.
        assert_eq!(halo.color, [0, 0, 0]);
    }

    #[test]
    fn min_contrast_picks_worst_sample() {
        let s = [10.0, 4.5, 8.0, 2.1];
        assert!((min_contrast(&s) - 2.1).abs() < 1e-6);
    }

    #[test]
    fn passes_target_strict() {
        assert!(passes_target(&[4.5, 5.0, 4.6], 4.5));
        assert!(!passes_target(&[4.5, 4.49, 4.6], 4.5));
    }
}
