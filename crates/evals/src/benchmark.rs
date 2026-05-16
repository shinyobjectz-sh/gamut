//! Empirical benchmark mode for Gamut evals.
//!
//! `run` answers "did this scenario pass once?" Benchmark mode answers
//! "how does this capability behave across repeated trials, judged
//! artifacts, and a stored baseline?"

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::judge::Verdict;
use crate::runner::{run_scenario, RunOptions};
use crate::scenario::{Scenario, ScenarioId};
use crate::Layer;

const PROMPT_TEMPLATE: &str = include_str!("../prompts/judge-v1.md");

#[derive(Debug, Clone)]
pub struct BenchmarkOptions {
    pub scenarios_dir: PathBuf,
    pub runs_dir: PathBuf,
    pub corpus_root: PathBuf,
    pub rubrics_dir: PathBuf,
    pub baselines_dir: PathBuf,
    pub only: Vec<String>,
    pub trials_override: Option<usize>,
    pub compare: Option<PathBuf>,
    pub promote_baseline: Option<PathBuf>,
    pub keep_going: bool,
    pub commit: Option<String>,
    pub started_at_unix: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkReport {
    pub started_at_unix: i64,
    pub commit: Option<String>,
    pub judge_required: bool,
    pub scenarios: Vec<BenchmarkScenarioReport>,
    pub comparison: Option<BenchmarkComparison>,
}

impl BenchmarkReport {
    pub fn fail_count(&self) -> usize {
        self.scenarios.iter().filter(|s| !s.passed).count()
    }

    pub fn banner(&self) -> String {
        let total = self.scenarios.len();
        let pass = total.saturating_sub(self.fail_count());
        format!(
            "benchmarks: {pass} pass, {} fail (of {total})",
            self.fail_count()
        )
    }
}

pub fn read_report(path: &Path) -> anyhow::Result<BenchmarkReport> {
    let bytes =
        std::fs::read(path).with_context(|| format!("read benchmark report {}", path.display()))?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub fn format_report_summary(report: &BenchmarkReport, include_trials: bool) -> String {
    let mut out = String::new();
    let total = report.scenarios.len();
    let pass = total.saturating_sub(report.fail_count());
    let commit = report.commit.as_deref().unwrap_or("unknown");
    let comparison = report
        .comparison
        .as_ref()
        .map(|c| {
            format!(
                "comparison={} regressions={} warnings={}",
                c.baseline_path.display(),
                c.regressions.len(),
                c.warnings.len()
            )
        })
        .unwrap_or_else(|| "comparison=none".into());

    let _ = writeln!(
        out,
        "benchmarks summary: {pass} pass, {} fail (of {total}) commit={commit} judge_required={} {comparison}",
        report.fail_count(),
        report.judge_required
    );

    for scenario in &report.scenarios {
        let mark = if scenario.passed { "ok" } else { "fail" };
        let _ = writeln!(
            out,
            "- {mark} {} area={} trials={} pass_rate={:.2} median={} p10={} hard_failures={} mean_ms={}",
            scenario.scenario.as_str(),
            scenario.area,
            scenario.trials_requested,
            scenario.summary.pass_rate,
            fmt_optional_score(scenario.summary.median_score),
            fmt_optional_score(scenario.summary.p10_score),
            scenario.summary.hard_failure_count,
            scenario.summary.mean_duration_ms,
        );
        for msg in &scenario.regression_messages {
            let _ = writeln!(out, "  regression: {msg}");
        }
        if include_trials {
            for trial in &scenario.trials {
                let artifact = trial
                    .artifact
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "none".into());
                let _ = writeln!(
                    out,
                    "  trial {} passed={} pipeline={} judge={} score={} artifact={} duration_ms={}",
                    trial.trial_index,
                    trial.passed,
                    trial.pipeline_passed,
                    trial.judge_passed,
                    fmt_optional_score(trial.score),
                    artifact,
                    trial.duration_ms,
                );
                if let Some(rationale) = trial.rationale.as_ref() {
                    let _ = writeln!(out, "    rationale: {}", one_line(rationale));
                }
            }
        }
    }

    if let Some(comparison) = report.comparison.as_ref() {
        for warning in &comparison.warnings {
            let _ = writeln!(out, "! warning: {warning}");
        }
        for regression in &comparison.regressions {
            let _ = writeln!(out, "! regression: {regression}");
        }
    }

    out
}

fn fmt_optional_score(score: Option<f32>) -> String {
    score
        .map(|v| format!("{v:.2}"))
        .unwrap_or_else(|| "n/a".into())
}

fn one_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkScenarioReport {
    pub scenario: ScenarioId,
    pub area: String,
    pub deterministic: bool,
    pub trials_requested: usize,
    pub passed: bool,
    pub summary: ScoreSummary,
    pub thresholds: BenchmarkThresholds,
    pub baseline_id: String,
    pub trials: Vec<BenchmarkTrial>,
    pub regression_messages: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkTrial {
    pub trial_index: usize,
    pub passed: bool,
    pub pipeline_passed: bool,
    pub judge_passed: bool,
    pub score: Option<f32>,
    pub artifact: Option<PathBuf>,
    pub judge_backend: Option<String>,
    pub judge_from_cache: bool,
    pub rationale: Option<String>,
    pub duration_ms: u64,
    pub messages: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ScoreSummary {
    pub pass_rate: f32,
    pub median_score: Option<f32>,
    pub p10_score: Option<f32>,
    pub p90_score: Option<f32>,
    pub mean_score: Option<f32>,
    pub mean_duration_ms: u64,
    pub hard_failure_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkThresholds {
    pub min_pass_rate: f32,
    pub min_median_score: f32,
    pub min_p10_score: f32,
    pub max_median_drop: f32,
    pub max_p10_drop: f32,
    pub max_duration_ratio: f32,
}

impl Default for BenchmarkThresholds {
    fn default() -> Self {
        Self {
            min_pass_rate: 0.80,
            min_median_score: 0.70,
            min_p10_score: 0.55,
            max_median_drop: 0.05,
            max_p10_drop: 0.10,
            max_duration_ratio: 1.50,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkBaseline {
    pub created_at_unix: i64,
    pub commit: Option<String>,
    pub scenarios: Vec<BenchmarkBaselineScenario>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkBaselineScenario {
    pub scenario: ScenarioId,
    pub area: String,
    pub baseline_id: String,
    pub summary: ScoreSummary,
    pub thresholds: BenchmarkThresholds,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkComparison {
    pub baseline_path: PathBuf,
    pub regressions: Vec<String>,
    pub warnings: Vec<String>,
}

struct BenchmarkMeta {
    area: String,
    deterministic: bool,
    default_trials: usize,
    baseline_id: String,
    thresholds: BenchmarkThresholds,
}

pub fn run(opts: BenchmarkOptions) -> anyhow::Result<BenchmarkReport> {
    let scenarios = select_scenarios(&opts)?;
    let stamp = opts.started_at_unix.to_string();
    let benchmark_run_dir = opts.runs_dir.join("benchmarks").join(&stamp);
    let trials_root = benchmark_run_dir.join("trials");
    std::fs::create_dir_all(&trials_root)?;

    let mut reports = Vec::new();
    for scenario in &scenarios {
        let report = run_benchmark_scenario(scenario, &opts, &trials_root)?;
        let ok = report.passed;
        reports.push(report);
        if !ok && !opts.keep_going {
            break;
        }
    }

    let mut report = BenchmarkReport {
        started_at_unix: opts.started_at_unix,
        commit: opts.commit.clone(),
        judge_required: true,
        scenarios: reports,
        comparison: None,
    };

    if let Some(compare) = opts.compare.as_ref() {
        let compare_path = resolve_baseline_path(&opts.baselines_dir, compare);
        let baseline = read_baseline(&compare_path)?;
        report.comparison = Some(compare_report(&report, &baseline, compare_path));
    }

    std::fs::write(
        benchmark_run_dir.join("report.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    std::fs::create_dir_all(opts.runs_dir.join("benchmarks"))?;
    std::fs::write(
        opts.runs_dir.join("benchmarks").join("latest.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;

    if let Some(promote) = opts.promote_baseline.as_ref() {
        if report.fail_count() > 0 {
            anyhow::bail!("refusing to promote benchmark baseline with failing scenarios");
        }
        let baseline_path = resolve_baseline_path(&opts.baselines_dir, promote);
        write_baseline(&report, &baseline_path)?;
    }

    Ok(report)
}

fn select_scenarios(opts: &BenchmarkOptions) -> anyhow::Result<Vec<Scenario>> {
    let scenarios = Scenario::list_all(&opts.scenarios_dir)?;
    if opts.only.is_empty() {
        return Ok(scenarios
            .into_iter()
            .filter(default_benchmark_enabled)
            .collect());
    }
    let selected: Vec<_> = scenarios
        .into_iter()
        .filter(|s| opts.only.iter().any(|id| id == s.id.as_str()))
        .collect();
    for id in &opts.only {
        if !selected.iter().any(|s| s.id.as_str() == id) {
            anyhow::bail!("benchmark scenario {id:?} not found");
        }
    }
    Ok(selected)
}

fn default_benchmark_enabled(scenario: &Scenario) -> bool {
    if let Some(enabled) = scenario
        .inputs
        .args
        .get("benchmark_enabled")
        .and_then(|v| v.as_bool())
    {
        return enabled;
    }
    if scenario.id.as_str() == "gemini-smoke" {
        return false;
    }
    let render_backend = scenario
        .inputs
        .args
        .get("render_backend")
        .and_then(|v| v.as_str());
    render_backend != Some("tauri-webcodecs")
}

fn run_benchmark_scenario(
    scenario: &Scenario,
    opts: &BenchmarkOptions,
    trials_root: &Path,
) -> anyhow::Result<BenchmarkScenarioReport> {
    let meta = benchmark_meta(scenario);
    let trials_requested = opts.trials_override.unwrap_or(meta.default_trials).max(1);
    let mut trials = Vec::new();

    for idx in 0..trials_requested {
        let trial_runs_dir = trials_root.join(format!("trial-{:03}", idx + 1));
        let run_opts = RunOptions {
            layer: Layer::Pipeline,
            keep_going: true,
            runs_dir: trial_runs_dir.clone(),
            corpus_root: opts.corpus_root.clone(),
            rubrics_dir: opts.rubrics_dir.clone(),
        };

        let started = std::time::Instant::now();
        let mut messages = Vec::new();
        let mut artifact = None;
        let mut pipeline_passed = false;
        let verdict = match run_scenario(scenario, &run_opts) {
            Ok(outcome) => {
                pipeline_passed = outcome.passed;
                artifact = outcome.artifact.clone();
                messages.extend(outcome.messages);
                if let Some(rel) = outcome.artifact.as_ref() {
                    let artifact_abs = trial_runs_dir.join(rel);
                    match judge_artifact(scenario, &artifact_abs, &run_opts.runs_dir, &mut messages)
                    {
                        Ok(verdict) => Some(verdict),
                        Err(e) => {
                            messages.push(format!("benchmark judge failed: {e:#}"));
                            None
                        }
                    }
                } else {
                    messages.push("benchmark: no artifact produced for judge".into());
                    None
                }
            }
            Err(e) => {
                messages.push(format!("benchmark: pipeline failed: {e:#}"));
                None
            }
        };

        let judge_passed = verdict.as_ref().map(|v| v.pass).unwrap_or(false);
        trials.push(BenchmarkTrial {
            trial_index: idx + 1,
            passed: pipeline_passed && judge_passed,
            pipeline_passed,
            judge_passed,
            score: verdict.as_ref().map(|v| v.score),
            artifact,
            judge_backend: verdict.as_ref().map(|v| v.backend.clone()),
            judge_from_cache: verdict.as_ref().map(|v| v.from_cache).unwrap_or(false),
            rationale: verdict.as_ref().map(|v| v.rationale.clone()),
            duration_ms: started.elapsed().as_millis() as u64,
            messages,
        });
    }

    let summary = summarize_trials(&trials);
    let mut regression_messages = threshold_failures(&summary, &meta.thresholds);
    let passed = regression_messages.is_empty();
    if !passed {
        regression_messages.insert(0, "benchmark thresholds failed".into());
    }

    Ok(BenchmarkScenarioReport {
        scenario: scenario.id.clone(),
        area: meta.area,
        deterministic: meta.deterministic,
        trials_requested,
        passed,
        summary,
        thresholds: meta.thresholds,
        baseline_id: meta.baseline_id,
        trials,
        regression_messages,
    })
}

fn judge_artifact(
    scenario: &Scenario,
    artifact_abs: &Path,
    run_dir: &Path,
    messages: &mut Vec<String>,
) -> anyhow::Result<Verdict> {
    if !artifact_abs.exists() {
        anyhow::bail!("benchmark artifact not found: {}", artifact_abs.display());
    }
    let rubric = benchmark_rubric(scenario)?;
    let bytes = std::fs::read(artifact_abs)
        .with_context(|| format!("read benchmark artifact {}", artifact_abs.display()))?;
    let artifact_hash = crate::corpus::sha2_hex(&bytes);
    let rubric_hash = crate::corpus::sha2_hex(rubric.as_bytes());
    let prompt_hash = crate::corpus::sha2_hex(PROMPT_TEMPLATE.as_bytes());
    let cache_key = format!("{artifact_hash}-{rubric_hash}-{prompt_hash}");
    let cache_dir = run_dir.join(".judge-cache");
    std::fs::create_dir_all(&cache_dir)?;
    let cache_file = cache_dir.join(format!("{cache_key}.json"));
    if cache_file.exists() {
        let mut cached: Verdict = serde_json::from_slice(&std::fs::read(&cache_file)?)?;
        cached.from_cache = true;
        messages.push(format!("benchmark judge: cache hit ({})", &cache_key[..8]));
        return Ok(cached);
    }

    let verdict = crate::gemini::judge(artifact_abs, &rubric, PROMPT_TEMPLATE)?;
    messages.push(format!(
        "benchmark judge: {} pass={} score={:.2}",
        verdict.backend, verdict.pass, verdict.score
    ));
    std::fs::write(&cache_file, serde_json::to_vec_pretty(&verdict)?)?;
    Ok(verdict)
}

fn benchmark_rubric(scenario: &Scenario) -> anyhow::Result<String> {
    if let Some(path) = scenario.rubric_path() {
        return std::fs::read_to_string(&path)
            .with_context(|| format!("read rubric {}", path.display()));
    }

    Ok(format!(
        r#"# Benchmark rubric for {id}

Pass if the artifact is readable, internally consistent, and satisfies the scenario expectations implied by its output.

Hard requirements:
- The artifact must not be empty, corrupt, or incoherent.
- Any explicit `passed`, `pass`, or `vsl_improved_decision` field should be true unless the artifact clearly explains why the case is deferred.
- JSON/text artifacts should show a plausible, complete result for the scenario rather than a placeholder, empty scene list, or error payload.
- Rendered video artifacts should have visible motion/content, no blank frames, and no obvious export failure.

Score guidance:
- 0.90-1.00: complete, high-confidence result with clear evidence.
- 0.70-0.89: passes the hard requirements with minor issues.
- 0.55-0.69: partially useful but weak, incomplete, or brittle.
- below 0.55: failed, missing, corrupt, or not useful.
"#,
        id = scenario.id.as_str()
    ))
}

fn benchmark_meta(scenario: &Scenario) -> BenchmarkMeta {
    let args = &scenario.inputs.args;
    let area = args
        .get("benchmark_area")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| infer_area(scenario.id.as_str()).to_string());
    let deterministic = args
        .get("deterministic")
        .and_then(|v| v.as_bool())
        .unwrap_or_else(|| infer_deterministic(scenario));
    let default_trials = args
        .get("default_trials")
        .and_then(|v| v.as_integer())
        .and_then(|v| usize::try_from(v).ok())
        .filter(|v| *v > 0)
        .unwrap_or(if deterministic { 1 } else { 5 });
    let baseline_id = args
        .get("baseline_id")
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| scenario.id.as_str())
        .to_string();

    BenchmarkMeta {
        area,
        deterministic,
        default_trials,
        baseline_id,
        thresholds: BenchmarkThresholds::default(),
    }
}

fn infer_area(id: &str) -> &'static str {
    if id.starts_with("vsl-") {
        "vsl"
    } else if id.starts_with("motion-") {
        "motion"
    } else if id.contains("export") || id.contains("render") {
        "render"
    } else if id.contains("footage") {
        "source_policy"
    } else if id.contains("draft") {
        "draft"
    } else {
        "general"
    }
}

fn infer_deterministic(scenario: &Scenario) -> bool {
    scenario
        .inputs
        .args
        .get("deterministic")
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

pub fn summarize_trials(trials: &[BenchmarkTrial]) -> ScoreSummary {
    if trials.is_empty() {
        return ScoreSummary::default();
    }
    let pass_count = trials.iter().filter(|t| t.passed).count();
    let hard_failure_count = trials
        .iter()
        .filter(|t| !t.pipeline_passed || t.score.is_none())
        .count();
    let mut scores: Vec<f32> = trials.iter().filter_map(|t| t.score).collect();
    scores.sort_by(|a, b| a.total_cmp(b));
    let mean_score = if scores.is_empty() {
        None
    } else {
        Some(scores.iter().sum::<f32>() / scores.len() as f32)
    };
    let mean_duration_ms = trials.iter().map(|t| t.duration_ms).sum::<u64>() / trials.len() as u64;

    ScoreSummary {
        pass_rate: pass_count as f32 / trials.len() as f32,
        median_score: percentile(&scores, 0.50),
        p10_score: percentile(&scores, 0.10),
        p90_score: percentile(&scores, 0.90),
        mean_score,
        mean_duration_ms,
        hard_failure_count,
    }
}

fn percentile(sorted: &[f32], p: f32) -> Option<f32> {
    if sorted.is_empty() {
        return None;
    }
    if sorted.len() == 1 {
        return Some(sorted[0]);
    }
    let rank = p.clamp(0.0, 1.0) * (sorted.len() - 1) as f32;
    let lo = rank.floor() as usize;
    let hi = rank.ceil() as usize;
    if lo == hi {
        Some(sorted[lo])
    } else {
        let weight = rank - lo as f32;
        Some(sorted[lo] * (1.0 - weight) + sorted[hi] * weight)
    }
}

fn threshold_failures(summary: &ScoreSummary, thresholds: &BenchmarkThresholds) -> Vec<String> {
    let mut failures = Vec::new();
    if summary.pass_rate < thresholds.min_pass_rate {
        failures.push(format!(
            "pass_rate {:.2} below {:.2}",
            summary.pass_rate, thresholds.min_pass_rate
        ));
    }
    match summary.median_score {
        Some(v) if v < thresholds.min_median_score => failures.push(format!(
            "median_score {:.2} below {:.2}",
            v, thresholds.min_median_score
        )),
        None => failures.push("median_score missing".into()),
        _ => {}
    }
    match summary.p10_score {
        Some(v) if v < thresholds.min_p10_score => failures.push(format!(
            "p10_score {:.2} below {:.2}",
            v, thresholds.min_p10_score
        )),
        None => failures.push("p10_score missing".into()),
        _ => {}
    }
    if summary.hard_failure_count > 0 {
        failures.push(format!(
            "hard_failure_count {} above 0",
            summary.hard_failure_count
        ));
    }
    failures
}

fn compare_report(
    report: &BenchmarkReport,
    baseline: &BenchmarkBaseline,
    baseline_path: PathBuf,
) -> BenchmarkComparison {
    let mut regressions = Vec::new();
    let mut warnings = Vec::new();
    for scenario in &report.scenarios {
        let Some(base) = baseline
            .scenarios
            .iter()
            .find(|b| b.baseline_id == scenario.baseline_id)
        else {
            warnings.push(format!(
                "{} missing from baseline",
                scenario.scenario.as_str()
            ));
            continue;
        };
        compare_summary(scenario, base, &mut regressions);
    }
    BenchmarkComparison {
        baseline_path,
        regressions,
        warnings,
    }
}

fn compare_summary(
    current: &BenchmarkScenarioReport,
    baseline: &BenchmarkBaselineScenario,
    regressions: &mut Vec<String>,
) {
    let thresholds = &current.thresholds;
    if let (Some(cur), Some(base)) = (current.summary.median_score, baseline.summary.median_score) {
        if base - cur > thresholds.max_median_drop {
            regressions.push(format!(
                "{} median_score dropped {:.2} -> {:.2}",
                current.scenario.as_str(),
                base,
                cur
            ));
        }
    }
    if let (Some(cur), Some(base)) = (current.summary.p10_score, baseline.summary.p10_score) {
        if base - cur > thresholds.max_p10_drop {
            regressions.push(format!(
                "{} p10_score dropped {:.2} -> {:.2}",
                current.scenario.as_str(),
                base,
                cur
            ));
        }
    }
    if baseline.summary.mean_duration_ms > 0
        && current.summary.mean_duration_ms as f32
            > baseline.summary.mean_duration_ms as f32 * thresholds.max_duration_ratio
    {
        regressions.push(format!(
            "{} mean_duration_ms increased {} -> {}",
            current.scenario.as_str(),
            baseline.summary.mean_duration_ms,
            current.summary.mean_duration_ms
        ));
    }
}

fn read_baseline(path: &Path) -> anyhow::Result<BenchmarkBaseline> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("read benchmark baseline {}", path.display()))?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn write_baseline(report: &BenchmarkReport, path: &Path) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let baseline = BenchmarkBaseline {
        created_at_unix: report.started_at_unix,
        commit: report.commit.clone(),
        scenarios: report
            .scenarios
            .iter()
            .map(|s| BenchmarkBaselineScenario {
                scenario: s.scenario.clone(),
                area: s.area.clone(),
                baseline_id: s.baseline_id.clone(),
                summary: s.summary.clone(),
                thresholds: s.thresholds.clone(),
            })
            .collect(),
    };
    std::fs::write(path, serde_json::to_vec_pretty(&baseline)?)?;
    Ok(())
}

fn resolve_baseline_path(baselines_dir: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    let path = if path.extension().is_some() {
        path.to_path_buf()
    } else {
        path.with_extension("json")
    };
    baselines_dir.join(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trial(passed: bool, score: Option<f32>, duration_ms: u64) -> BenchmarkTrial {
        BenchmarkTrial {
            trial_index: 1,
            passed,
            pipeline_passed: score.is_some(),
            judge_passed: passed,
            score,
            artifact: None,
            judge_backend: None,
            judge_from_cache: false,
            rationale: None,
            duration_ms,
            messages: Vec::new(),
        }
    }

    #[test]
    fn summarizes_score_distribution() {
        let summary = summarize_trials(&[
            trial(true, Some(0.6), 100),
            trial(true, Some(0.8), 200),
            trial(false, Some(0.4), 300),
        ]);
        assert!((summary.pass_rate - 0.666).abs() < 0.01);
        assert_eq!(summary.median_score, Some(0.6));
        assert!((summary.p10_score.unwrap() - 0.44).abs() < 0.01);
        assert!((summary.p90_score.unwrap() - 0.76).abs() < 0.01);
        assert_eq!(summary.mean_duration_ms, 200);
    }

    #[test]
    fn threshold_failures_name_low_metrics() {
        let summary = ScoreSummary {
            pass_rate: 0.5,
            median_score: Some(0.6),
            p10_score: Some(0.4),
            mean_duration_ms: 100,
            hard_failure_count: 1,
            mean_score: Some(0.5),
            p90_score: Some(0.8),
        };
        let failures = threshold_failures(&summary, &BenchmarkThresholds::default());
        assert!(failures.iter().any(|f| f.contains("pass_rate")));
        assert!(failures.iter().any(|f| f.contains("median_score")));
        assert!(failures.iter().any(|f| f.contains("p10_score")));
        assert!(failures.iter().any(|f| f.contains("hard_failure_count")));
    }

    #[test]
    fn comparison_flags_score_and_duration_regressions() {
        let current = BenchmarkScenarioReport {
            scenario: ScenarioId("s".into()),
            area: "draft".into(),
            deterministic: false,
            trials_requested: 5,
            passed: true,
            summary: ScoreSummary {
                median_score: Some(0.70),
                p10_score: Some(0.50),
                mean_duration_ms: 200,
                ..ScoreSummary::default()
            },
            thresholds: BenchmarkThresholds::default(),
            baseline_id: "s".into(),
            trials: Vec::new(),
            regression_messages: Vec::new(),
        };
        let baseline = BenchmarkBaselineScenario {
            scenario: ScenarioId("s".into()),
            area: "draft".into(),
            baseline_id: "s".into(),
            summary: ScoreSummary {
                median_score: Some(0.80),
                p10_score: Some(0.70),
                mean_duration_ms: 100,
                ..ScoreSummary::default()
            },
            thresholds: BenchmarkThresholds::default(),
        };
        let mut regressions = Vec::new();
        compare_summary(&current, &baseline, &mut regressions);
        assert_eq!(regressions.len(), 3);
    }

    #[test]
    fn report_summary_surfaces_failures_and_artifacts() {
        let report = BenchmarkReport {
            started_at_unix: 1,
            commit: Some("abc123".into()),
            judge_required: true,
            comparison: None,
            scenarios: vec![BenchmarkScenarioReport {
                scenario: ScenarioId("vsl-proof".into()),
                area: "vsl".into(),
                deterministic: true,
                trials_requested: 1,
                passed: false,
                summary: ScoreSummary {
                    pass_rate: 0.0,
                    median_score: None,
                    p10_score: None,
                    mean_duration_ms: 42,
                    hard_failure_count: 1,
                    ..ScoreSummary::default()
                },
                thresholds: BenchmarkThresholds::default(),
                baseline_id: "vsl-proof-v1".into(),
                trials: vec![BenchmarkTrial {
                    artifact: Some(PathBuf::from("vsl-proof/summary.json")),
                    messages: vec!["judge missing".into()],
                    ..trial(false, None, 42)
                }],
                regression_messages: vec!["median_score missing".into()],
            }],
        };

        let summary = format_report_summary(&report, true);

        assert!(summary.contains("benchmarks summary: 0 pass, 1 fail"));
        assert!(summary.contains("commit=abc123"));
        assert!(summary.contains("median=n/a"));
        assert!(summary.contains("regression: median_score missing"));
        assert!(summary.contains("artifact=vsl-proof/summary.json"));
    }
}
