//! Legacy agent-scenario index. The four `scenarios*.toml` files
//! under `scenarios/_legacy/` came from `app/src-tauri/evals/` —
//! they drive the live agent end-to-end via `cw_eval_agent` over
//! the WebSocket Compose/Invoke route. Each TOML has many
//! `[[scenario]]` blocks, each with a prompt + predicates.
//!
//! These are first-class evals. The driver is the existing
//! `cw_eval_agent` example under `app/src-tauri/examples/` —
//! shelling out keeps the colorwave-evals crate's dep tree free
//! of `colorwave-app-lib` (which would pull in tauri-build). The
//! example writes a structured JSON report; we parse it back into
//! a [`crate::runner::RunOutcome`].
//!
//! [`scan`] surfaces every legacy scenario in `colorwave-evals
//! list`. [`run_one`] drives one of them via the example. Both
//! [`invocation`] (manual-run hint) and [`run_one`] coexist:
//! pass-through is automatic; the printed invocation stays
//! useful when triaging from outside the runner.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LegacyFile {
    pub path: PathBuf,
    pub scenarios: Vec<LegacyScenario>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LegacyScenario {
    pub name: String,
    /// Predicate count — surfaced in `list` so a scenario's
    /// "weight" is visible without reading the TOML.
    pub predicates: usize,
    pub source_file: PathBuf,
}

/// Scan `scenarios/_legacy/*.toml` and parse the `[[scenario]]`
/// blocks. Skips malformed files with a warning rather than
/// erroring so a single broken file doesn't hide the rest.
pub fn scan(legacy_dir: &Path) -> Vec<LegacyFile> {
    let mut out = Vec::new();
    if !legacy_dir.exists() {
        return out;
    }
    let entries = match std::fs::read_dir(legacy_dir) {
        Ok(e) => e,
        Err(e) => {
            tracing::warn!("legacy scan: {} unreadable: {e}", legacy_dir.display());
            return out;
        }
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().map(|e| e == "toml").unwrap_or(false) {
            match parse_file(&path) {
                Ok(f) => out.push(f),
                Err(e) => tracing::warn!("legacy scan: {} skipped: {e}", path.display()),
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn parse_file(path: &Path) -> anyhow::Result<LegacyFile> {
    let text = std::fs::read_to_string(path)?;
    let value: toml::Value = toml::from_str(&text)?;
    let arr = value.get("scenario").and_then(|v| v.as_array());
    let scenarios = match arr {
        Some(items) => items
            .iter()
            .filter_map(|s| {
                let name = s.get("name")?.as_str()?.to_string();
                let predicates = s
                    .get("predicates")
                    .and_then(|p| p.as_array())
                    .map(|a| a.len())
                    .unwrap_or(0);
                Some(LegacyScenario {
                    name,
                    predicates,
                    source_file: path.to_path_buf(),
                })
            })
            .collect(),
        None => Vec::new(),
    };
    Ok(LegacyFile {
        path: path.to_path_buf(),
        scenarios,
    })
}

/// Format the canonical `cw_eval_agent` invocation for a given
/// legacy scenario so the runner can print a deferred message
/// pointing at how to actually run it.
pub fn invocation(scenario: &LegacyScenario) -> String {
    // Path is absolute as written; the example reads it via `--scenarios`.
    let path_str = scenario.source_file.to_string_lossy();
    format!(
        "cd app/src-tauri && \\\n    cargo run --example cw_eval_agent -- \\\n      --scenarios {path_str} \\\n      --only {name}",
        name = scenario.name,
    )
}

/// Resolve a legacy scenario by name across every TOML under
/// `scenarios/_legacy/`. Returns `None` if no match.
pub fn find_by_name(legacy_dir: &Path, name: &str) -> Option<LegacyScenario> {
    scan(legacy_dir)
        .into_iter()
        .flat_map(|f| f.scenarios.into_iter())
        .find(|s| s.name == name)
}

/// JSON shape written by `cw_eval_agent --json <path>`. We only
/// pull out what the runner needs for triage (pass + failures +
/// timings); the example's full schema is intentionally not
/// mirrored here so we don't lock the runner to its evolution.
#[derive(Debug, Deserialize)]
struct ExampleReport {
    scenarios: Vec<ExampleScenarioReport>,
    #[serde(default)]
    summary: Option<ExampleSummary>,
}

#[derive(Debug, Deserialize)]
struct ExampleScenarioReport {
    name: String,
    pass: bool,
    elapsed_s: f32,
    #[serde(default)]
    failures: Vec<String>,
    #[serde(default)]
    text_bytes: usize,
    #[serde(default)]
    tool_calls: usize,
}

#[derive(Debug, Deserialize)]
struct ExampleSummary {
    #[serde(default)]
    pass: usize,
    #[serde(default)]
    fail: usize,
}

/// Outcome of driving a legacy scenario through cw_eval_agent.
/// Includes the JSON path so the caller can persist it as the
/// scenario's artifact under `runs/<id>/`.
pub struct LegacyOutcome {
    pub scenario_name: String,
    pub passed: bool,
    pub elapsed_ms: u64,
    pub messages: Vec<String>,
    pub artifact_path: PathBuf,
}

/// Drive one legacy scenario via the cw_eval_agent example.
/// `repo_root` is the colorwave repo root (parent of `packages/`).
/// `runs_dir` is `packages/gamut/crates/evals/runs/`. The example's
/// JSON report is copied under `runs_dir/legacy:<name>/legacy.json`
/// so the report wiring can surface it as the scenario's artifact.
///
/// Returns a typed outcome — caller maps it into a `RunOutcome`.
/// Errors only when the subprocess can't be launched or the JSON
/// can't be parsed; a "scenario failed" result still returns Ok.
pub fn run_one(
    legacy_dir: &Path,
    name: &str,
    repo_root: &Path,
    runs_dir: &Path,
) -> anyhow::Result<LegacyOutcome> {
    let scenario = find_by_name(legacy_dir, name).ok_or_else(|| {
        anyhow::anyhow!(
            "no legacy scenario named {name:?} under {}",
            legacy_dir.display()
        )
    })?;

    let scenario_id = format!("legacy:{name}");
    let run_dir = runs_dir.join(&scenario_id);
    std::fs::create_dir_all(&run_dir)?;
    let json_out = run_dir.join("legacy.json");
    if json_out.exists() {
        std::fs::remove_file(&json_out)?;
    }

    // The example expects `cd app/src-tauri` so its CARGO_MANIFEST_DIR
    // resolves to the right place. We pass --scenarios as an absolute
    // path so it doesn't matter what the working dir is for *that*,
    // but cargo's manifest discovery still walks up from CWD.
    let manifest_dir = repo_root.join("app/src-tauri");
    if !manifest_dir.exists() {
        anyhow::bail!(
            "expected `{}` (Tauri app crate) — run `colorwave-evals` from a colorwave checkout",
            manifest_dir.display()
        );
    }

    let started = std::time::Instant::now();
    let output = std::process::Command::new("cargo")
        .current_dir(&manifest_dir)
        .args([
            "run",
            "--quiet",
            "--example",
            "cw_eval_agent",
            "--",
            "--scenarios",
        ])
        .arg(&scenario.source_file)
        .args(["--only", name, "--json"])
        .arg(&json_out)
        .output()?;
    let elapsed_ms = started.elapsed().as_millis() as u64;

    let mut messages: Vec<String> = Vec::new();
    if !output.status.success() && !json_out.exists() {
        // Subprocess crashed before producing JSON. Surface the
        // example's stderr verbatim so the user can fix their app
        // / runtime.json and retry.
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        messages.push(format!(
            "cw_eval_agent failed (exit {}); see app/src-tauri/runtime.json + the running app",
            output.status.code().unwrap_or(-1),
        ));
        if !stderr.trim().is_empty() {
            messages.push(format!(
                "stderr: {}",
                stderr.lines().last().unwrap_or("").trim()
            ));
        }
        if !stdout.trim().is_empty() {
            // Last few stdout lines often carry the per-scenario "[FAIL] ..." summary.
            let tail: String = stdout
                .lines()
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n");
            messages.push(format!("stdout-tail: {tail}"));
        }
        return Ok(LegacyOutcome {
            scenario_name: name.to_string(),
            passed: false,
            elapsed_ms,
            messages,
            artifact_path: json_out,
        });
    }

    // Parse the example's JSON report.
    let bytes = std::fs::read(&json_out)?;
    let report: ExampleReport = serde_json::from_slice(&bytes)?;
    let entry = report.scenarios.iter().find(|s| s.name == name);
    let passed = match entry {
        Some(e) => {
            messages.push(format!(
                "{} ({:.1}s, text={}b, tools={})",
                if e.pass { "✓" } else { "✗" },
                e.elapsed_s,
                e.text_bytes,
                e.tool_calls
            ));
            for f in &e.failures {
                messages.push(format!("  · {f}"));
            }
            e.pass
        }
        None => {
            messages.push(format!(
                "no entry for {name:?} in cw_eval_agent JSON (summary: {} pass, {} fail)",
                report.summary.as_ref().map(|s| s.pass).unwrap_or(0),
                report.summary.as_ref().map(|s| s.fail).unwrap_or(0),
            ));
            false
        }
    };

    Ok(LegacyOutcome {
        scenario_name: name.to_string(),
        passed,
        elapsed_ms,
        messages,
        artifact_path: json_out,
    })
}
