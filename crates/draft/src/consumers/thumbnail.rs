//! Auto-thumbnail picker.
//!
//! Given a sequence of frame digests (one per candidate frame), score
//! each on composition quality and pick the best. The score combines
//! balance + thirds + contrast + subject_prominence with weights that
//! match the PRD's intuition (subject prominence wins; thirds beats
//! contrast; busy beats calm only when subject is also strong).
//!
//! For per-AR variants we don't re-score — same frame chosen, different
//! crop. The reframe planner (a sibling consumer) handles the crop
//! selection per AR; this module just hands off the frame index.

use serde::{Deserialize, Serialize};

use colorwave_compose::digest::CompositionalDigest;
use colorwave_compose::frame::AspectRatio;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThumbnailScoreWeights {
    pub balance:            f32,
    pub thirds:             f32,
    pub contrast:           f32,
    pub headroom:           f32,
    pub subject_prominence: f32,
    /// Penalty per unit of busyness. Negative weight: busy frames
    /// generally make worse thumbnails because the subject competes
    /// with surroundings.
    pub busyness_penalty:   f32,
}

impl Default for ThumbnailScoreWeights {
    fn default() -> Self {
        // Calibrated starting point. The PRD acknowledges these are
        // tuned against the seed corpus; consumers can override.
        Self {
            balance:            1.0,
            thirds:             1.5,
            contrast:           1.0,
            headroom:           0.5,
            subject_prominence: 2.0,
            busyness_penalty:   0.6,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThumbnailCandidate {
    pub frame_index: u32,
    pub score:       f32,
    pub digest:      CompositionalDigest,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VslThumbnailFrame {
    pub frame_index: u32,
    /// LAION aesthetic score when VSL ran the aesthetic head. Expected
    /// range is roughly 1..10; values outside are clamped.
    #[serde(default)]
    pub aesthetic_score: Option<f32>,
    /// Saliency peak strength from VSL's saliency head, normalized 0..1.
    #[serde(default)]
    pub saliency_strength: Option<f32>,
    /// Confidence of the primary subject object selected by VSL.
    #[serde(default)]
    pub primary_subject_confidence: Option<f32>,
    /// Primary subject bbox area as a normalized frame fraction. Useful
    /// for rejecting tiny subjects without hard-coding object classes.
    #[serde(default)]
    pub primary_subject_area: Option<f32>,
    /// Penalty for visible overlay/OCR text competing with the thumbnail.
    #[serde(default)]
    pub text_overlay_penalty: Option<f32>,
    /// Optical-flow magnitude. High motion blur / fast pans tend to make
    /// weaker thumbnails even when a subject is present.
    #[serde(default)]
    pub motion_magnitude: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VslThumbnailWeights {
    pub aesthetic:          f32,
    pub saliency:           f32,
    pub primary_confidence: f32,
    pub primary_area:       f32,
    pub text_penalty:       f32,
    pub motion_penalty:     f32,
}

impl Default for VslThumbnailWeights {
    fn default() -> Self {
        Self {
            aesthetic:          1.25,
            saliency:           1.0,
            primary_confidence: 1.75,
            primary_area:       0.75,
            text_penalty:       1.25,
            motion_penalty:     0.35,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ThumbnailError {
    #[error("no candidate frames supplied")]
    NoCandidates,
}

/// Score a single digest under the given weights.
pub fn score_digest(d: &CompositionalDigest, w: &ThumbnailScoreWeights) -> f32 {
    let s = &d.scores;
    s.balance            * w.balance
  + s.thirds             * w.thirds
  + s.contrast           * w.contrast
  + s.headroom           * w.headroom
  + s.subject_prominence * w.subject_prominence
  - s.busyness           * w.busyness_penalty
}

/// Rank candidate frames in score-descending order. Stable for ties:
/// earlier `frame_index` wins so the picker is deterministic.
pub fn ranked_thumbnail_candidates(
    digests:  &[CompositionalDigest],
    weights:  &ThumbnailScoreWeights,
) -> Vec<ThumbnailCandidate> {
    let mut out: Vec<ThumbnailCandidate> = digests.iter().enumerate().map(|(i, d)| {
        ThumbnailCandidate {
            frame_index: i as u32,
            score: score_digest(d, weights),
            digest: d.clone(),
        }
    }).collect();
    out.sort_by(|a, b| {
        b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal)
            .then(a.frame_index.cmp(&b.frame_index))
    });
    out
}

/// Pick the single best thumbnail frame for the supplied digest stream.
pub fn pick_thumbnail(
    digests:  &[CompositionalDigest],
    weights:  &ThumbnailScoreWeights,
) -> Result<ThumbnailCandidate, ThumbnailError> {
    if digests.is_empty() { return Err(ThumbnailError::NoCandidates); }
    Ok(ranked_thumbnail_candidates(digests, weights).into_iter().next().unwrap())
}

/// Rank thumbnails with VSL-derived understanding blended into the
/// existing composition score. This keeps the old digest-only path as
/// the fallback while allowing agents to prefer frames VSL knows have
/// a confident subject, strong saliency, higher aesthetic quality, and
/// less competing OCR/overlay text.
pub fn ranked_thumbnail_candidates_with_vsl(
    digests:      &[CompositionalDigest],
    frames:       &[VslThumbnailFrame],
    weights:      &ThumbnailScoreWeights,
    vsl_weights:  &VslThumbnailWeights,
) -> Vec<ThumbnailCandidate> {
    let by_frame: std::collections::HashMap<u32, &VslThumbnailFrame> =
        frames.iter().map(|f| (f.frame_index, f)).collect();
    let mut out: Vec<ThumbnailCandidate> = digests.iter().enumerate().map(|(i, d)| {
        let frame_index = i as u32;
        let vsl_score = by_frame
            .get(&frame_index)
            .map(|f| score_vsl_frame(f, vsl_weights))
            .unwrap_or(0.0);
        ThumbnailCandidate {
            frame_index,
            score: score_digest(d, weights) + vsl_score,
            digest: d.clone(),
        }
    }).collect();
    out.sort_by(|a, b| {
        b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal)
            .then(a.frame_index.cmp(&b.frame_index))
    });
    out
}

pub fn pick_thumbnail_with_vsl(
    digests:      &[CompositionalDigest],
    frames:       &[VslThumbnailFrame],
    weights:      &ThumbnailScoreWeights,
    vsl_weights:  &VslThumbnailWeights,
) -> Result<ThumbnailCandidate, ThumbnailError> {
    if digests.is_empty() { return Err(ThumbnailError::NoCandidates); }
    Ok(ranked_thumbnail_candidates_with_vsl(digests, frames, weights, vsl_weights)
        .into_iter()
        .next()
        .unwrap())
}

pub fn score_vsl_frame(f: &VslThumbnailFrame, w: &VslThumbnailWeights) -> f32 {
    let aesthetic = f.aesthetic_score
        .map(|v| ((v - 1.0) / 9.0).clamp(0.0, 1.0))
        .unwrap_or(0.0);
    let saliency = f.saliency_strength.unwrap_or(0.0).clamp(0.0, 1.0);
    let primary_confidence = f.primary_subject_confidence.unwrap_or(0.0).clamp(0.0, 1.0);
    let primary_area = f.primary_subject_area.unwrap_or(0.0).clamp(0.0, 1.0);
    let text_penalty = f.text_overlay_penalty.unwrap_or(0.0).clamp(0.0, 1.0);
    let motion_penalty = f.motion_magnitude
        .map(|m| (m / 32.0).clamp(0.0, 1.0))
        .unwrap_or(0.0);

    aesthetic * w.aesthetic
  + saliency * w.saliency
  + primary_confidence * w.primary_confidence
  + primary_area * w.primary_area
  - text_penalty * w.text_penalty
  - motion_penalty * w.motion_penalty
}

/// Build per-AR variants from a chosen thumbnail. The frame index is
/// the same for every AR — only the crop changes — so the consumer
/// emits one record per canonical AR and lets the reframe planner /
/// renderer handle the crop.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ThumbnailVariant {
    pub ar:          AspectRatio,
    pub frame_index: u32,
    /// Subject's normalised position carried through so the renderer
    /// centres on it.
    pub subject_norm: (f32, f32),
}

pub fn thumbnail_variants_for_canonical_ars(
    chosen:       &ThumbnailCandidate,
    subject_norm: (f32, f32),
) -> [ThumbnailVariant; 4] {
    [
        ThumbnailVariant { ar: AspectRatio::R16x9, frame_index: chosen.frame_index, subject_norm },
        ThumbnailVariant { ar: AspectRatio::R9x16, frame_index: chosen.frame_index, subject_norm },
        ThumbnailVariant { ar: AspectRatio::R1x1,  frame_index: chosen.frame_index, subject_norm },
        ThumbnailVariant { ar: AspectRatio::R4x5,  frame_index: chosen.frame_index, subject_norm },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use colorwave_compose::digest::{CompositionScores, DigestSource, ENGINE_VERSION};
    use colorwave_compose::stage::StageMap;

    fn digest(scores: CompositionScores) -> CompositionalDigest {
        CompositionalDigest {
            width: 16, height: 9, ar: AspectRatio::R16x9,
            stage: StageMap::empty(3, 3),
            scores,
            transitions: Vec::new(),
            suggested_halo: None,
            source: DigestSource::Pixels,
            engine_version: ENGINE_VERSION,
        }
    }
    fn s(b: f32, t: f32, c: f32, busy: f32, head: f32, subj: f32) -> CompositionScores {
        CompositionScores {
            balance: b, thirds: t, contrast: c,
            busyness: busy, headroom: head, subject_prominence: subj,
        }
    }

    #[test]
    fn picks_frame_with_highest_subject_prominence() {
        // Three candidates; only the second has a strong subject.
        let frames = vec![
            digest(s(0.5, 0.5, 0.5, 0.5, 0.5, 0.10)),
            digest(s(0.5, 0.5, 0.5, 0.5, 0.5, 0.95)),
            digest(s(0.5, 0.5, 0.5, 0.5, 0.5, 0.30)),
        ];
        let chosen = pick_thumbnail(&frames, &ThumbnailScoreWeights::default()).unwrap();
        assert_eq!(chosen.frame_index, 1);
    }

    #[test]
    fn busyness_penalises_score() {
        // Two candidates identical except busyness — the calmer one wins.
        let calm = digest(s(0.5, 0.5, 0.5, 0.0, 0.5, 0.5));
        let busy = digest(s(0.5, 0.5, 0.5, 0.9, 0.5, 0.5));
        assert!(score_digest(&calm, &ThumbnailScoreWeights::default())
              > score_digest(&busy, &ThumbnailScoreWeights::default()));
    }

    #[test]
    fn tie_breaks_to_earlier_frame_index() {
        // Two identical digests at indices 0 and 1 — earlier wins.
        let frames = vec![
            digest(s(0.5, 0.5, 0.5, 0.5, 0.5, 0.5)),
            digest(s(0.5, 0.5, 0.5, 0.5, 0.5, 0.5)),
        ];
        let chosen = pick_thumbnail(&frames, &ThumbnailScoreWeights::default()).unwrap();
        assert_eq!(chosen.frame_index, 0);
    }

    #[test]
    fn empty_input_errors() {
        let r = pick_thumbnail(&[], &ThumbnailScoreWeights::default());
        assert!(matches!(r, Err(ThumbnailError::NoCandidates)));
    }

    #[test]
    fn ranked_returns_score_descending() {
        let frames = vec![
            digest(s(0.0, 0.0, 0.0, 0.0, 0.0, 0.0)),
            digest(s(1.0, 1.0, 1.0, 0.0, 1.0, 1.0)),
            digest(s(0.5, 0.5, 0.5, 0.0, 0.5, 0.5)),
        ];
        let ranked = ranked_thumbnail_candidates(&frames, &ThumbnailScoreWeights::default());
        assert_eq!(ranked[0].frame_index, 1);
        assert_eq!(ranked[1].frame_index, 2);
        assert_eq!(ranked[2].frame_index, 0);
    }

    #[test]
    fn vsl_understanding_can_override_weak_digest_proxy() {
        let frames = vec![
            digest(s(0.8, 0.7, 0.9, 0.0, 0.7, 0.25)),
            digest(s(0.3, 0.3, 0.3, 0.0, 0.3, 0.35)),
            digest(s(0.4, 0.4, 0.4, 0.0, 0.4, 0.45)),
        ];
        let digest_only = pick_thumbnail(&frames, &ThumbnailScoreWeights::default()).unwrap();
        assert_eq!(digest_only.frame_index, 0);

        let vsl = vec![
            VslThumbnailFrame {
                frame_index: 0,
                aesthetic_score: Some(4.0),
                saliency_strength: Some(0.2),
                primary_subject_confidence: Some(0.2),
                primary_subject_area: Some(0.05),
                text_overlay_penalty: Some(0.7),
                motion_magnitude: Some(24.0),
            },
            VslThumbnailFrame {
                frame_index: 2,
                aesthetic_score: Some(8.5),
                saliency_strength: Some(0.9),
                primary_subject_confidence: Some(0.94),
                primary_subject_area: Some(0.22),
                text_overlay_penalty: Some(0.0),
                motion_magnitude: Some(3.0),
            },
        ];
        let with_vsl = pick_thumbnail_with_vsl(
            &frames,
            &vsl,
            &ThumbnailScoreWeights::default(),
            &VslThumbnailWeights::default(),
        ).unwrap();
        assert_eq!(with_vsl.frame_index, 2);
    }

    #[test]
    fn variants_emit_one_per_canonical_ar() {
        let frames = vec![digest(s(0.5, 0.5, 0.5, 0.0, 0.5, 0.7))];
        let chosen = pick_thumbnail(&frames, &ThumbnailScoreWeights::default()).unwrap();
        let variants = thumbnail_variants_for_canonical_ars(&chosen, (0.4, 0.5));
        let ars: Vec<AspectRatio> = variants.iter().map(|v| v.ar).collect();
        assert!(ars.contains(&AspectRatio::R16x9));
        assert!(ars.contains(&AspectRatio::R9x16));
        assert!(ars.contains(&AspectRatio::R1x1));
        assert!(ars.contains(&AspectRatio::R4x5));
        // Same frame_index in all variants — re-scoring not required.
        for v in &variants {
            assert_eq!(v.frame_index, chosen.frame_index);
            assert_eq!(v.subject_norm, (0.4, 0.5));
        }
    }

    #[test]
    fn weights_round_trip_through_json() {
        let w = ThumbnailScoreWeights::default();
        let s = serde_json::to_string(&w).unwrap();
        let back: ThumbnailScoreWeights = serde_json::from_str(&s).unwrap();
        assert!((back.subject_prominence - w.subject_prominence).abs() < 1e-6);
    }

    #[test]
    fn random_baseline_loses_to_score_pick_on_synthetic_corpus() {
        // PRD acceptance: auto-pick beats random-frame baseline on a
        // hand-rated set. Without the seed corpus, simulate the same
        // shape: a synthetic 10-frame "clip" where one frame is
        // structurally great (high subject + thirds + contrast) and
        // the rest are middling. The score-pick should land the
        // great frame; a random pick has a 1-in-10 chance.
        let mut frames = Vec::new();
        for _ in 0..9 {
            frames.push(digest(s(0.5, 0.4, 0.3, 0.5, 0.5, 0.3)));
        }
        let great = digest(s(0.85, 0.9, 0.8, 0.1, 0.9, 0.9));
        frames.insert(5, great);
        let chosen = pick_thumbnail(&frames, &ThumbnailScoreWeights::default()).unwrap();
        assert_eq!(chosen.frame_index, 5);
    }
}
