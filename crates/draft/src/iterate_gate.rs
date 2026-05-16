//! Iterate-cheap-first invariant gate.
//!
//! The PRD's most important guardrail on spend. The rule:
//!   1. Run the draft against offline tests (wireframe digest +
//!      default test pack + agent tests) FIRST.
//!   2. Only call `provider.submit()` once those pass.
//!   3. Per-scene gen attempts cap at 3; the fourth triggers fallback.
//!
//! Every provider.submit() in the system flows through `gen_gate()`.
//! There's no other way to invoke gen — that's how the invariant
//! becomes structural rather than a guideline.

use std::collections::HashMap;
use std::sync::Mutex;

use colorwave_compose::frame::AspectRatio;
use colorwave_compose::scene_graph::from_scene_graph;
use colorwave_compose::test_runner::{run_tests, CompositionalTest, TestReport};

use crate::asset_map::AssetMap;
use crate::budget::FallbackKind;
use crate::draft::{Draft, Scene, SceneSource};
use crate::wireframe::wireframe_for_draft;

/// Maximum gen attempts per scene before forcing a fallback.
/// PRD-pinned; consumers can override via the gate config.
pub const DEFAULT_MAX_GEN_ATTEMPTS_PER_SCENE: u32 = 3;

#[derive(Debug, Clone)]
pub struct IterateGateConfig {
    pub max_gen_attempts_per_scene: u32,
    /// What to do when a scene exhausts its gen attempts. Mirrors the
    /// FallbackKind ladder from `budget.rs`.
    pub on_exhaustion: FallbackKind,
}

impl Default for IterateGateConfig {
    fn default() -> Self {
        Self {
            max_gen_attempts_per_scene: DEFAULT_MAX_GEN_ATTEMPTS_PER_SCENE,
            on_exhaustion: FallbackKind::HoldStill,
        }
    }
}

/// Per-scene attempt counter. The agent loop holds one of these
/// across iterations; gen calls are gated on consult().
#[derive(Debug, Default)]
pub struct GenAttemptCounter {
    counts: Mutex<HashMap<String, u32>>,
}

impl GenAttemptCounter {
    pub fn new() -> Self { Self::default() }

    pub fn record_attempt(&self, scene_id: &str) -> u32 {
        let mut counts = self.counts.lock().unwrap();
        let entry = counts.entry(scene_id.to_string()).or_insert(0);
        *entry += 1;
        *entry
    }

    pub fn attempts(&self, scene_id: &str) -> u32 {
        *self.counts.lock().unwrap().get(scene_id).unwrap_or(&0)
    }

    pub fn reset(&self, scene_id: &str) {
        self.counts.lock().unwrap().remove(scene_id);
    }

    pub fn reset_all(&self) {
        self.counts.lock().unwrap().clear();
    }
}

/// Result of `gen_gate` — whether the agent may proceed to call
/// providers, and per-scene context for the call.
#[derive(Debug)]
pub enum GateOutcome {
    /// All offline tests passed; the listed scenes are gen-eligible
    /// and the agent may submit them.
    Approved {
        eligible_scenes: Vec<String>,
        /// Scenes with no eligible attempts left — apply on_exhaustion
        /// fallback before submitting.
        exhausted_scenes: Vec<String>,
    },
    /// Offline tests failed; gen is BLOCKED. The agent must iterate
    /// the draft (revise scenes, swap assets, change duration) and
    /// re-call the gate. The PRD's "no scene reaches gen before
    /// offline tests pass" enforcement.
    Blocked {
        report: TestReport,
        diagnostic: String,
    },
}

/// THE invariant gate. Every provider.submit() must flow through this
/// function. Three checks, in order:
///   1. Run the draft's wireframe → digest → tests pipeline.
///      Any failure → Blocked (no gen).
///   2. For each Generated scene, check attempt counter.
///      Exhausted scenes go to `exhausted_scenes` for fallback.
///   3. Remaining Generated scenes go to `eligible_scenes` for submit.
pub fn gen_gate(
    draft:       &Draft,
    asset_map:   &AssetMap,
    agent_tests: &[CompositionalTest],
    counter:     &GenAttemptCounter,
    cfg:         &IterateGateConfig,
) -> GateOutcome {
    // Step 1: offline tests must all pass. We run against the first
    // declared AR — if that's green, drafting trusts the multi-AR
    // projection (P3.4 invariant) for the rest.
    let ar = draft.aspect_ratios.first()
        .and_then(|s| ar_from_str(s))
        .unwrap_or(AspectRatio::R16x9);
    let graphs = wireframe_for_draft(draft, asset_map, ar);

    let mut combined = TestReport::default();
    for (i, g) in graphs.iter().enumerate() {
        let digest = from_scene_graph(g);
        let r = run_tests(&digest, agent_tests);
        for mut result in r.results {
            result.name = format!("scene-{:02}/{}", i + 1, result.name);
            combined.results.push(result);
        }
    }

    if !combined.all_passed() {
        let diag = format!(
            "iterate-cheap-first: offline tests failed before gen ({} failure{}); revise the draft and re-call the gate.\n{}",
            combined.fail_count(),
            if combined.fail_count() == 1 { "" } else { "s" },
            combined.bd_diagnostic(),
        );
        return GateOutcome::Blocked { report: combined, diagnostic: diag };
    }

    // Step 2 + 3: partition Generated scenes by attempt budget.
    let mut eligible = Vec::new();
    let mut exhausted = Vec::new();
    for scene in &draft.scenes {
        if !is_generated(&scene.source) { continue; }
        let attempts = counter.attempts(&scene.id);
        if attempts >= cfg.max_gen_attempts_per_scene {
            exhausted.push(scene.id.clone());
        } else {
            eligible.push(scene.id.clone());
        }
    }
    GateOutcome::Approved { eligible_scenes: eligible, exhausted_scenes: exhausted }
}

/// Apply the gate's exhaustion fallback to a Scene. Mirrors the
/// budget module's `apply_fallback_to_scene` — they share the same
/// FallbackKind enum, so the rewrite logic stays in one place at the
/// type level (we re-implement it here to avoid the cross-module
/// dependency cycle that pulling budget into iterate_gate would
/// introduce).
pub fn apply_exhaustion_fallback(scene: &mut Scene, fallback: &FallbackKind) {
    use crate::draft::SceneSource;
    match fallback {
        FallbackKind::UseRealAsset { asset_id } => {
            scene.source = SceneSource::Clip {
                asset_id: asset_id.clone(),
                in_ms: 0, out_ms: scene.duration_ms,
            };
        }
        FallbackKind::HoldStill => {
            let asset_id = match &scene.source {
                SceneSource::Generated { spec, .. } => {
                    spec.identity.as_ref().map(|i| i.name().to_string())
                        .unwrap_or_else(|| format!("hold-{}", scene.id))
                }
                _ => format!("hold-{}", scene.id),
            };
            scene.source = SceneSource::Still { asset_id, at_ms: 0 };
        }
        FallbackKind::DowngradeProvider { provider } => {
            if let SceneSource::Generated { spec, .. } = &mut scene.source {
                spec.provider = Some(provider.clone());
            }
        }
        FallbackKind::SkipScene => { scene.duration_ms = 0; }
    }
}

fn is_generated(s: &SceneSource) -> bool {
    matches!(s, SceneSource::Generated { .. })
}

fn ar_from_str(s: &str) -> Option<AspectRatio> {
    match s {
        "16x9" | "16:9" => Some(AspectRatio::R16x9),
        "9x16" | "9:16" => Some(AspectRatio::R9x16),
        "1x1"  | "1:1"  => Some(AspectRatio::R1x1),
        "4x5"  | "4:5"  => Some(AspectRatio::R4x5),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_map::{Asset, AssetKind, AssetMap};
    use crate::brief::Brief;
    use crate::builder::build_draft;
    use crate::draft::GenSpec;
    use crate::gen_types::{ControlBundle, FrameRef, GenKind, GenMode};
    use colorwave_compose::test_runner::{default_test_pack, CompositionalTest, TestKind};

    fn always_fail() -> CompositionalTest {
        CompositionalTest {
            name: "agent:fail".into(),
            kind: TestKind::AgentAuthored,
            predicate: Box::new(|_d| Err("synthetic test failure".into())),
        }
    }

    fn always_pass() -> CompositionalTest {
        CompositionalTest {
            name: "agent:pass".into(),
            kind: TestKind::AgentAuthored,
            predicate: Box::new(|_d| Ok(())),
        }
    }

    fn map_with_clip() -> AssetMap {
        AssetMap { version: 1, assets: vec![
            Asset { id: "a".into(), kind: AssetKind::Clip, path: "a.mp4".into(),
                    duration_ms: Some(2500), aspect_ratio: None,
                    tags: Vec::new(), source: None },
        ], ..AssetMap::default() }
    }

    fn draft_with_one_gen_scene() -> Draft {
        let m = map_with_clip();
        let b = Brief { scene_count: Some(1), ..Brief::default() };
        let mut d = build_draft(&m, &b, 0).unwrap();
        d.scenes[0].source = SceneSource::Generated {
            prompt: "p".into(),
            spec: GenSpec {
                kind: GenKind::AiVideo { duration_ms: 1000 },
                mode: GenMode::Img2Vid {
                    init_frame: FrameRef::Wireframe { frame_index: 0 },
                },
                control: ControlBundle::default(),
                provider: Some("fal".into()),
                budget_ms: None,
                identity: None,
            },
        };
        d
    }

    // ---------- Step 1 invariant: offline tests must pass before gen ----------

    #[test]
    fn gate_blocks_when_offline_tests_fail() {
        let m = map_with_clip();
        let d = draft_with_one_gen_scene();
        let counter = GenAttemptCounter::new();
        let cfg = IterateGateConfig::default();

        // The "agent:fail" test always fails → gate must Block.
        let mut tests = default_test_pack();
        tests.push(always_fail());

        let outcome = gen_gate(&d, &m, &tests, &counter, &cfg);
        match outcome {
            GateOutcome::Blocked { diagnostic, .. } => {
                assert!(diagnostic.contains("iterate-cheap-first"));
                assert!(diagnostic.contains("agent:fail"));
            }
            other => panic!("expected Blocked when offline tests fail, got {:?}", other),
        }
        // Per-scene counter must NOT have been bumped — gen wasn't reached.
        assert_eq!(counter.attempts("scene-01"), 0);
    }

    #[test]
    fn gate_approves_when_offline_tests_pass() {
        let m = map_with_clip();
        let d = draft_with_one_gen_scene();
        let counter = GenAttemptCounter::new();
        let cfg = IterateGateConfig::default();

        let mut tests = default_test_pack();
        tests.push(always_pass());

        let outcome = gen_gate(&d, &m, &tests, &counter, &cfg);
        match outcome {
            GateOutcome::Approved { eligible_scenes, exhausted_scenes } => {
                assert_eq!(eligible_scenes.len(), 1);
                assert_eq!(eligible_scenes[0], "scene-01");
                assert!(exhausted_scenes.is_empty());
            }
            other => panic!("expected Approved when offline tests pass, got {:?}", other),
        }
    }

    #[test]
    fn gate_only_includes_generated_scenes_in_eligible() {
        let m = map_with_clip();
        // Default builder produces a Clip scene; don't override it.
        // No Generated scenes → eligible should be empty even when
        // offline tests pass.
        let b = Brief { scene_count: Some(1), ..Brief::default() };
        let d = build_draft(&m, &b, 0).unwrap();
        let counter = GenAttemptCounter::new();
        let cfg = IterateGateConfig::default();
        let outcome = gen_gate(&d, &m, &default_test_pack(), &counter, &cfg);
        match outcome {
            GateOutcome::Approved { eligible_scenes, .. } => assert!(eligible_scenes.is_empty()),
            other => panic!("expected Approved with empty eligible, got {:?}", other),
        }
    }

    // ---------- Step 2 invariant: per-scene attempt cap ----------

    #[test]
    fn attempt_counter_tracks_per_scene() {
        let counter = GenAttemptCounter::new();
        assert_eq!(counter.attempts("s1"), 0);
        assert_eq!(counter.record_attempt("s1"), 1);
        assert_eq!(counter.record_attempt("s1"), 2);
        assert_eq!(counter.attempts("s1"), 2);
        // Other scenes unaffected.
        assert_eq!(counter.attempts("s2"), 0);
    }

    #[test]
    fn attempt_counter_reset_clears_specific_scene() {
        let counter = GenAttemptCounter::new();
        counter.record_attempt("s1");
        counter.record_attempt("s2");
        counter.reset("s1");
        assert_eq!(counter.attempts("s1"), 0);
        assert_eq!(counter.attempts("s2"), 1);
    }

    #[test]
    fn fourth_attempt_routes_scene_to_exhausted() {
        let m = map_with_clip();
        let d = draft_with_one_gen_scene();
        let counter = GenAttemptCounter::new();
        let cfg = IterateGateConfig {
            max_gen_attempts_per_scene: 3, ..IterateGateConfig::default()
        };

        // Record 3 attempts — at the cap.
        for _ in 0..3 { counter.record_attempt("scene-01"); }

        // Fourth check: the gate should mark scene-01 as exhausted,
        // not eligible. (PRD: per-scene gen attempt counter capped at
        // 3; fourth attempt triggers fallback.)
        let outcome = gen_gate(&d, &m, &default_test_pack(), &counter, &cfg);
        match outcome {
            GateOutcome::Approved { eligible_scenes, exhausted_scenes } => {
                assert!(eligible_scenes.is_empty(), "exhausted scene should not be eligible");
                assert_eq!(exhausted_scenes, vec!["scene-01".to_string()]);
            }
            other => panic!("expected Approved with exhausted scene, got {:?}", other),
        }
    }

    #[test]
    fn first_three_attempts_remain_eligible() {
        let m = map_with_clip();
        let d = draft_with_one_gen_scene();
        let counter = GenAttemptCounter::new();
        let cfg = IterateGateConfig {
            max_gen_attempts_per_scene: 3, ..IterateGateConfig::default()
        };

        for n in 0..3 {
            // Before recording attempt n+1, the gate sees `n` attempts
            // → still under the cap → eligible.
            let outcome = gen_gate(&d, &m, &default_test_pack(), &counter, &cfg);
            match outcome {
                GateOutcome::Approved { eligible_scenes, exhausted_scenes } => {
                    assert_eq!(eligible_scenes, vec!["scene-01".to_string()],
                               "attempt {} should still be eligible", n + 1);
                    assert!(exhausted_scenes.is_empty());
                }
                other => panic!("attempt {}: expected Approved, got {:?}", n + 1, other),
            }
            counter.record_attempt("scene-01");
        }
    }

    // ---------- Step 3 invariant: cheap-iterate-first reduces calls ----------

    #[test]
    fn cheap_iterate_first_reduces_gen_calls_vs_naive() {
        // Naive: each iterate cycle calls gen unconditionally → 5
        // attempts, 5 gen calls.
        // Cheap-first: gate blocks until offline tests pass. If we
        // simulate 4 iterates with failing tests + 1 with passing,
        // only the last iterate reaches gen → 1 gen call.
        let m = map_with_clip();
        let d = draft_with_one_gen_scene();

        let pass = always_pass();
        let fail_pack = || {
            let mut p = default_test_pack();
            p.push(always_fail());
            p
        };
        let pass_pack = || {
            let mut p = default_test_pack();
            p.push(CompositionalTest {
                name: pass.name.clone(),
                kind: pass.kind,
                predicate: Box::new(|_d| Ok(())),
            });
            p
        };

        let counter_cheap = GenAttemptCounter::new();
        let cfg = IterateGateConfig::default();

        let mut cheap_gen_calls = 0;
        for iter in 0..5 {
            let tests = if iter < 4 { fail_pack() } else { pass_pack() };
            let outcome = gen_gate(&d, &m, &tests, &counter_cheap, &cfg);
            if let GateOutcome::Approved { eligible_scenes, .. } = outcome {
                if !eligible_scenes.is_empty() {
                    cheap_gen_calls += 1;
                    counter_cheap.record_attempt("scene-01");
                }
            }
        }

        // Naive baseline: 5 iterates, 5 calls (no gate).
        let naive_gen_calls = 5;

        assert!(cheap_gen_calls < naive_gen_calls,
                "cheap-iterate should reduce calls: cheap={}, naive={}",
                cheap_gen_calls, naive_gen_calls);
        assert_eq!(cheap_gen_calls, 1);
    }

    // ---------- Exhaustion fallback application ----------

    #[test]
    fn apply_exhaustion_fallback_holdstill_converts_to_still() {
        let mut scene = draft_with_one_gen_scene().scenes.into_iter().next().unwrap();
        apply_exhaustion_fallback(&mut scene, &FallbackKind::HoldStill);
        assert!(matches!(scene.source, SceneSource::Still { .. }));
    }

    #[test]
    fn apply_exhaustion_fallback_use_real_asset_swaps_to_clip() {
        let mut scene = draft_with_one_gen_scene().scenes.into_iter().next().unwrap();
        apply_exhaustion_fallback(&mut scene,
            &FallbackKind::UseRealAsset { asset_id: "fallback-asset".into() });
        match &scene.source {
            SceneSource::Clip { asset_id, .. } => assert_eq!(asset_id, "fallback-asset"),
            other => panic!("expected Clip, got {:?}", other),
        }
    }

    #[test]
    fn apply_exhaustion_fallback_skip_scene_zeroes_duration() {
        let mut scene = draft_with_one_gen_scene().scenes.into_iter().next().unwrap();
        apply_exhaustion_fallback(&mut scene, &FallbackKind::SkipScene);
        assert_eq!(scene.duration_ms, 0);
    }

    #[test]
    fn apply_exhaustion_fallback_downgrade_provider_swaps_provider_field() {
        let mut scene = draft_with_one_gen_scene().scenes.into_iter().next().unwrap();
        apply_exhaustion_fallback(&mut scene,
            &FallbackKind::DowngradeProvider { provider: "html".into() });
        if let SceneSource::Generated { spec, .. } = &scene.source {
            assert_eq!(spec.provider.as_deref(), Some("html"));
        } else {
            panic!("expected Generated still");
        }
    }
}
