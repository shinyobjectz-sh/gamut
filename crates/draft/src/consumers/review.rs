//! Agent compositional review hook.
//!
//! When the agent reviews a draft (its own or a user's video), it
//! queries the engine for a digest + runs the default test pack +
//! agent-authored tests. Failures surface as actionable diagnostics —
//! specific bbox + score + suggestion, never just "composition is bad".
//!
//! No vision-LLM screenshots in scope — the digest is the input, every
//! diagnostic is structural.

use serde::{Deserialize, Serialize};

use colorwave_compose::digest::CompositionalDigest;
use colorwave_compose::test_runner::{run_tests, CompositionalTest, TestReport, TestResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewReport {
    pub passed:     bool,
    /// One row per test; passes appear here too so the agent can show
    /// "what did pass" in addition to "what failed".
    pub rows:       Vec<ReviewRow>,
    /// Composition score at-a-glance.
    pub scores:     ReviewScores,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewRow {
    pub test_name:  String,
    pub passed:     bool,
    pub diagnostic: Option<String>,
    /// Actionable suggestion the agent surfaces to the user.
    /// `None` for passing tests; populated on failure.
    pub suggestion: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ReviewScores {
    pub balance:            f32,
    pub thirds:             f32,
    pub contrast:           f32,
    pub busyness:           f32,
    pub headroom:           f32,
    pub subject_prominence: f32,
}

impl From<&CompositionalDigest> for ReviewScores {
    fn from(d: &CompositionalDigest) -> Self {
        let s = &d.scores;
        Self {
            balance: s.balance, thirds: s.thirds, contrast: s.contrast,
            busyness: s.busyness, headroom: s.headroom,
            subject_prominence: s.subject_prominence,
        }
    }
}

/// Run a compositional review against a digest. Wraps `run_tests` and
/// converts each `TestResult` into a `ReviewRow` with an actionable
/// suggestion attached on failure.
pub fn review_clip(
    digest: &CompositionalDigest,
    tests:  &[CompositionalTest],
) -> ReviewReport {
    let report = run_tests(digest, tests);
    rows_from_report(&report, digest)
}

fn rows_from_report(report: &TestReport, digest: &CompositionalDigest) -> ReviewReport {
    let rows: Vec<ReviewRow> = report.results.iter().map(|r| ReviewRow {
        test_name:  r.name.clone(),
        passed:     r.passed,
        diagnostic: r.diagnostic.clone(),
        suggestion: if r.passed { None } else { Some(suggestion_for(r, digest)) },
    }).collect();

    ReviewReport {
        passed: report.all_passed(),
        rows,
        scores: ReviewScores::from(digest),
    }
}

/// Map a failure into a specific, actionable suggestion. The PRD's
/// rule: "diagnostics include specific bbox + score + suggestion (not
/// just 'composition is bad')". We dispatch on test name prefix to
/// surface tailored suggestions for known check categories; unknown
/// tests fall through to a generic but still specific format.
fn suggestion_for(r: &TestResult, d: &CompositionalDigest) -> String {
    let s = &d.scores;
    if r.name.contains("balance") {
        return format!(
            "balance score {:.2} is below the floor; redistribute edge mass left↔right (currently the heavier side has ~{:.0}% of the edges). Move overlay opposite the heavy side.",
            s.balance,
            (1.0 - s.balance) * 100.0,
        );
    }
    if r.name.contains("thirds") {
        return format!(
            "thirds alignment {:.2} is weak; reposition the subject onto the 1/3 or 2/3 vertical line. Subject prominence is {:.2} — the engine knows where it is and can suggest a crop offset.",
            s.thirds, s.subject_prominence,
        );
    }
    if r.name.contains("contrast") {
        return format!(
            "contrast {:.2} is below comfortable readability; consider darkening the foreground or adding a halo (the halo solver returns the minimum lift needed).",
            s.contrast,
        );
    }
    if r.name.contains("headroom") {
        return format!(
            "headroom {:.2} indicates clutter at the top of the frame; either crop higher or move overlay/title down.",
            s.headroom,
        );
    }
    if r.name.contains("subject_prominence") {
        return format!(
            "subject prominence {:.2} is too low; the foreground depth band isn't carrying enough of the frame. Tighten the crop or move the subject closer to camera.",
            s.subject_prominence,
        );
    }
    if r.name.contains("transitions") {
        return format!(
            "transition pass failed: {}. Re-run the transition detector with looser thresholds, or hand-edit the transition list.",
            r.diagnostic.as_deref().unwrap_or("(no diagnostic)"),
        );
    }
    if r.name.contains("stage:") {
        return format!(
            "stage map check failed: {}. Verify the depth map upsampled correctly and that the variance kernel covers the subject region.",
            r.diagnostic.as_deref().unwrap_or("(no diagnostic)"),
        );
    }
    // Generic fallback — include the test name + diagnostic so the
    // agent can still act, never a vague "composition is bad".
    format!(
        "{} failed: {}. Inspect the digest at width={}, height={} and adjust the responsible signal.",
        r.name,
        r.diagnostic.as_deref().unwrap_or("(no diagnostic)"),
        d.width, d.height,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use colorwave_compose::digest::{CompositionScores, DigestSource, ENGINE_VERSION};
    use colorwave_compose::frame::AspectRatio;
    use colorwave_compose::stage::StageMap;
    use colorwave_compose::test_runner::{default_test_pack, CompositionalTest, TestKind};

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

    fn fail_named(name: &str, msg: &str) -> CompositionalTest {
        let m = msg.to_string();
        let n = name.to_string();
        CompositionalTest {
            name: n,
            kind: TestKind::AgentAuthored,
            predicate: Box::new(move |_d| Err(m.clone())),
        }
    }

    #[test]
    fn review_passes_on_clean_digest() {
        let r = review_clip(&ok_digest(), &default_test_pack());
        assert!(r.passed);
        assert!(r.rows.iter().all(|row| row.passed && row.suggestion.is_none()));
    }

    #[test]
    fn review_attaches_specific_balance_suggestion() {
        let mut d = ok_digest();
        d.scores.balance = 0.12;
        let tests = vec![fail_named("agent:balance_floor", "balance below 0.5")];
        let r = review_clip(&d, &tests);
        assert!(!r.passed);
        let row = &r.rows[0];
        assert!(!row.passed);
        let sug = row.suggestion.as_deref().unwrap();
        assert!(sug.contains("0.12"));
        assert!(sug.contains("redistribute"));
    }

    #[test]
    fn review_attaches_specific_thirds_suggestion() {
        let mut d = ok_digest();
        d.scores.thirds = 0.20;
        d.scores.subject_prominence = 0.65;
        let tests = vec![fail_named("agent:thirds_floor", "subject not on thirds")];
        let r = review_clip(&d, &tests);
        let sug = r.rows[0].suggestion.as_deref().unwrap();
        assert!(sug.contains("thirds"));
        assert!(sug.contains("0.20"));
        assert!(sug.contains("0.65"));
    }

    #[test]
    fn review_attaches_specific_contrast_suggestion() {
        let mut d = ok_digest();
        d.scores.contrast = 0.07;
        let tests = vec![fail_named("agent:contrast_floor", "")];
        let r = review_clip(&d, &tests);
        let sug = r.rows[0].suggestion.as_deref().unwrap();
        assert!(sug.contains("contrast"));
        assert!(sug.contains("0.07"));
        assert!(sug.contains("halo"));
    }

    #[test]
    fn review_falls_back_to_generic_with_test_name_and_diagnostic() {
        let tests = vec![fail_named("agent:novel_check", "specific reason here")];
        let r = review_clip(&ok_digest(), &tests);
        let sug = r.rows[0].suggestion.as_deref().unwrap();
        // Even the fallback must include the test name + diagnostic
        // — never a vague "composition is bad".
        assert!(sug.contains("agent:novel_check"));
        assert!(sug.contains("specific reason here"));
        assert!(!sug.contains("composition is bad"));
    }

    #[test]
    fn review_includes_score_snapshot() {
        let mut d = ok_digest();
        d.scores.balance = 0.42;
        d.scores.thirds  = 0.91;
        let r = review_clip(&d, &default_test_pack());
        assert!((r.scores.balance - 0.42).abs() < 1e-6);
        assert!((r.scores.thirds - 0.91).abs() < 1e-6);
    }

    #[test]
    fn review_report_round_trips_through_json() {
        let r = review_clip(&ok_digest(), &default_test_pack());
        let s = serde_json::to_string(&r).unwrap();
        let _back: ReviewReport = serde_json::from_str(&s).unwrap();
    }

    #[test]
    fn review_passes_show_in_rows_alongside_failures() {
        // Mix of passes + failures → the agent sees both, not just failures.
        let tests = vec![
            CompositionalTest {
                name: "agent:always_pass".into(),
                kind: TestKind::AgentAuthored,
                predicate: Box::new(|_d| Ok(())),
            },
            fail_named("agent:always_fail", "synthetic"),
        ];
        let r = review_clip(&ok_digest(), &tests);
        let pass_row = r.rows.iter().find(|r| r.test_name == "agent:always_pass").unwrap();
        let fail_row = r.rows.iter().find(|r| r.test_name == "agent:always_fail").unwrap();
        assert!(pass_row.passed && pass_row.suggestion.is_none());
        assert!(!fail_row.passed && fail_row.suggestion.is_some());
        assert!(!r.passed); // overall fails because one fails
    }
}
