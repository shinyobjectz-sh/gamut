//! Test runner + the `test!()` macro the agent emits.
//!
//! A compositional test is a typed predicate over a `CompositionalDigest`.
//! The agent compiles intent ("the subject is in the lower-third"; "no
//! caption occludes a foreground cell") into one of these and ships the
//! batch alongside its draft. The runner executes them, surfaces
//! diagnostics, and exits non-zero on any failure — that's what makes
//! them first-class artifacts rather than free-form prose checks.
//!
//! The `default_test_pack` is the floor of safety checks the agent
//! cannot opt out of (matches the "default test pack" risk mitigation
//! in the PRD: agent can write weaker tests, but can't unilaterally
//! drop these).

use std::fmt;

use crate::digest::CompositionalDigest;
use crate::stage::Salience;

/// One compositional test. A predicate that returns `Ok(())` on pass
/// and `Err(diagnostic)` on fail. Diagnostics are human-readable AND
/// structured-enough that the agent can act on them without
/// re-prompting (e.g. "balance=0.12 is below floor 0.5; redistribute
/// edge mass left-to-right").
pub struct CompositionalTest {
    pub name: String,
    pub kind: TestKind,
    pub predicate: Box<dyn Fn(&CompositionalDigest) -> Result<(), String> + Send + Sync>,
}

/// Whether a test is a default-pack member or agent-authored. The
/// runner won't let an agent-authored set be submitted without the
/// default pack; that's the PRD's "agent can't unilaterally remove"
/// guarantee.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestKind {
    DefaultPack,
    AgentAuthored,
}

impl fmt::Debug for CompositionalTest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompositionalTest")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct TestResult {
    pub name:       String,
    pub kind:       TestKind,
    pub passed:     bool,
    pub diagnostic: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct TestReport {
    pub results: Vec<TestResult>,
}

impl TestReport {
    pub fn pass_count(&self) -> usize {
        self.results.iter().filter(|r| r.passed).count()
    }
    pub fn fail_count(&self) -> usize {
        self.results.iter().filter(|r| !r.passed).count()
    }
    pub fn all_passed(&self) -> bool {
        self.results.iter().all(|r| r.passed)
    }
    pub fn failures(&self) -> impl Iterator<Item = &TestResult> {
        self.results.iter().filter(|r| !r.passed)
    }
    /// Exit-code semantics for CLI use: 0 = all green; 1 = at least one
    /// failure. Matches conventional `cargo test` / pytest behaviour so
    /// CI wiring is identical across languages.
    pub fn exit_code(&self) -> i32 {
        if self.all_passed() { 0 } else { 1 }
    }
    /// bd-friendly diagnostic dump. Each failure becomes one line
    /// suitable for pasting into a bd issue's notes section. The agent
    /// uses this verbatim — no further parsing required.
    pub fn bd_diagnostic(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "Compositional tests: {} pass, {} fail (of {} total)\n",
            self.pass_count(), self.fail_count(), self.results.len()
        ));
        for r in self.failures() {
            out.push_str(&format!(
                "  ✗ {} [{:?}]: {}\n",
                r.name,
                r.kind,
                r.diagnostic.as_deref().unwrap_or("(no diagnostic)"),
            ));
        }
        out
    }
}

/// Run a batch of tests against a digest. Returns the report; the caller
/// decides whether to surface, log, or fail-on-it.
pub fn run_tests(
    digest: &CompositionalDigest,
    tests:  &[CompositionalTest],
) -> TestReport {
    let mut results = Vec::with_capacity(tests.len());
    for t in tests {
        let r = (t.predicate)(digest);
        results.push(TestResult {
            name: t.name.clone(),
            kind: t.kind,
            passed: r.is_ok(),
            diagnostic: r.err(),
        });
    }
    TestReport { results }
}

/// `test!(name, |digest| { … })` — sugar for building an
/// AgentAuthored test. The body runs against the digest binding and
/// returns either `Ok(())` or `Err(String)`.
#[macro_export]
macro_rules! test {
    ($name:expr, |$d:ident| $body:expr) => {
        $crate::test_runner::CompositionalTest {
            name: $name.to_string(),
            kind: $crate::test_runner::TestKind::AgentAuthored,
            predicate: Box::new(|$d: &$crate::digest::CompositionalDigest| -> Result<(), String> {
                $body
            }),
        }
    };
}

/// Internal helper used by `default_test_pack`. Same shape as `test!`
/// but tags the kind as `DefaultPack`.
fn pack_test(
    name: &str,
    pred: impl Fn(&CompositionalDigest) -> Result<(), String> + Send + Sync + 'static,
) -> CompositionalTest {
    CompositionalTest {
        name: name.to_string(),
        kind: TestKind::DefaultPack,
        predicate: Box::new(pred),
    }
}

/// The default test pack — safety checks the agent cannot unilaterally
/// drop. These guard the floor of "produces a sensible-looking digest";
/// agent-authored tests refine on top.
pub fn default_test_pack() -> Vec<CompositionalTest> {
    vec![
        pack_test("digest:has_engine_version", |d| {
            if d.engine_version == 0 {
                Err("engine_version is 0 — digest must be tagged with the version it was produced by".into())
            } else { Ok(()) }
        }),
        pack_test("digest:nonzero_dimensions", |d| {
            if d.width == 0 || d.height == 0 {
                Err(format!("digest dimensions must be non-zero, got {}x{}", d.width, d.height))
            } else { Ok(()) }
        }),
        pack_test("scores:in_unit_range", |d| {
            for (name, v) in [
                ("balance", d.scores.balance),
                ("thirds",  d.scores.thirds),
                ("contrast", d.scores.contrast),
                ("busyness", d.scores.busyness),
                ("headroom", d.scores.headroom),
                ("subject_prominence", d.scores.subject_prominence),
            ] {
                if !v.is_finite() || v < 0.0 || v > 1.0 {
                    return Err(format!("score {name}={v} out of [0, 1]"));
                }
            }
            Ok(())
        }),
        pack_test("stage:cells_match_grid", |d| {
            let expected = (d.stage.cols * d.stage.rows) as usize;
            if d.stage.cells.len() != expected {
                return Err(format!(
                    "stage.cells.len()={} but cols*rows={}",
                    d.stage.cells.len(), expected,
                ));
            }
            Ok(())
        }),
        pack_test("stage:has_signal_unless_blank", |d| {
            // A non-blank scene (any non-zero score) must have at least
            // one non-Quiet stage cell. Catches "the engine ran but the
            // stage map didn't actually populate" failure modes.
            let any_score = d.scores.contrast > 0.05 || d.scores.busyness > 0.05;
            if !any_score { return Ok(()); }
            let any_signal = d.stage.cells.iter().any(|c| c.salience != Salience::Quiet);
            if !any_signal {
                return Err("scene has visible content but every stage cell is Quiet".into());
            }
            Ok(())
        }),
        pack_test("transitions:time_ordered", |d| {
            for w in d.transitions.windows(2) {
                if w[0].at_sec > w[1].at_sec {
                    return Err(format!(
                        "transitions out of order: {:.3}s before {:.3}s",
                        w[0].at_sec, w[1].at_sec
                    ));
                }
            }
            Ok(())
        }),
        pack_test("transitions:confidence_in_unit_range", |d| {
            for ev in &d.transitions {
                if !ev.confidence.is_finite() || ev.confidence < 0.0 || ev.confidence > 1.0 {
                    return Err(format!("transition {:?} has confidence {} out of [0,1]", ev.kind, ev.confidence));
                }
            }
            Ok(())
        }),
    ]
}

/// Helper: combine the default pack with agent tests, in default-first
/// order. The runner's contract is "default pack always runs"; the
/// agent's authored tests are appended (and never replace).
pub fn assemble(agent: Vec<CompositionalTest>) -> Vec<CompositionalTest> {
    let mut out = default_test_pack();
    out.extend(agent);
    out
}

/// Sanity-check that the agent's submission can't drop a default-pack
/// member by name. The runner enforces "names from the default pack
/// are reserved" — agent tests with a colliding name are rejected.
pub fn validate_agent_tests(agent: &[CompositionalTest]) -> Result<(), String> {
    use std::collections::HashSet;
    let reserved: HashSet<String> = default_test_pack().into_iter().map(|t| t.name).collect();
    for t in agent {
        if reserved.contains(&t.name) {
            return Err(format!("test name '{}' collides with a default-pack name (reserved)", t.name));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::digest::{CompositionScores, CompositionalDigest, DigestSource, ENGINE_VERSION};
    use crate::frame::AspectRatio;
    use crate::stage::StageMap;

    fn ok_digest() -> CompositionalDigest {
        CompositionalDigest {
            width: 48, height: 27, ar: AspectRatio::R16x9,
            stage: StageMap::empty(3, 3),
            scores: CompositionScores {
                balance: 0.5, thirds: 0.5, contrast: 0.0,
                busyness: 0.0, headroom: 1.0, subject_prominence: 0.0,
            },
            transitions: Vec::new(),
            suggested_halo: None,
            source: DigestSource::Pixels,
            engine_version: ENGINE_VERSION,
        }
    }

    #[test]
    fn default_pack_passes_on_ok_digest() {
        let r = run_tests(&ok_digest(), &default_test_pack());
        assert!(r.all_passed(), "default pack should pass on a clean digest, got {:?}", r);
        assert_eq!(r.exit_code(), 0);
    }

    #[test]
    fn default_pack_catches_zero_dimensions() {
        let mut d = ok_digest();
        d.width = 0;
        let r = run_tests(&d, &default_test_pack());
        assert!(!r.all_passed());
        assert_eq!(r.exit_code(), 1);
        let f = r.failures().next().expect("expected at least one failure");
        assert!(f.diagnostic.as_ref().unwrap().contains("0x27"));
    }

    #[test]
    fn default_pack_catches_out_of_range_score() {
        let mut d = ok_digest();
        d.scores.contrast = 1.5;
        let r = run_tests(&d, &default_test_pack());
        assert!(!r.all_passed());
        assert!(r.failures().any(|f| f.name == "scores:in_unit_range"));
    }

    #[test]
    fn default_pack_catches_nan() {
        let mut d = ok_digest();
        d.scores.balance = f32::NAN;
        let r = run_tests(&d, &default_test_pack());
        assert!(!r.all_passed());
    }

    #[test]
    fn default_pack_catches_unsorted_transitions() {
        use crate::transitions::{Transition, TransitionEvent};
        let mut d = ok_digest();
        d.transitions = vec![
            TransitionEvent { kind: Transition::HardCut, at_sec: 5.0, confidence: 0.9, frame_a: 150, frame_b: 151 },
            TransitionEvent { kind: Transition::HardCut, at_sec: 1.0, confidence: 0.9, frame_a: 30,  frame_b: 31  },
        ];
        let r = run_tests(&d, &default_test_pack());
        assert!(r.failures().any(|f| f.name == "transitions:time_ordered"));
    }

    #[test]
    fn agent_tests_run_alongside_default_pack() {
        let agent = vec![
            test!("agent:contrast_floor", |d| {
                if d.scores.contrast < 0.0 { Err("negative contrast".into()) } else { Ok(()) }
            }),
        ];
        validate_agent_tests(&agent).expect("agent test names should not collide");
        let combined = assemble(agent);
        // Default pack is always first; agent's test runs after.
        assert!(combined.iter().any(|t| t.kind == TestKind::DefaultPack));
        assert!(combined.iter().any(|t| t.kind == TestKind::AgentAuthored));
        let r = run_tests(&ok_digest(), &combined);
        assert!(r.all_passed());
    }

    #[test]
    fn agent_cant_shadow_default_pack_test_name() {
        // An agent test that collides with a default-pack name is rejected
        // — this is the structural enforcement of "agent can't drop
        // default pack" from the PRD.
        let bad = vec![
            test!("scores:in_unit_range", |_d| Ok(())),
        ];
        let v = validate_agent_tests(&bad);
        assert!(v.is_err(), "expected validation to reject reserved name");
        assert!(v.unwrap_err().contains("scores:in_unit_range"));
    }

    #[test]
    fn bd_diagnostic_format_lists_failures() {
        let agent = vec![
            test!("agent:rule_a", |_d| Err("balance below 0.5; redistribute edge mass".into())),
            test!("agent:rule_b", |_d| Ok(())),
        ];
        let r = run_tests(&ok_digest(), &assemble(agent));
        let s = r.bd_diagnostic();
        assert!(s.contains("agent:rule_a"));
        assert!(s.contains("redistribute edge mass"));
        // Passes are not echoed; only failures.
        assert!(!s.contains("agent:rule_b"));
    }

    #[test]
    fn agent_test_can_inspect_stage_map() {
        // Confirm the test! macro gives the body real access to digest
        // internals — not just scores.
        let tests = vec![
            test!("agent:has_centre_cell", |d| {
                if d.stage.cols >= 2 && d.stage.rows >= 2 {
                    let _c = d.stage.cell(d.stage.cols / 2, d.stage.rows / 2);
                    Ok(())
                } else {
                    Err("stage map too small".into())
                }
            }),
        ];
        let r = run_tests(&ok_digest(), &tests);
        assert!(r.all_passed());
    }
}
