//! Canonical transitions — detector, generator templates, and the
//! types they trade in.
//!
//! Detection runs over a *sequence* of digests rather than a single
//! frame. The detector classifies each frame-pair (and small windows)
//! into one of the 8 canonical kinds. Where richer signals are needed
//! (optical flow for whip-pan + cut-on-action; audio energy for J-cut
//! / L-cut), the detector accepts those as `Option`-typed parallel
//! tracks — absent inputs gate off the detectors that need them rather
//! than silently mis-firing.
//!
//! Generator templates are the inverse: given a kind, return a typed
//! description an agent can emit when authoring a draft.

use serde::{Deserialize, Serialize};

use crate::digest::CompositionalDigest;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum Transition {
    HardCut,
    CutOnAction,
    MatchCut,
    Dissolve,
    JCut,
    LCut,
    Hold,
    WhipPan,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TransitionEvent {
    pub kind:    Transition,
    /// Time of the event, in seconds from the clip start.
    pub at_sec:  f32,
    /// Detector confidence in [0, 1].
    pub confidence: f32,
    /// Frame indices that bracket the event (inclusive). For a hard
    /// cut these are consecutive; for a dissolve they bracket the
    /// blend window.
    pub frame_a: u32,
    pub frame_b: u32,
}

/// Inputs to the detector. The digest stream is mandatory; flow and
/// audio are optional — detectors that need them gate off when absent.
pub struct DetectorInputs<'a> {
    pub fps:        f32,
    pub digests:    &'a [CompositionalDigest],
    /// Optional per-frame optical-flow magnitude (mean over the frame).
    /// Required for whip-pan + cut-on-action.
    pub flow_mag:   Option<&'a [f32]>,
    /// Optional per-frame audio RMS energy. Required for J-cut / L-cut.
    pub audio_rms:  Option<&'a [f32]>,
}

/// Detector configuration. All thresholds are tunable from outside so
/// the calibration pass against the seed corpus can refine without a
/// code change.
#[derive(Debug, Clone, Copy)]
pub struct DetectorConfig {
    /// Score-tuple L1 distance above this → candidate hard cut.
    pub cut_score_dist:    f32,
    /// Hold = score-tuple L1 below this for `hold_frames` consecutive frames.
    pub hold_score_dist:   f32,
    pub hold_frames:       u32,
    /// Dissolve window: a span of `dissolve_window` frames whose total
    /// score-tuple change exceeds `dissolve_total` while no single pair
    /// crosses `cut_score_dist`.
    pub dissolve_window:   u32,
    pub dissolve_total:    f32,
    /// Optical-flow magnitude above this → whip-pan candidate.
    pub whip_flow_mag:     f32,
    /// Audio-RMS jump above this around a cut → J-cut / L-cut candidate.
    pub audio_jump:        f32,
    /// Stage-map structural similarity (fraction of cells with matching
    /// (StageX, StageY, Salience)) above this on a hard cut → match cut.
    pub match_cut_sim:     f32,
}

impl Default for DetectorConfig {
    fn default() -> Self {
        Self {
            cut_score_dist:  0.6,
            hold_score_dist: 0.05,
            hold_frames:     6,
            dissolve_window: 8,
            dissolve_total:  0.6,
            whip_flow_mag:   0.5,
            audio_jump:      0.25,
            match_cut_sim:   0.7,
        }
    }
}

/// Run the detector over the input sequence. Returns events in
/// time order.
pub fn detect(inputs: &DetectorInputs, cfg: DetectorConfig) -> Vec<TransitionEvent> {
    let mut events = Vec::new();
    let n = inputs.digests.len();
    if n < 2 { return events; }

    let dt = 1.0 / inputs.fps.max(1.0);

    // Pass 1: pair-wise hard cuts. Hard cuts dominate other detectors,
    // so we surface them first and feed candidate frames to the
    // refinement detectors below.
    for i in 0..(n - 1) {
        let d = score_distance(&inputs.digests[i], &inputs.digests[i + 1]);
        if d < cfg.cut_score_dist { continue; }

        let mut kind = Transition::HardCut;
        let mut conf = (d / 1.5).clamp(0.0, 1.0);

        // Match-cut refinement: structurally similar across the cut.
        let sim = stage_similarity(&inputs.digests[i], &inputs.digests[i + 1]);
        if sim >= cfg.match_cut_sim {
            kind = Transition::MatchCut;
            conf = ((conf + sim) * 0.5).clamp(0.0, 1.0);
        }

        // Cut-on-action refinement: high optical flow at the cut.
        if let Some(flow) = inputs.flow_mag {
            if let (Some(&fa), Some(&fb)) = (flow.get(i), flow.get(i + 1)) {
                if fa.max(fb) >= cfg.whip_flow_mag * 0.6 && kind == Transition::HardCut {
                    kind = Transition::CutOnAction;
                }
            }
        }

        // J-cut / L-cut refinement: audio leads or trails the visual
        // cut by ≥1 frame.
        if let Some(audio) = inputs.audio_rms {
            let win = 3.min(i).min(n - i - 1);
            let pre  = window_max_jump(audio, i.saturating_sub(win), i + 1);
            let post = window_max_jump(audio, i + 1, (i + 1 + win).min(n));
            if pre  >= cfg.audio_jump && post < cfg.audio_jump * 0.5 && kind == Transition::HardCut {
                kind = Transition::JCut;     // audio starts before video cut
            } else if post >= cfg.audio_jump && pre < cfg.audio_jump * 0.5 && kind == Transition::HardCut {
                kind = Transition::LCut;     // audio continues after video cut
            }
        }

        events.push(TransitionEvent {
            kind, confidence: conf,
            at_sec:  (i as f32) * dt,
            frame_a: i as u32,
            frame_b: (i + 1) as u32,
        });
    }

    // Pass 2: dissolves. A dissolve is a window where the total change
    // is high but no single pair-step exceeds the hard-cut threshold.
    let win = cfg.dissolve_window as usize;
    if n > win {
        for start in 0..(n - win) {
            let mut total = 0.0_f32;
            let mut max_step = 0.0_f32;
            for i in start..(start + win) {
                let d = score_distance(&inputs.digests[i], &inputs.digests[i + 1]);
                total += d;
                if d > max_step { max_step = d; }
            }
            if max_step < cfg.cut_score_dist && total >= cfg.dissolve_total {
                events.push(TransitionEvent {
                    kind:       Transition::Dissolve,
                    confidence: ((total - cfg.dissolve_total) / cfg.dissolve_total).clamp(0.0, 1.0),
                    at_sec:     (start as f32) * dt,
                    frame_a:    start as u32,
                    frame_b:    (start + win) as u32,
                });
            }
        }
    }

    // Pass 3: holds. Run-length encode the segments where every pair-
    // step is below `hold_score_dist`.
    {
        let mut run_start: Option<usize> = None;
        for i in 0..(n - 1) {
            let d = score_distance(&inputs.digests[i], &inputs.digests[i + 1]);
            let calm = d < cfg.hold_score_dist;
            match (run_start, calm) {
                (None, true)            => { run_start = Some(i); }
                (Some(s), false)        => {
                    if (i - s) as u32 >= cfg.hold_frames {
                        events.push(TransitionEvent {
                            kind: Transition::Hold,
                            confidence: 0.9,
                            at_sec: (s as f32) * dt,
                            frame_a: s as u32,
                            frame_b: i as u32,
                        });
                    }
                    run_start = None;
                }
                _ => {}
            }
        }
        if let Some(s) = run_start {
            if (n - 1 - s) as u32 >= cfg.hold_frames {
                events.push(TransitionEvent {
                    kind: Transition::Hold,
                    confidence: 0.9,
                    at_sec: (s as f32) * dt,
                    frame_a: s as u32,
                    frame_b: (n - 1) as u32,
                });
            }
        }
    }

    // Pass 4: whip-pans (require flow input). A frame whose flow
    // magnitude exceeds `whip_flow_mag` is a candidate; we mark the
    // contiguous high-flow run as one event.
    if let Some(flow) = inputs.flow_mag {
        let mut run_start: Option<usize> = None;
        for (i, &m) in flow.iter().enumerate() {
            let hot = m >= cfg.whip_flow_mag;
            match (run_start, hot) {
                (None, true)     => { run_start = Some(i); }
                (Some(s), false) => {
                    if (i - s) >= 2 {
                        events.push(TransitionEvent {
                            kind: Transition::WhipPan,
                            confidence: 0.8,
                            at_sec: (s as f32) * dt,
                            frame_a: s as u32,
                            frame_b: (i - 1) as u32,
                        });
                    }
                    run_start = None;
                }
                _ => {}
            }
        }
        if let Some(s) = run_start {
            if flow.len() - s >= 2 {
                events.push(TransitionEvent {
                    kind: Transition::WhipPan,
                    confidence: 0.8,
                    at_sec: (s as f32) * dt,
                    frame_a: s as u32,
                    frame_b: (flow.len() - 1) as u32,
                });
            }
        }
    }

    events.sort_by(|a, b| a.at_sec.partial_cmp(&b.at_sec).unwrap_or(std::cmp::Ordering::Equal));
    events
}

fn score_distance(a: &CompositionalDigest, b: &CompositionalDigest) -> f32 {
    let s_a = &a.scores;
    let s_b = &b.scores;
    let mut d = 0.0_f32;
    d += (s_a.balance            - s_b.balance).abs();
    d += (s_a.thirds             - s_b.thirds).abs();
    d += (s_a.contrast           - s_b.contrast).abs();
    d += (s_a.busyness           - s_b.busyness).abs();
    d += (s_a.headroom           - s_b.headroom).abs();
    d += (s_a.subject_prominence - s_b.subject_prominence).abs();
    d
}

fn stage_similarity(a: &CompositionalDigest, b: &CompositionalDigest) -> f32 {
    use crate::stage::Salience;
    if a.stage.cells.len() != b.stage.cells.len() || a.stage.cells.is_empty() {
        return 0.0;
    }
    // A stage map made entirely of default Quiet cells carries no
    // structural signal — treating its similarity as 1.0 would upgrade
    // every hard cut on a low-content scene into a "match cut", which
    // is wrong by definition.
    let has_signal = |d: &CompositionalDigest| -> bool {
        d.stage.cells.iter().any(|c| c.salience != Salience::Quiet)
    };
    if !has_signal(a) || !has_signal(b) {
        return 0.0;
    }
    let total = a.stage.cells.len() as f32;
    let mut hits = 0_u32;
    for (ca, cb) in a.stage.cells.iter().zip(b.stage.cells.iter()) {
        if ca.x == cb.x && ca.y == cb.y && ca.salience == cb.salience { hits += 1; }
    }
    (hits as f32) / total
}

fn window_max_jump(audio: &[f32], lo: usize, hi: usize) -> f32 {
    let lo = lo.min(audio.len());
    let hi = hi.min(audio.len());
    if hi <= lo + 1 { return 0.0; }
    let mut max_jump = 0.0_f32;
    for i in (lo + 1)..hi {
        let d = (audio[i] - audio[i - 1]).abs();
        if d > max_jump { max_jump = d; }
    }
    max_jump
}

/// Generator-side template the agent emits when authoring a draft.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransitionTemplate {
    pub kind:        Transition,
    /// Default duration in milliseconds. Hard cuts are 0; dissolves
    /// default to 500ms; whip-pans 250ms.
    pub duration_ms: u32,
    pub notes:       &'static str,
}

pub fn generator_templates() -> [TransitionTemplate; 8] {
    use Transition::*;
    [
        TransitionTemplate { kind: HardCut,     duration_ms: 0,    notes: "instant frame change; no overlap" },
        TransitionTemplate { kind: CutOnAction, duration_ms: 0,    notes: "hard cut placed during peak motion" },
        TransitionTemplate { kind: MatchCut,    duration_ms: 0,    notes: "hard cut where shapes/positions align across the cut" },
        TransitionTemplate { kind: Dissolve,    duration_ms: 500,  notes: "linear cross-fade between source and target" },
        TransitionTemplate { kind: JCut,        duration_ms: 250,  notes: "audio of next clip leads its video by 250ms" },
        TransitionTemplate { kind: LCut,        duration_ms: 250,  notes: "audio of previous clip trails its video by 250ms" },
        TransitionTemplate { kind: Hold,        duration_ms: 1000, notes: "static hold on the current frame for emphasis" },
        TransitionTemplate { kind: WhipPan,     duration_ms: 250,  notes: "rapid camera pan blurring source out and target in" },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::digest::{CompositionalDigest, CompositionScores, DigestSource, ENGINE_VERSION};
    use crate::frame::AspectRatio;
    use crate::stage::StageMap;

    fn digest_with_scores(scores: CompositionScores) -> CompositionalDigest {
        CompositionalDigest {
            width: 16, height: 16, ar: AspectRatio::R16x9,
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
    fn detect_hard_cut_on_score_jump() {
        let a = digest_with_scores(s(1.0, 0.5, 0.1, 0.0, 1.0, 0.0));
        let b = digest_with_scores(s(0.0, 0.0, 0.9, 0.9, 0.0, 0.9));
        let inputs = DetectorInputs { fps: 30.0, digests: &[a, b], flow_mag: None, audio_rms: None };
        let evs = detect(&inputs, DetectorConfig::default());
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].kind, Transition::HardCut);
    }

    #[test]
    fn detect_hold_on_calm_run() {
        // 8 nearly-identical frames; should produce one Hold event.
        let frames: Vec<_> = (0..8).map(|_| digest_with_scores(s(0.5, 0.5, 0.5, 0.5, 0.5, 0.5))).collect();
        let inputs = DetectorInputs { fps: 30.0, digests: &frames, flow_mag: None, audio_rms: None };
        let evs = detect(&inputs, DetectorConfig::default());
        assert!(evs.iter().any(|e| e.kind == Transition::Hold));
    }

    #[test]
    fn detect_dissolve_on_gradual_change() {
        // 10 frames whose contrast climbs from 0.0 to 0.9 in equal steps.
        // Each step is small (< cut_score_dist) but the total exceeds
        // dissolve_total over an 8-frame window.
        let frames: Vec<_> = (0..10).map(|i| {
            let c = (i as f32) / 9.0 * 0.9;
            digest_with_scores(s(0.5, 0.5, c, c, 0.5, c))
        }).collect();
        let inputs = DetectorInputs { fps: 30.0, digests: &frames, flow_mag: None, audio_rms: None };
        let evs = detect(&inputs, DetectorConfig::default());
        assert!(evs.iter().any(|e| e.kind == Transition::Dissolve), "expected a Dissolve event, got {evs:?}");
    }

    #[test]
    fn detect_whip_pan_when_flow_high() {
        let frames: Vec<_> = (0..6).map(|_| digest_with_scores(s(0.5, 0.5, 0.5, 0.5, 0.5, 0.5))).collect();
        // Frames 1, 2, 3 have flow magnitude 0.7; rest are 0.0.
        let flow = vec![0.0, 0.7, 0.7, 0.7, 0.0, 0.0];
        let inputs = DetectorInputs { fps: 30.0, digests: &frames, flow_mag: Some(&flow), audio_rms: None };
        let evs = detect(&inputs, DetectorConfig::default());
        assert!(evs.iter().any(|e| e.kind == Transition::WhipPan), "expected WhipPan, got {evs:?}");
    }

    #[test]
    fn no_transitions_on_static_clip() {
        // Two near-identical frames — no cut, no dissolve, but possibly
        // a Hold event (only with hold_frames=6 and we have 2 frames,
        // so no Hold either).
        let frames = vec![
            digest_with_scores(s(0.5, 0.5, 0.5, 0.5, 0.5, 0.5)),
            digest_with_scores(s(0.5, 0.5, 0.5, 0.5, 0.5, 0.5)),
        ];
        let inputs = DetectorInputs { fps: 30.0, digests: &frames, flow_mag: None, audio_rms: None };
        let evs = detect(&inputs, DetectorConfig::default());
        assert!(evs.is_empty(), "expected no events on 2 identical frames, got {evs:?}");
    }

    #[test]
    fn generator_templates_cover_all_eight() {
        use std::collections::HashSet;
        let kinds: HashSet<_> = generator_templates().iter().map(|t| t.kind).collect();
        assert_eq!(kinds.len(), 8, "templates must cover all 8 canonical transitions");
        assert!(kinds.contains(&Transition::HardCut));
        assert!(kinds.contains(&Transition::CutOnAction));
        assert!(kinds.contains(&Transition::MatchCut));
        assert!(kinds.contains(&Transition::Dissolve));
        assert!(kinds.contains(&Transition::JCut));
        assert!(kinds.contains(&Transition::LCut));
        assert!(kinds.contains(&Transition::Hold));
        assert!(kinds.contains(&Transition::WhipPan));
    }

    #[test]
    fn detect_match_cut_when_structurally_similar() {
        use crate::stage::{Density, Depth, Salience, StageRegion, StageX, StageY};
        // Build two frames whose score tuples differ enough to fire a
        // hard cut, but whose stage maps are structurally identical AND
        // non-trivial (at least some non-Quiet cells).
        let mut a = digest_with_scores(s(1.0, 0.5, 0.1, 0.0, 1.0, 0.0));
        let mut b = digest_with_scores(s(0.0, 0.0, 0.9, 0.9, 0.0, 0.9));
        let mark = StageRegion {
            x: StageX::Centre, y: StageY::Middle,
            depth: Depth::Foreground,
            salience: Salience::Primary, // critical: not Quiet
            density: Density::Busy,
        };
        // Stamp the centre cell of both stage maps with the same
        // signal-carrying region.
        for d in [&mut a, &mut b] {
            let centre = (d.stage.rows / 2 * d.stage.cols + d.stage.cols / 2) as usize;
            d.stage.cells[centre] = mark;
        }
        // Sanity: similarity is above the match-cut threshold.
        let sim = stage_similarity(&a, &b);
        assert!(sim >= 0.7, "expected high similarity, got {sim}");

        let inputs = DetectorInputs { fps: 30.0, digests: &[a, b], flow_mag: None, audio_rms: None };
        let evs = detect(&inputs, DetectorConfig::default());
        assert!(evs.iter().any(|e| e.kind == Transition::MatchCut),
                "expected MatchCut on structurally-similar hard cut, got {evs:?}");
    }
}
