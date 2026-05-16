//! `CompositionalDigest` — the typed answer to "what's in this frame, and
//! what could you do with it." Built either from pixels (P3.1) or from a
//! scene graph (P3.6); both paths are required to round-trip-match
//! within 5% on every composition score.

use serde::{Deserialize, Serialize};

use crate::frame::AspectRatio;
use crate::halo::HaloSpec;
use crate::stage::StageMap;
use crate::transitions::TransitionEvent;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompositionalDigest {
    pub width:     u32,
    pub height:    u32,
    pub ar:        AspectRatio,

    /// Per-cell stage map (the "what's where" answer).
    pub stage:     StageMap,

    /// Frame-level scores, all roughly in [0, 1].
    pub scores:    CompositionScores,

    /// Detected canonical transitions over a clip's worth of digests.
    /// Single-frame digests carry an empty Vec.
    pub transitions: Vec<TransitionEvent>,

    /// Suggested halo for any text overlay placed on this digest.
    /// `None` if the agent hasn't asked yet (placement queries fill this).
    pub suggested_halo: Option<HaloSpec>,

    /// Provenance of this digest. Lets consumers know whether they're
    /// looking at a pixel-derived or scene-graph-derived digest, which
    /// matters for round-trip parity tests.
    pub source: DigestSource,

    /// Engine version. Bump whenever the digest's *shape* changes —
    /// agents key cached results on this.
    pub engine_version: u32,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct CompositionScores {
    pub balance:     f32,
    pub thirds:      f32,
    pub contrast:    f32,
    pub busyness:    f32,
    pub headroom:    f32,
    pub subject_prominence: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum DigestSource {
    Pixels,
    SceneGraph,
}

/// The current engine version. Bumped on shape changes only.
pub const ENGINE_VERSION: u32 = 1;

impl CompositionalDigest {
    /// Build a digest from a single frame plus optional VSL signals
    /// (depth, etc.). The caller is expected to have already downscaled
    /// the frame to the analysis cap; if larger, this fn will *not*
    /// resample — it's the caller's contract.
    ///
    /// Stage-map construction is stubbed here; P3.2 fills it in. This
    /// function exists in P3.1 so the rest of the API surface (query,
    /// halo, AR projection) has something concrete to consume.
    pub fn from_pixels(
        frame: &crate::frame::Frame,
        depth: Option<&crate::frame::DepthMap>,
        ar:    crate::frame::AspectRatio,
    ) -> Self {
        use crate::pixels::{sobel_edge_cpu, local_variance_cpu};
        use crate::query::{balance_score, thirds_score};
        use crate::stage::StageMap;

        // Run the CPU passes. The GPU path is interchangeable; pixel
        // outputs feed into the same downstream code either way.
        let edge = sobel_edge_cpu(frame);
        let var  = local_variance_cpu(frame, 2);

        // Real stage map (P3.2) replaces the empty stub.
        let stage = StageMap::from_maps(&edge, &var, depth, 3, 3);

        // Frame-level aggregations for the remaining scores.
        let mean_edge = edge.data.iter().copied().sum::<f32>() / edge.data.len().max(1) as f32;
        let mean_var  = var.data.iter().copied().sum::<f32>() / var.data.len().max(1) as f32;

        // Headroom: mean variance in the top third (low → headroom good).
        let h = frame.height as usize;
        let w = frame.width as usize;
        let top_third_end = h / 3;
        let mut top_var = 0.0f64;
        let mut top_n = 0u32;
        for y in 0..top_third_end {
            for x in 0..w {
                top_var += var.data[y * w + x] as f64;
                top_n += 1;
            }
        }
        let top_var = if top_n > 0 { (top_var / top_n as f64) as f32 } else { 0.0 };
        let headroom = (1.0 - (top_var * 6.0)).clamp(0.0, 1.0);

        // Subject prominence: contribution of the foreground depth band
        // when depth is available. Without depth, fall back to centre-
        // weighted variance as a crude proxy.
        let subject_prominence = match depth {
            Some(d) => {
                let mut fg = 0.0f64;
                let mut n  = 0u32;
                for v in &d.data {
                    if *v > 0.66 { fg += 1.0; n += 1; }
                }
                if n > 0 { (fg / n as f64) as f32 } else { 0.0 }
            }
            None => mean_var.clamp(0.0, 1.0),
        };

        let scores = CompositionScores {
            balance:            balance_score(&edge),
            thirds:             thirds_score(&edge),
            contrast:           mean_edge.clamp(0.0, 1.0),
            busyness:           mean_var.clamp(0.0, 1.0),
            headroom,
            subject_prominence,
        };

        Self {
            width:  frame.width,
            height: frame.height,
            ar,
            stage,
            scores,
            transitions: Vec::new(),
            suggested_halo: None,
            source: DigestSource::Pixels,
            engine_version: ENGINE_VERSION,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{AspectRatio, Frame};

    #[test]
    fn from_pixels_solid_frame_low_contrast() {
        // 16×16 mid-grey frame: no edges, no variance, no subject.
        let mut rgb = Vec::with_capacity(16 * 16 * 3);
        for _ in 0..(16 * 16) { rgb.extend_from_slice(&[128, 128, 128]); }
        let frame = Frame::new(16, 16, rgb);
        let d = CompositionalDigest::from_pixels(&frame, None, AspectRatio::R16x9);
        assert_eq!(d.engine_version, ENGINE_VERSION);
        assert_eq!(d.source, DigestSource::Pixels);
        assert!(d.scores.contrast < 1e-3, "solid frame should have ~zero contrast");
        assert!(d.scores.busyness < 1e-3, "solid frame should have ~zero busyness");
    }

    #[test]
    fn from_pixels_step_frame_has_contrast() {
        // 16×16 with a vertical step → strong edge response.
        let mut rgb = Vec::with_capacity(16 * 16 * 3);
        for _ in 0..16 {
            for x in 0..16 {
                let v = if x < 8 { 0 } else { 255 };
                rgb.extend_from_slice(&[v, v, v]);
            }
        }
        let frame = Frame::new(16, 16, rgb);
        let d = CompositionalDigest::from_pixels(&frame, None, AspectRatio::R16x9);
        assert!(d.scores.contrast > 0.01, "step frame should have non-trivial contrast, got {}", d.scores.contrast);
    }

    #[test]
    fn from_pixels_serializes_round_trip() {
        let rgb = vec![64; 8 * 8 * 3];
        let frame = Frame::new(8, 8, rgb);
        let d = CompositionalDigest::from_pixels(&frame, None, AspectRatio::R1x1);
        let json = serde_json::to_string(&d).unwrap();
        let back: CompositionalDigest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.engine_version, d.engine_version);
        assert_eq!(back.source, d.source);
        assert_eq!(back.width, d.width);
    }
}
