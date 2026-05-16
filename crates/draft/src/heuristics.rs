//! Drafting heuristics — defaults the agent applies when the brief is
//! silent. Every entry in the table is overridable via a `Brief` field
//! so the user can opt out of any individual default.
//!
//! Per the PRD: heuristics are *defaults*, not rules. The risk
//! mitigation is "every override path is exercised in tests" — the
//! `tests` module at the bottom of this file enforces that.

use crate::asset_map::{AssetKind, AssetMap};
use crate::brief::{Brief, Pacing};

/// Signed-output heuristic decision: what number, and what reason.
/// Tracking the reason makes the agent's draft self-explanatory in
/// the notes panel — the user sees *why* a default fired.
#[derive(Debug, Clone, PartialEq)]
pub struct Decision<T> {
    pub value:  T,
    pub reason: &'static str,
    pub source: DecisionSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionSource {
    /// The brief explicitly specified this value.
    BriefOverride,
    /// The default heuristic picked it (asset count, BPM, etc.).
    HeuristicDefault,
}

/// Asset count → scene count.
///
/// Heuristic: a scene per ~1.5 video assets, capped at the asset count
/// itself; minimum 1, maximum 12. Stills count half (a single still
/// rarely sustains an entire scene). The intuition: more assets afford
/// more cuts, but past a dozen the audience's attention budget is
/// burned regardless of what the agent wants to do.
pub fn scene_count(assets: &AssetMap, brief: &Brief) -> Decision<u32> {
    if let Some(n) = brief.scene_count {
        return Decision {
            value: n.max(1),
            reason: "brief.scene_count",
            source: DecisionSource::BriefOverride,
        };
    }
    let mut weighted = 0.0_f32;
    for a in &assets.assets {
        match a.kind {
            AssetKind::Clip      => weighted += 1.0,
            AssetKind::Still     => weighted += 0.5,
            AssetKind::Generated => weighted += 1.0,
            AssetKind::Audio     => {} // audio is a backing track, not a scene asset
        }
    }
    let count = ((weighted / 1.5).ceil() as u32).clamp(1, 12);
    Decision {
        value: count,
        reason: "(weighted asset count) / 1.5, clamped to [1, 12]",
        source: DecisionSource::HeuristicDefault,
    }
}

/// BPM → cut cadence (ms between cuts).
///
/// Heuristic ladder: cut on the beat for slow tracks (≤90 BPM); on the
/// half-beat for medium (90–120); on the quarter for upbeat (120–140);
/// on the half-quarter for fast (>140). When no music BPM is known,
/// fall back to pacing.
pub fn cut_cadence_ms(assets: &AssetMap, brief: &Brief) -> Decision<u32> {
    if let Some(c) = brief.cut_cadence_ms {
        return Decision {
            value: c.max(50),
            reason: "brief.cut_cadence_ms",
            source: DecisionSource::BriefOverride,
        };
    }

    // Pacing override beats BPM if both are present (the brief outranks
    // the asset map for explicit user intent).
    if let Some(p) = brief.pacing {
        return Decision {
            value: p.default_cut_cadence_ms(),
            reason: "brief.pacing → Pacing::default_cut_cadence_ms",
            source: DecisionSource::BriefOverride,
        };
    }

    // BPM-based ladder. Pick the *first* music entry with a BPM —
    // multi-track briefs are out of scope for this heuristic; the
    // agent should ask if multiple tracks differ.
    if let Some(bpm) = assets.music.iter().find_map(|m| m.bpm) {
        let beat_ms = (60_000.0 / bpm.max(30.0)).round() as u32;
        let cadence = if bpm <=  90.0 { beat_ms        }
                      else if bpm <= 120.0 { beat_ms / 2 }
                      else if bpm <= 140.0 { beat_ms / 4 }
                      else                 { beat_ms / 8 };
        return Decision {
            value: cadence.max(50),
            reason: "BPM → beat / divisor (ladder: 1×/2×/4×/8×)",
            source: DecisionSource::HeuristicDefault,
        };
    }

    // No music, no pacing override → infer pacing from asset *energy*
    // proxy: more variety + more clips = faster default.
    let energy = energy_from_assets(assets);
    let p = energy_to_pacing(energy);
    Decision {
        value: p.default_cut_cadence_ms(),
        reason: "no music BPM; pacing inferred from asset energy",
        source: DecisionSource::HeuristicDefault,
    }
}

/// Energy → pacing.
///
/// Energy is a synthetic 0..1 score from the asset map. It rises with
/// (a) clip count, (b) variety of tags, (c) presence of fast-pacing
/// signals in tags ("action", "sport", "highlight"). The PRD doesn't
/// pin the formula; this is the starting heuristic.
pub fn energy_from_assets(assets: &AssetMap) -> f32 {
    let clip_count = assets.assets.iter().filter(|a| a.kind == AssetKind::Clip).count();
    let count_score = (clip_count as f32 / 12.0).clamp(0.0, 1.0);

    let unique_tags: std::collections::HashSet<&str> = assets.assets
        .iter()
        .flat_map(|a| a.tags.iter().map(String::as_str))
        .collect();
    let tag_score = (unique_tags.len() as f32 / 16.0).clamp(0.0, 1.0);

    let action_words = ["action", "sport", "highlight", "fast", "energy", "dance"];
    let action_hit = action_words.iter().any(|w| unique_tags.contains(w));
    let action_score = if action_hit { 0.3 } else { 0.0 };

    (count_score * 0.5 + tag_score * 0.3 + action_score).clamp(0.0, 1.0)
}

pub fn energy_to_pacing(energy: f32) -> Pacing {
    if energy < 0.25      { Pacing::Slow }
    else if energy < 0.55 { Pacing::Medium }
    else if energy < 0.85 { Pacing::Fast }
    else                  { Pacing::VeryFast }
}

/// Multi-AR target: which ARs should the draft render in?
///
/// Heuristic: brief wins; otherwise pick from the dominant AR of the
/// asset map; if none can be inferred, default to 16:9.
pub fn target_aspect_ratios(assets: &AssetMap, brief: &Brief) -> Decision<Vec<String>> {
    if !brief.aspect_ratios.is_empty() {
        return Decision {
            value: brief.aspect_ratios.clone(),
            reason: "brief.aspect_ratios",
            source: DecisionSource::BriefOverride,
        };
    }

    // Most-common AR among assets that declare one.
    let mut counts: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    for a in &assets.assets {
        if let Some(ar) = &a.aspect_ratio {
            *counts.entry(ar.clone()).or_insert(0) += 1;
        }
    }
    let dominant = counts.into_iter().max_by_key(|(_, n)| *n).map(|(k, _)| k);
    let v = dominant.unwrap_or_else(|| "16x9".to_string());
    Decision {
        value: vec![v],
        reason: "dominant AR among assets, fallback 16x9",
        source: DecisionSource::HeuristicDefault,
    }
}

/// Total target duration in ms.
///
/// Heuristic: scene_count × cut_cadence_ms; brief.duration_ms wins.
pub fn target_duration_ms(assets: &AssetMap, brief: &Brief) -> Decision<u32> {
    if let Some(d) = brief.duration_ms {
        return Decision {
            value: d,
            reason: "brief.duration_ms",
            source: DecisionSource::BriefOverride,
        };
    }
    let n = scene_count(assets, brief).value;
    let c = cut_cadence_ms(assets, brief).value;
    Decision {
        value: n * c,
        reason: "scene_count × cut_cadence_ms",
        source: DecisionSource::HeuristicDefault,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_map::{Asset, AssetKind, MusicRef};

    fn map_with(assets: Vec<Asset>) -> AssetMap {
        AssetMap { version: 1, assets, ..AssetMap::default() }
    }

    fn clip(id: &str) -> Asset {
        Asset {
            id: id.into(), kind: AssetKind::Clip,
            path: format!("{id}.mp4").into(),
            duration_ms: Some(3000), aspect_ratio: None,
            tags: Vec::new(), source: None,
        }
    }
    fn still(id: &str) -> Asset {
        Asset { kind: AssetKind::Still, path: format!("{id}.png").into(), ..clip(id) }
    }

    // ------------------- scene_count -------------------

    #[test]
    fn scene_count_brief_override_wins() {
        let m = map_with(vec![clip("a"), clip("b"), clip("c")]);
        let b = Brief { scene_count: Some(7), ..Brief::default() };
        let d = scene_count(&m, &b);
        assert_eq!(d.value, 7);
        assert_eq!(d.source, DecisionSource::BriefOverride);
    }

    #[test]
    fn scene_count_clamps_at_one_minimum() {
        let m = map_with(vec![]);
        let d = scene_count(&m, &Brief::default());
        assert_eq!(d.value, 1);
        assert_eq!(d.source, DecisionSource::HeuristicDefault);
    }

    #[test]
    fn scene_count_clamps_at_twelve_maximum() {
        let many = (0..50).map(|i| clip(&format!("c{i}"))).collect();
        let m = map_with(many);
        assert_eq!(scene_count(&m, &Brief::default()).value, 12);
    }

    #[test]
    fn scene_count_weights_stills_at_half() {
        let m = map_with(vec![still("s1"), still("s2"), still("s3")]); // 1.5 weighted
        let d = scene_count(&m, &Brief::default());
        // 1.5 / 1.5 = 1
        assert_eq!(d.value, 1);
    }

    // ------------------- cut_cadence_ms -------------------

    #[test]
    fn cut_cadence_brief_override_wins() {
        let m = map_with(vec![clip("a")]);
        let b = Brief { cut_cadence_ms: Some(750), ..Brief::default() };
        let d = cut_cadence_ms(&m, &b);
        assert_eq!(d.value, 750);
        assert_eq!(d.source, DecisionSource::BriefOverride);
    }

    #[test]
    fn cut_cadence_pacing_override_beats_bpm() {
        // Even if music has a BPM, brief.pacing is treated as user
        // intent and outranks the BPM-derived default.
        let mut m = map_with(vec![clip("a")]);
        m.music.push(MusicRef { asset_id: "m".into(), bpm: Some(120.0), mood: None });
        let b = Brief { pacing: Some(Pacing::Slow), ..Brief::default() };
        let d = cut_cadence_ms(&m, &b);
        assert_eq!(d.value, Pacing::Slow.default_cut_cadence_ms());
        assert_eq!(d.source, DecisionSource::BriefOverride);
    }

    #[test]
    fn cut_cadence_uses_bpm_ladder_slow() {
        let mut m = map_with(vec![clip("a")]);
        m.music.push(MusicRef { asset_id: "m".into(), bpm: Some(60.0), mood: None });
        // 60 BPM → beat = 1000 ms; cadence = beat (slow) = 1000.
        let d = cut_cadence_ms(&m, &Brief::default());
        assert_eq!(d.value, 1000);
        assert_eq!(d.source, DecisionSource::HeuristicDefault);
    }

    #[test]
    fn cut_cadence_uses_bpm_ladder_fast() {
        let mut m = map_with(vec![clip("a")]);
        m.music.push(MusicRef { asset_id: "m".into(), bpm: Some(160.0), mood: None });
        // 160 BPM → beat = 375 ms; cadence = beat / 8 = 46 → clamped to 50.
        let d = cut_cadence_ms(&m, &Brief::default());
        assert_eq!(d.value, 50);
    }

    #[test]
    fn cut_cadence_falls_back_to_energy_pacing() {
        let m = map_with(vec![clip("a"), clip("b"), clip("c")]);
        let d = cut_cadence_ms(&m, &Brief::default());
        // No music, no pacing — energy is low, should be Slow or Medium.
        assert!(d.value >= Pacing::Medium.default_cut_cadence_ms());
        assert_eq!(d.source, DecisionSource::HeuristicDefault);
    }

    // ------------------- energy_to_pacing -------------------

    #[test]
    fn energy_to_pacing_thresholds() {
        assert_eq!(energy_to_pacing(0.0),  Pacing::Slow);
        assert_eq!(energy_to_pacing(0.30), Pacing::Medium);
        assert_eq!(energy_to_pacing(0.60), Pacing::Fast);
        assert_eq!(energy_to_pacing(0.95), Pacing::VeryFast);
    }

    #[test]
    fn energy_from_assets_responds_to_clip_count() {
        let m_few  = map_with(vec![clip("a")]);
        let m_many = map_with((0..10).map(|i| clip(&format!("c{i}"))).collect());
        assert!(energy_from_assets(&m_many) > energy_from_assets(&m_few));
    }

    #[test]
    fn energy_responds_to_action_tags() {
        let mut tagged = clip("a"); tagged.tags = vec!["action".into()];
        let m_action = map_with(vec![tagged]);
        let m_quiet  = map_with(vec![clip("a")]);
        assert!(energy_from_assets(&m_action) > energy_from_assets(&m_quiet));
    }

    // ------------------- target_aspect_ratios -------------------

    #[test]
    fn ar_brief_override_wins() {
        let m = map_with(vec![clip("a")]);
        let b = Brief { aspect_ratios: vec!["9x16".into(), "1x1".into()], ..Brief::default() };
        let d = target_aspect_ratios(&m, &b);
        assert_eq!(d.value, vec!["9x16".to_string(), "1x1".to_string()]);
        assert_eq!(d.source, DecisionSource::BriefOverride);
    }

    #[test]
    fn ar_default_picks_dominant() {
        let mut a1 = clip("a"); a1.aspect_ratio = Some("9x16".into());
        let mut a2 = clip("b"); a2.aspect_ratio = Some("9x16".into());
        let mut a3 = clip("c"); a3.aspect_ratio = Some("16x9".into());
        let m = map_with(vec![a1, a2, a3]);
        let d = target_aspect_ratios(&m, &Brief::default());
        assert_eq!(d.value, vec!["9x16".to_string()]);
    }

    #[test]
    fn ar_default_falls_back_to_16x9() {
        let m = map_with(vec![clip("a")]);
        let d = target_aspect_ratios(&m, &Brief::default());
        assert_eq!(d.value, vec!["16x9".to_string()]);
    }

    // ------------------- target_duration_ms -------------------

    #[test]
    fn duration_brief_override_wins() {
        let m = map_with(vec![clip("a")]);
        let b = Brief { duration_ms: Some(8765), ..Brief::default() };
        assert_eq!(target_duration_ms(&m, &b).value, 8765);
    }

    #[test]
    fn duration_is_scene_count_times_cadence() {
        let m = map_with(vec![clip("a"), clip("b")]);
        let b = Brief { scene_count: Some(4), cut_cadence_ms: Some(1500), ..Brief::default() };
        assert_eq!(target_duration_ms(&m, &b).value, 4 * 1500);
    }
}
