//! Scenario runner. Top-level driver that picks the right layer
//! (Surface / Pipeline / Vision), runs it, and emits a verdict.
//!
//! Layer is determined by the requested `--layer` flag and what the
//! scenario actually contains: a scenario without a rubric.md cannot
//! run Vision; a scenario without artifact expectations cannot run
//! Pipeline. The runner picks the highest layer the scenario
//! supports up to the requested cap.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::scenario::{Scenario, ScenarioId};
use crate::Layer;

/// Per-run knobs. Defaults match `verify-all.sh`'s posture: stop on
/// first failure unless `--keep-going`, capped at L2 unless `--vision`.
#[derive(Debug, Clone)]
pub struct RunOptions {
    pub layer: Layer,
    pub keep_going: bool,
    pub runs_dir: PathBuf,
    pub corpus_root: PathBuf,
    pub rubrics_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunOutcome {
    pub scenario: ScenarioId,
    pub layer: Layer,
    pub passed: bool,
    /// Path of the primary produced artifact, if any (relative to
    /// runs_dir). Always set for Pipeline+ runs.
    pub artifact: Option<PathBuf>,
    /// Vision verdict (only present for Vision runs).
    pub verdict: Option<crate::judge::Verdict>,
    pub messages: Vec<String>,
    pub duration_ms: u64,
}

/// Run a single scenario at the requested layer (or the highest
/// layer it supports, whichever is lower).
pub fn run_scenario(scenario: &Scenario, opts: &RunOptions) -> anyhow::Result<RunOutcome> {
    let started = std::time::Instant::now();
    let layer = effective_layer(scenario, opts.layer);
    let mut messages = Vec::new();

    let outcome = match layer {
        Layer::Surface => crate::surface::run(scenario, opts, &mut messages)?,
        Layer::Pipeline => crate::pipeline::run(scenario, opts, &mut messages)?,
        Layer::Vision => {
            let pipeline_out = crate::pipeline::run(scenario, opts, &mut messages)?;
            if let Some(artifact) = pipeline_out.artifact.as_ref() {
                let verdict = crate::judge::run(scenario, artifact, opts, &mut messages)?;
                LayerOutput {
                    artifact: Some(artifact.clone()),
                    verdict: Some(verdict),
                    passed: pipeline_out.passed,
                }
            } else {
                messages.push("vision layer skipped — pipeline produced no artifact".into());
                pipeline_out
            }
        }
    };

    // Evaluate expectations.toml predicates against what landed on
    // disk. This is the "honesty layer" — the pipeline can claim
    // success but if expected artifacts are missing or text
    // predicates fail, the scenario fails.
    let expectations_pass = evaluate_expectations(scenario, opts, &outcome, &mut messages);

    let passed = outcome.passed
        && expectations_pass
        && outcome.verdict.as_ref().map(|v| v.pass).unwrap_or(true);

    Ok(RunOutcome {
        scenario: scenario.id.clone(),
        layer,
        passed,
        artifact: outcome.artifact,
        verdict: outcome.verdict,
        messages,
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

/// What a layer's `run` returns to the runner. Verdict is only ever
/// populated by the Vision layer.
pub(crate) struct LayerOutput {
    pub passed: bool,
    pub artifact: Option<PathBuf>,
    pub verdict: Option<crate::judge::Verdict>,
}

/// Run every expectation in `expectations.toml` against the artifacts
/// the pipeline produced. Returns true iff every "must" predicate
/// holds. Pushes a failure message per mismatch so triage is concrete.
fn evaluate_expectations(
    scenario: &Scenario,
    opts: &RunOptions,
    outcome: &LayerOutput,
    messages: &mut Vec<String>,
) -> bool {
    let exp = &scenario.expectations;
    let run_dir = opts.runs_dir.join(scenario.id.as_str());
    let mut all_passed = true;

    // Required artifacts must exist on disk.
    for rel in &exp.artifacts {
        let path = run_dir.join(rel);
        if !path.exists() {
            messages.push(format!(
                "✗ expectation: missing artifact {}",
                path.display()
            ));
            all_passed = false;
        }
    }

    // text_contains / text_lacks scan the produced primary artifact
    // (or every text-readable artifact if no primary is set). We
    // concatenate matching files into a single haystack so a
    // predicate can hit any of them.
    let haystack = read_text_haystack(&run_dir, exp);
    for needle in &exp.text_contains {
        if !haystack.contains(needle) {
            messages.push(format!("✗ expectation: text_contains {needle:?} not found"));
            all_passed = false;
        }
    }
    for forbidden in &exp.text_lacks {
        if haystack.contains(forbidden) {
            messages.push(format!("✗ expectation: text_lacks {forbidden:?} appeared"));
            all_passed = false;
        }
    }

    // tool_name_seen / composition_* are MCP/RPC-driven; not
    // evaluated yet (Phase 4 wires the live agent transport).
    // For now they're recorded as deferred so a scenario using
    // them doesn't silently pass.
    if !exp.tool_name_seen.is_empty() {
        messages.push(format!(
            "tool_name_seen: deferred (Phase 4 wires the MCP transport); {} predicate(s) skipped",
            exp.tool_name_seen.len(),
        ));
    }
    if !exp.composition_contains.is_empty() || exp.composition_revision_at_least.is_some() {
        messages.push("composition_*: deferred (Phase 4 wires the RPC transport)".into());
    }

    if all_passed {
        let _ = outcome; // silence unused warning when no failures
        let count = exp.artifacts.len() + exp.text_contains.len() + exp.text_lacks.len();
        if count > 0 {
            messages.push(format!("✓ expectations: {count} predicate(s) passed"));
        }
    }
    all_passed
}

fn read_text_haystack(run_dir: &std::path::Path, exp: &crate::scenario::Expectations) -> String {
    if exp.text_contains.is_empty() && exp.text_lacks.is_empty() {
        return String::new();
    }
    let mut buf = String::new();
    for rel in &exp.artifacts {
        let path = run_dir.join(rel);
        if let Ok(text) = std::fs::read_to_string(&path) {
            buf.push_str(&text);
            buf.push('\n');
        }
    }
    buf
}

fn effective_layer(scenario: &Scenario, requested: Layer) -> Layer {
    let has_rubric = scenario.rubric_path().is_some();
    let has_artifacts = !scenario.expectations.artifacts.is_empty();
    match requested {
        Layer::Vision if has_rubric => Layer::Vision,
        Layer::Vision if has_artifacts => Layer::Pipeline,
        Layer::Pipeline if has_artifacts => Layer::Pipeline,
        _ => Layer::Surface,
    }
}
