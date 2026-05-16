//! `Brief` — the project's stated intent. The agent reads the asset map
//! AND the brief; the brief is what the user-facing prompt translates
//! into. Every heuristic default is overridable through a brief field
//! so the user can opt out of any individual default without giving up
//! the rest.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Brief {
    /// Total target duration in milliseconds. None → drafting picks
    /// based on asset count + pacing.
    #[serde(default)]
    pub duration_ms: Option<u32>,

    /// Target platform (TikTok / Reels / YouTube / etc.). Influences
    /// AR + duration defaults; left out, drafting tries to satisfy
    /// everything with a single Draft and produces multi-AR variants
    /// at render time.
    #[serde(default)]
    pub platform: Option<String>,

    /// Free-form intent: what is this video *for*? The agent uses this
    /// to bias semantic prompts when `Generated` scenes appear.
    #[serde(default)]
    pub intent: Option<String>,

    /// Pacing override. None → energy-based default.
    #[serde(default)]
    pub pacing: Option<Pacing>,

    /// Cut cadence override in milliseconds (time between cuts). None
    /// → BPM-based default if music is available, otherwise pacing-based.
    #[serde(default)]
    pub cut_cadence_ms: Option<u32>,

    /// Number of scenes override. None → asset-count-based default.
    #[serde(default)]
    pub scene_count: Option<u32>,

    /// Aspect ratios to produce. Empty defaults to the asset map's
    /// dominant AR; otherwise drafting produces multi-AR variants.
    #[serde(default)]
    pub aspect_ratios: Vec<String>,

    /// Things the agent should ask the user about rather than
    /// auto-decide. e.g. "music", "captions". Specifying any of
    /// these flips the corresponding heuristic into ask-mode.
    #[serde(default)]
    pub ask_user_on: Vec<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Pacing { Slow, Medium, Fast, VeryFast }

impl Pacing {
    /// Maps to a default cut cadence in ms. The PRD heuristic table
    /// pins these so consumers all read from the same place.
    pub fn default_cut_cadence_ms(self) -> u32 {
        match self {
            Pacing::Slow     => 4000,
            Pacing::Medium   => 2000,
            Pacing::Fast     => 1000,
            Pacing::VeryFast => 500,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pacing_cadence_monotonic() {
        // Faster pacing must mean shorter cadence — the heuristic table
        // is meaningless if this isn't an invariant.
        assert!(Pacing::Slow.default_cut_cadence_ms()
              > Pacing::Medium.default_cut_cadence_ms());
        assert!(Pacing::Medium.default_cut_cadence_ms()
              > Pacing::Fast.default_cut_cadence_ms());
        assert!(Pacing::Fast.default_cut_cadence_ms()
              > Pacing::VeryFast.default_cut_cadence_ms());
    }

    #[test]
    fn brief_round_trips_through_json() {
        let b = Brief {
            duration_ms: Some(15000),
            platform: Some("tiktok".into()),
            intent: Some("highlight reel".into()),
            pacing: Some(Pacing::Fast),
            cut_cadence_ms: Some(800),
            scene_count: Some(8),
            aspect_ratios: vec!["9x16".into()],
            ask_user_on: vec!["music".into()],
        };
        let s = serde_json::to_string(&b).unwrap();
        let back: Brief = serde_json::from_str(&s).unwrap();
        assert_eq!(back.duration_ms, b.duration_ms);
        assert_eq!(back.pacing, b.pacing);
    }

    #[test]
    fn empty_brief_defaults_are_all_none() {
        let b = Brief::default();
        assert!(b.duration_ms.is_none());
        assert!(b.platform.is_none());
        assert!(b.intent.is_none());
        assert!(b.pacing.is_none());
        assert!(b.aspect_ratios.is_empty());
    }
}
