//! Drafting agent loop.
//!
//! The driver: build draft → render wireframe → run tests → if pass,
//! return; if fail, hand the diagnostic to a `DraftAgent` and let it
//! propose a revision. Hard caps from the PRD: 3 attempts before
//! ask, 10 absolute. The "agent" itself is a trait — this module
//! ships the loop machinery and a couple of simple impls; the real
//! LLM-backed agent lives at a higher layer that this module doesn't
//! depend on.

use colorwave_compose::digest::CompositionalDigest;
use colorwave_compose::frame::AspectRatio;
use colorwave_compose::scene_graph::from_scene_graph;
use colorwave_compose::test_runner::{assemble, run_tests, CompositionalTest, TestReport};

use crate::asset_map::AssetMap;
use crate::brief::Brief;
use crate::builder::{build_draft, BuildError};
use crate::draft::Draft;
use crate::wireframe::wireframe_for_draft;

/// How the loop handles failures it can't auto-revise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentMode {
    /// Auto-commit on first all-green; iterate silently on failure.
    AutoCommitOnPass,
    /// Default. Iterate up to `max_attempts_before_ask`; if still
    /// failing, surface a question and stop.
    AskOnFailure,
    /// Always ask before committing, even on first-iteration pass.
    AlwaysAsk,
}

/// Hard caps the loop enforces. The PRD pins these defaults.
#[derive(Debug, Clone, Copy)]
pub struct LoopConfig {
    pub mode: AgentMode,
    pub max_attempts_before_ask: u32,
    pub absolute_max_attempts:   u32,
}

impl Default for LoopConfig {
    fn default() -> Self {
        Self {
            mode: AgentMode::AskOnFailure,
            max_attempts_before_ask: 3,
            absolute_max_attempts:   10,
        }
    }
}

/// One iteration's view: the current draft, the report on it, the
/// attempt number (1-indexed). Agent inspects this and proposes a
/// revision (or gives up with a structured question).
#[derive(Debug)]
pub struct IterationView<'a> {
    pub draft:    &'a Draft,
    pub report:   &'a TestReport,
    pub attempt:  u32,
}

/// What the agent proposes after seeing an `IterationView`.
#[derive(Debug, Clone)]
pub enum Revision {
    /// A new draft to test.
    Updated(Draft),
    /// The agent can't fix this without user input. The string is the
    /// question to surface — must be specific (not "couldn't compose").
    AskUser(String),
    /// The agent gives up.
    GiveUp(String),
}

pub trait DraftAgent {
    fn revise(&self, view: &IterationView) -> Revision;
}

/// What the loop returns. Distinct variants for "success after N",
/// "asked the user", and "hit absolute cap".
#[derive(Debug)]
pub enum LoopOutcome {
    /// All tests passed; here's the final draft + the report.
    Passed { draft: Draft, attempts: u32, final_report: TestReport },
    /// The agent surfaced a question to the user. The string is
    /// human-readable; the loop did not commit.
    AskUser { question: String, last_draft: Draft, last_report: TestReport, attempts: u32 },
    /// Hit the absolute cap. The draft is the most recent attempt.
    HitCap { last_draft: Draft, last_report: TestReport },
    /// Setup error (build_draft failed before iteration even began).
    BuildFailed(BuildError),
}

/// Run the loop over a draft + agent. The provided `agent_tests` are
/// the agent's bespoke tests; the default pack is always assembled
/// in front (cannot be dropped — see test_runner::assemble).
pub fn run_loop(
    asset_map:   &AssetMap,
    brief:       &Brief,
    agent_tests: Vec<CompositionalTest>,
    agent:       &dyn DraftAgent,
    cfg:         LoopConfig,
    now_secs:    i64,
) -> LoopOutcome {
    let mut draft = match build_draft(asset_map, brief, now_secs) {
        Ok(d) => d,
        Err(e) => return LoopOutcome::BuildFailed(e),
    };

    let tests = assemble(agent_tests);
    let mut last_report = test_draft(&draft, asset_map, &tests);
    let mut attempts: u32 = 1;

    loop {
        // Mode decides whether a green report ends the loop.
        if last_report.all_passed() {
            match cfg.mode {
                AgentMode::AutoCommitOnPass | AgentMode::AskOnFailure => {
                    return LoopOutcome::Passed { draft, attempts, final_report: last_report };
                }
                AgentMode::AlwaysAsk => {
                    return LoopOutcome::AskUser {
                        question: "Tests pass — commit this draft?".into(),
                        last_draft: draft, last_report, attempts,
                    };
                }
            }
        }

        // Failure path. Hard caps:
        if attempts >= cfg.absolute_max_attempts {
            return LoopOutcome::HitCap { last_draft: draft, last_report };
        }
        if attempts >= cfg.max_attempts_before_ask
           && cfg.mode == AgentMode::AskOnFailure {
            // Surface a structured question. The agent gets the last
            // diagnostic so it can compose a specific ask, not a vague
            // "couldn't compose".
            let view = IterationView { draft: &draft, report: &last_report, attempt: attempts };
            let revision = agent.revise(&view);
            return match revision {
                Revision::AskUser(q) | Revision::GiveUp(q) => LoopOutcome::AskUser {
                    question: q,
                    last_draft: draft,
                    last_report,
                    attempts,
                },
                Revision::Updated(_) => {
                    // Agent wants to keep iterating but we're past the
                    // max-before-ask threshold. Surface the failures
                    // verbatim as a question — this is the "specific
                    // human-readable question, not vague" rule.
                    LoopOutcome::AskUser {
                        question: bd_diagnostic_as_question(&last_report),
                        last_draft: draft,
                        last_report,
                        attempts,
                    }
                }
            };
        }

        // Try to revise.
        let view = IterationView { draft: &draft, report: &last_report, attempt: attempts };
        match agent.revise(&view) {
            Revision::Updated(new_draft) => {
                draft = new_draft;
                last_report = test_draft(&draft, asset_map, &tests);
                attempts += 1;
            }
            Revision::AskUser(q) | Revision::GiveUp(q) => {
                return LoopOutcome::AskUser {
                    question: q, last_draft: draft, last_report, attempts,
                };
            }
        }
    }
}

/// Render a draft to wireframe SceneGraphs (one per scene), build a
/// digest for each, run the test pack against each, and aggregate the
/// reports into a single combined report. A failure on any scene is
/// a failure overall (the draft only ships when every scene's digest
/// passes the floor).
fn test_draft(draft: &Draft, asset_map: &AssetMap, tests: &[CompositionalTest]) -> TestReport {
    let ar = draft.aspect_ratios.first()
        .and_then(|s| ar_from_str(s))
        .unwrap_or(AspectRatio::R16x9);
    let graphs = wireframe_for_draft(draft, asset_map, ar);
    let mut combined = TestReport::default();
    for (i, g) in graphs.iter().enumerate() {
        let digest: CompositionalDigest = from_scene_graph(g);
        let r = run_tests(&digest, tests);
        for mut result in r.results {
            // Tag scene index into the test name so failures point at
            // a specific scene without losing the original test name.
            result.name = format!("scene-{:02}/{}", i + 1, result.name);
            combined.results.push(result);
        }
    }
    combined
}

fn ar_from_str(s: &str) -> Option<AspectRatio> {
    match s {
        "16x9" | "16:9" => Some(AspectRatio::R16x9),
        "9x16" | "9:16" => Some(AspectRatio::R9x16),
        "1x1"  | "1:1"  => Some(AspectRatio::R1x1),
        "4x5"  | "4:5"  => Some(AspectRatio::R4x5),
        _               => None,
    }
}

/// Compose a paste-ready human question from a failure report. Used
/// when the loop hits its ask threshold and the agent's revise()
/// didn't return a specific question.
fn bd_diagnostic_as_question(report: &TestReport) -> String {
    let mut s = String::from("Drafting hit the iterate cap with these failures:\n\n");
    s.push_str(&report.bd_diagnostic());
    s.push_str("\nHow should I proceed? (revise the brief? swap an asset? skip the failing scene?)");
    s
}

// ---------------------------------------------------------------------------
// Test-only agent impls — exercise the loop without an LLM in scope.
// Real consumers ship their own DraftAgent backed by the agent runtime.
// ---------------------------------------------------------------------------

/// An agent that always passes through the input draft unchanged.
/// Used in tests where the input draft is expected to pass on the
/// first iteration (so the agent's revise is never called).
pub struct PassthroughAgent;
impl DraftAgent for PassthroughAgent {
    fn revise(&self, view: &IterationView) -> Revision {
        Revision::AskUser(format!(
            "passthrough agent has no revision strategy; failures: {}",
            view.report.bd_diagnostic()
        ))
    }
}

/// An agent that revises by simply increasing the first scene's
/// duration. Useful for testing the iterate path — it's a reliable
/// way to mutate the draft so successive iterations differ.
#[cfg(test)]
pub struct DurationBumpAgent {
    pub bump_ms: u32,
}
#[cfg(test)]
impl DraftAgent for DurationBumpAgent {
    fn revise(&self, view: &IterationView) -> Revision {
        let mut d = view.draft.clone();
        if let Some(scene) = d.scenes.first_mut() {
            scene.duration_ms = scene.duration_ms.saturating_add(self.bump_ms);
        }
        Revision::Updated(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_map::{Asset, AssetKind};
    use colorwave_compose::test_runner::CompositionalTest;
    use colorwave_compose::test_runner::TestKind;

    fn map_with(assets: Vec<Asset>) -> AssetMap {
        AssetMap { version: 1, assets, ..AssetMap::default() }
    }
    fn clip(id: &str) -> Asset {
        Asset {
            id: id.into(), kind: AssetKind::Clip,
            path: format!("{id}.mp4").into(),
            duration_ms: Some(2500), aspect_ratio: None,
            tags: Vec::new(), source: None,
        }
    }

    /// An agent test that always passes — used to confirm the loop's
    /// success path. (Default pack passes on a clean wireframe digest;
    /// this just adds a hand-authored test alongside.)
    fn always_pass() -> CompositionalTest {
        CompositionalTest {
            name: "agent:trivially_true".into(),
            kind: TestKind::AgentAuthored,
            predicate: Box::new(|_d| Ok(())),
        }
    }

    /// An agent test that always fails — used to drive the iterate /
    /// ask paths.
    fn always_fail() -> CompositionalTest {
        CompositionalTest {
            name: "agent:trivially_false".into(),
            kind: TestKind::AgentAuthored,
            predicate: Box::new(|_d| Err("synthetic failure for testing".into())),
        }
    }

    #[test]
    fn auto_commit_on_first_pass() {
        let m = map_with(vec![clip("a"), clip("b")]);
        let b = Brief { scene_count: Some(2), ..Brief::default() };
        let outcome = run_loop(&m, &b, vec![always_pass()], &PassthroughAgent,
                               LoopConfig::default(), 0);
        match outcome {
            LoopOutcome::Passed { attempts, final_report, .. } => {
                assert_eq!(attempts, 1);
                assert!(final_report.all_passed());
            }
            other => panic!("expected Passed on clean draft, got {:?}", other),
        }
    }

    #[test]
    fn ask_on_failure_surfaces_specific_question() {
        let m = map_with(vec![clip("a")]);
        let b = Brief { scene_count: Some(1), ..Brief::default() };
        let outcome = run_loop(&m, &b, vec![always_fail()], &PassthroughAgent,
                               LoopConfig::default(), 0);
        match outcome {
            LoopOutcome::AskUser { question, .. } => {
                // The PRD's "specific human-readable question, not a
                // vague 'couldn't compose'" — the question must
                // mention something concrete.
                assert!(question.contains("synthetic failure")
                     || question.contains("trivially_false")
                     || question.contains("passthrough"),
                        "expected specific failure surfaced; got: {question}");
            }
            other => panic!("expected AskUser, got {:?}", other),
        }
    }

    #[test]
    fn duration_bump_agent_iterates_then_asks_at_cap() {
        // The bump agent never produces a passing draft (because
        // `agent:trivially_false` always fails), so the loop should
        // iterate up to max_attempts_before_ask and then escalate.
        let m = map_with(vec![clip("a")]);
        let b = Brief { scene_count: Some(1), ..Brief::default() };
        let agent = DurationBumpAgent { bump_ms: 100 };
        let cfg = LoopConfig {
            mode: AgentMode::AskOnFailure,
            max_attempts_before_ask: 3,
            absolute_max_attempts: 10,
        };
        let outcome = run_loop(&m, &b, vec![always_fail()], &agent, cfg, 0);
        match outcome {
            LoopOutcome::AskUser { attempts, .. } => {
                assert!(attempts <= 3, "should ask at or before attempt 3, got {attempts}");
            }
            other => panic!("expected AskUser at iterate cap, got {:?}", other),
        }
    }

    #[test]
    fn absolute_cap_enforced_in_other_modes() {
        // AutoCommitOnPass mode never asks — failures iterate forever
        // until the absolute cap. Confirm the cap fires.
        let m = map_with(vec![clip("a")]);
        let b = Brief { scene_count: Some(1), ..Brief::default() };
        let agent = DurationBumpAgent { bump_ms: 100 };
        let cfg = LoopConfig {
            mode: AgentMode::AutoCommitOnPass,
            max_attempts_before_ask: 999,
            absolute_max_attempts: 5,
        };
        let outcome = run_loop(&m, &b, vec![always_fail()], &agent, cfg, 0);
        match outcome {
            LoopOutcome::HitCap { .. } => {}
            other => panic!("expected HitCap, got {:?}", other),
        }
    }

    #[test]
    fn always_ask_mode_asks_even_on_pass() {
        let m = map_with(vec![clip("a")]);
        let b = Brief { scene_count: Some(1), ..Brief::default() };
        let cfg = LoopConfig {
            mode: AgentMode::AlwaysAsk,
            ..LoopConfig::default()
        };
        let outcome = run_loop(&m, &b, vec![always_pass()], &PassthroughAgent, cfg, 0);
        match outcome {
            LoopOutcome::AskUser { question, .. } => {
                assert!(question.contains("commit"));
            }
            other => panic!("expected AskUser in AlwaysAsk mode, got {:?}", other),
        }
    }

    #[test]
    fn build_failure_propagates() {
        // Empty asset map + no scene_count override → BuildError.
        let m = AssetMap::default();
        let b = Brief::default();
        let outcome = run_loop(&m, &b, vec![], &PassthroughAgent, LoopConfig::default(), 0);
        assert!(matches!(outcome, LoopOutcome::BuildFailed(_)));
    }

    #[test]
    fn report_tags_failures_with_scene_index() {
        // Confirm the per-scene failure-tagging works: a 3-scene draft
        // with always_fail should report 3 tagged failures.
        let m = map_with(vec![clip("a"), clip("b"), clip("c")]);
        let b = Brief { scene_count: Some(3), ..Brief::default() };
        let outcome = run_loop(&m, &b, vec![always_fail()], &PassthroughAgent,
                               LoopConfig::default(), 0);
        match outcome {
            LoopOutcome::AskUser { last_report, .. } => {
                let synth_failures: Vec<_> = last_report.failures()
                    .filter(|f| f.name.contains("trivially_false"))
                    .collect();
                assert_eq!(synth_failures.len(), 3, "expected one synthetic failure per scene");
                assert!(synth_failures.iter().any(|f| f.name.starts_with("scene-01")));
                assert!(synth_failures.iter().any(|f| f.name.starts_with("scene-02")));
                assert!(synth_failures.iter().any(|f| f.name.starts_with("scene-03")));
            }
            other => panic!("expected AskUser, got {:?}", other),
        }
    }

    #[test]
    fn ar_string_parses_canonical_forms() {
        assert_eq!(ar_from_str("16x9"), Some(AspectRatio::R16x9));
        assert_eq!(ar_from_str("16:9"), Some(AspectRatio::R16x9));
        assert_eq!(ar_from_str("9x16"), Some(AspectRatio::R9x16));
        assert_eq!(ar_from_str("1x1"),  Some(AspectRatio::R1x1));
        assert_eq!(ar_from_str("4x5"),  Some(AspectRatio::R4x5));
        assert_eq!(ar_from_str("nope"), None);
    }
}
