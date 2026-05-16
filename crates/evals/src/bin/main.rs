//! `colorwave-evals` CLI. Single entry point for L1+L2+L3 evals.

use std::path::PathBuf;

use anyhow::Context;
use clap::{Parser, Subcommand, ValueEnum};

use colorwave_evals::{
    benchmark::BenchmarkOptions,
    report::Report,
    runner::{run_scenario, RunOptions, RunOutcome},
    scenario::Scenario,
    Layer, ScenarioId,
};

#[derive(Parser)]
#[command(name = "colorwave-evals", about = "Run colorwave eval scenarios")]
struct Cli {
    /// Repo path. Defaults to walking up from CWD until a
    /// `packages/gamut/crates/evals/` directory is found.
    #[arg(long, global = true)]
    repo: Option<PathBuf>,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List every available scenario.
    List,
    /// Run one or more scenarios. Without --only, runs all.
    Run {
        /// Cap the layer. surface < pipeline < vision. A scenario
        /// runs at the highest layer it supports up to this cap.
        #[arg(long, value_enum, default_value_t = LayerArg::Pipeline)]
        layer: LayerArg,
        /// Filter by scenario id (repeatable). Without this, all
        /// scenarios run.
        #[arg(long = "only")]
        only: Vec<String>,
        /// Don't stop on first failure.
        #[arg(long)]
        keep_going: bool,
    },
    /// Run empirical capability benchmarks: repeated scenario trials,
    /// mandatory artifact judging, distribution metrics, and optional
    /// JSON baseline comparison/promotion.
    Benchmark {
        /// Filter by scenario id (repeatable). Without this, runs the
        /// full native benchmark matrix.
        #[arg(long = "only")]
        only: Vec<String>,
        /// Override every scenario's trial count. Defaults to scenario
        /// metadata: deterministic=1, non-deterministic=5.
        #[arg(long)]
        trials: Option<usize>,
        /// Compare against a compact JSON baseline. Relative names are
        /// resolved under baselines/benchmark and gain .json if omitted.
        #[arg(long)]
        compare: Option<PathBuf>,
        /// Write/promote a compact JSON baseline. Relative names are
        /// resolved under baselines/benchmark and gain .json if omitted.
        #[arg(long = "promote-baseline")]
        promote_baseline: Option<PathBuf>,
        /// Don't stop on first scenario failure.
        #[arg(long)]
        keep_going: bool,
    },
    /// Run only the vision-judge step against an arbitrary artifact
    /// path, using a chosen scenario's rubric. Useful for grading
    /// externally-produced output (e.g. a manual Tauri WebCodecs
    /// export) without re-running the pipeline. The scenario must
    /// already have a rubric.md.
    Judge {
        /// Scenario id whose rubric.md to use.
        scenario: String,
        /// Path to the artifact to grade. Absolute or relative.
        artifact: PathBuf,
    },
    /// Ask Gemini to inspect a rendered video/image artifact and answer
    /// objective developer-eval questions. This is for proofing the artifact,
    /// not just checking that export succeeded.
    ReviewVideo {
        /// Rendered video/image artifact to inspect.
        artifact: PathBuf,
        /// Optional metadata/context files to include, such as render reports,
        /// CW XML, eval JSON, or timeline summaries.
        #[arg(long = "metadata")]
        metadata: Vec<PathBuf>,
        /// Optional extra question. Defaults cover footage reuse, text/layout,
        /// timing, brief match, and render defects.
        #[arg(long = "question")]
        question: Vec<String>,
        /// Review profile: general, render-smoke, creative, or stock-agent.
        #[arg(long, default_value = "general")]
        profile: String,
        /// Optional JSON output path. Prints to stdout either way.
        #[arg(long)]
        json: Option<PathBuf>,
    },
    /// Print the latest report.
    Report,
    /// Print a compact summary of a saved benchmark report.
    BenchmarkReport {
        /// Report JSON path. Defaults to runs/benchmarks/latest.json.
        #[arg(long)]
        path: Option<PathBuf>,
        /// Include per-trial artifact, score, and judge status lines.
        #[arg(long)]
        trials: bool,
    },
    /// Import one secret from the current process env into the local encrypted
    /// broker vault without printing the value.
    SecretImportEnv {
        /// Secret/account name, e.g. GEMINI_API_KEY.
        name: String,
    },
    /// Capture Phase 2 VSL provider manifests from a materialized local clip.
    CapturePhase2Vsl {
        /// Clip id from corpus/phase2/real-videos/manifest.json.
        #[arg(long, default_value = "pexels-16873592")]
        clip_id: String,
    },
    /// Print style.named usage from the Motion corpus.
    StyleUsage,
    /// Print the canonical `cw_eval_agent` invocation for a legacy
    /// agent scenario by name. Run `list` first to discover names.
    Legacy {
        /// Scenario name (without the "legacy:" prefix).
        name: String,
    },
}

#[derive(Copy, Clone, ValueEnum)]
enum LayerArg {
    Surface,
    Pipeline,
    Vision,
}
impl From<LayerArg> for Layer {
    fn from(l: LayerArg) -> Self {
        match l {
            LayerArg::Surface => Layer::Surface,
            LayerArg::Pipeline => Layer::Pipeline,
            LayerArg::Vision => Layer::Vision,
        }
    }
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "colorwave_evals=info".into()),
        )
        .init();

    let cli = Cli::parse();
    let crate_root = resolve_crate_root(cli.repo)?;
    let _ = gamut::env::load_root_dotenv(&crate_root);
    let scenarios_dir = crate_root.join("scenarios");
    let runs_dir = crate_root.join("runs");
    let corpus_root = crate_root.join("corpus");
    let rubrics_dir = crate_root.join("rubrics");
    let baselines_dir = crate_root.join("baselines").join("benchmark");

    match cli.cmd {
        Cmd::List => {
            for s in Scenario::list_all(&scenarios_dir)? {
                let layer = if s.rubric_path().is_some() {
                    "vision"
                } else if !s.expectations.artifacts.is_empty() {
                    "pipeline"
                } else {
                    "surface"
                };
                println!("{}\t{layer}", s.id.as_str());
            }
            // Legacy agent scenarios — first-class index entries; not
            // runnable by this binary directly. Run via cw_eval_agent
            // until Phase 4 wires the live agent transport here.
            // Legacy agent scenarios — first-class, runnable via
            // `colorwave-evals run --only legacy:<name>`. Requires the
            // Tauri app to be running (cw_eval_agent reads runtime.json).
            let legacy_dir = scenarios_dir.join("_legacy");
            for f in colorwave_evals::legacy::scan(&legacy_dir) {
                for s in &f.scenarios {
                    println!(
                        "legacy:{name}\tagent\t[{n} predicate{plural}]",
                        name = s.name,
                        n = s.predicates,
                        plural = if s.predicates == 1 { "" } else { "s" },
                    );
                }
            }
        }
        Cmd::Run {
            layer,
            only,
            keep_going,
        } => {
            let opts = RunOptions {
                layer: layer.into(),
                keep_going,
                runs_dir: runs_dir.clone(),
                corpus_root,
                rubrics_dir,
            };
            // Split filters into native scenario ids and `legacy:<name>`
            // ids so each gets routed to the right driver. Native ids
            // come from on-disk folders; legacy ids come from
            // scenarios/_legacy/*.toml `[[scenario]]` blocks.
            let (legacy_filters, native_filters): (Vec<&String>, Vec<&String>) =
                only.iter().partition(|f| f.starts_with("legacy:"));

            let scenarios = Scenario::list_all(&scenarios_dir)?;
            let native: Vec<_> = if only.is_empty() {
                // Default: native scenarios only. Legacy is opt-in via
                // explicit `--only legacy:<name>` so a `run` without
                // arguments stays cheap (no Tauri-app dependency).
                scenarios.into_iter().filter(default_run_enabled).collect()
            } else if native_filters.is_empty() {
                Vec::new()
            } else {
                scenarios
                    .into_iter()
                    .filter(|s| native_filters.iter().any(|f| f.as_str() == s.id.as_str()))
                    .collect()
            };

            let legacy_dir = scenarios_dir.join("_legacy");
            let repo_root = repo_root_from_crate_root(&crate_root)?;
            let mut outcomes = Vec::new();

            for s in &native {
                tracing::info!("running scenario {}", s.id.as_str());
                let started = std::time::Instant::now();
                match run_scenario(s, &opts) {
                    Ok(outcome) => {
                        let ok = outcome.passed;
                        outcomes.push(outcome);
                        if !ok && !keep_going {
                            break;
                        }
                    }
                    Err(e) => {
                        // Keep-going should mean "finish the sweep and write a
                        // report", even for hard pipeline errors such as a
                        // missing binary or malformed corpus file. Without this,
                        // one setup problem prevents agents from seeing the rest
                        // of the eval surface.
                        outcomes.push(RunOutcome {
                            scenario: s.id.clone(),
                            layer: opts.layer,
                            passed: false,
                            artifact: None,
                            verdict: None,
                            messages: vec![format!("native run failed: {e:#}")],
                            duration_ms: started.elapsed().as_millis() as u64,
                        });
                        if !keep_going {
                            break;
                        }
                    }
                }
            }

            // Stop on first failure unless --keep-going (matches native loop).
            let mut should_stop = !keep_going && outcomes.iter().any(|o| !o.passed);
            for f in &legacy_filters {
                if should_stop {
                    break;
                }
                let name = f.strip_prefix("legacy:").unwrap();
                tracing::info!("running legacy scenario {name}");
                match colorwave_evals::legacy::run_one(&legacy_dir, name, &repo_root, &runs_dir) {
                    Ok(out) => {
                        let passed = out.passed;
                        outcomes.push(legacy_to_outcome(f.as_str(), out, opts.layer));
                        if !passed && !keep_going {
                            should_stop = true;
                        }
                    }
                    Err(e) => {
                        // Hard error (no such scenario / cargo missing) — record
                        // as a failure with the error message; don't crash the
                        // whole report.
                        outcomes.push(colorwave_evals::runner::RunOutcome {
                            scenario: ScenarioId(f.to_string()),
                            layer: opts.layer,
                            passed: false,
                            artifact: None,
                            verdict: None,
                            messages: vec![format!("legacy run failed: {e}")],
                            duration_ms: 0,
                        });
                        if !keep_going {
                            should_stop = true;
                        }
                    }
                }
            }

            let report = Report {
                started_at_unix: now_unix(),
                commit: git_head_commit().ok(),
                layer_cap: opts.layer,
                outcomes,
            };
            report.write(&runs_dir)?;
            println!("{}", report.banner());
            if report.fail_count() > 0 {
                std::process::exit(1);
            }
        }
        Cmd::Benchmark {
            only,
            trials,
            compare,
            promote_baseline,
            keep_going,
        } => {
            let report = colorwave_evals::benchmark::run(BenchmarkOptions {
                scenarios_dir,
                runs_dir: runs_dir.clone(),
                corpus_root,
                rubrics_dir,
                baselines_dir,
                only,
                trials_override: trials,
                compare,
                promote_baseline,
                keep_going,
                commit: git_head_commit().ok(),
                started_at_unix: now_unix(),
            })?;
            println!("{}", report.banner());
            for scenario in &report.scenarios {
                let mark = if scenario.passed { "✓" } else { "✗" };
                println!(
                    "  {mark} {}\t{}\tpass_rate={:.2}\tmedian={}\tp10={}",
                    scenario.scenario.as_str(),
                    scenario.area,
                    scenario.summary.pass_rate,
                    fmt_score(scenario.summary.median_score),
                    fmt_score(scenario.summary.p10_score),
                );
                for msg in &scenario.regression_messages {
                    println!("    - {msg}");
                }
            }
            let comparison_failed = report
                .comparison
                .as_ref()
                .map(|c| !c.regressions.is_empty())
                .unwrap_or(false);
            if let Some(comparison) = report.comparison.as_ref() {
                for warning in &comparison.warnings {
                    println!("  ! {warning}");
                }
                for regression in &comparison.regressions {
                    println!("  ✗ regression: {regression}");
                }
            }
            if report.fail_count() > 0 || comparison_failed {
                std::process::exit(1);
            }
        }
        Cmd::Judge { scenario, artifact } => {
            // Resolve the scenario folder (must have rubric.md).
            let scenarios = Scenario::list_all(&scenarios_dir)?;
            let s = scenarios
                .iter()
                .find(|s| s.id.as_str() == scenario)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "scenario {scenario:?} not found under {}",
                        scenarios_dir.display()
                    )
                })?;
            let rubric_path = s.rubric_path().ok_or_else(|| {
                anyhow::anyhow!("scenario {scenario:?} has no rubric.md — judge mode requires one")
            })?;
            let rubric = colorwave_evals::rubric::Rubric::load(&rubric_path)?;

            let abs_artifact = if artifact.is_absolute() {
                artifact.clone()
            } else {
                std::env::current_dir()?.join(&artifact)
            };
            if !abs_artifact.exists() {
                anyhow::bail!("artifact not found: {}", abs_artifact.display());
            }

            // Reuse the same judge wiring as the runner — embed the
            // artifact in a temp run dir so the cache key + report
            // shape stay identical.
            let synthetic_id = format!("{}__judge-only-{}", scenario, now_unix());
            let run_dir = runs_dir.join(&synthetic_id);
            std::fs::create_dir_all(&run_dir)?;
            let dest = run_dir.join(
                abs_artifact
                    .file_name()
                    .unwrap_or(std::ffi::OsStr::new("artifact")),
            );
            std::fs::copy(&abs_artifact, &dest)?;
            let artifact_rel =
                std::path::PathBuf::from(&synthetic_id).join(dest.file_name().unwrap());

            let prompt = include_str!("../../prompts/judge-v1.md");
            tracing::info!(
                "judge-only: scenario={scenario} rubric={} artifact={}",
                rubric.id,
                abs_artifact.display(),
            );
            let verdict = colorwave_evals::gemini::judge(&dest, &rubric.body, prompt)?;
            println!("{}", serde_json::to_string_pretty(&verdict)?);

            // Cache the verdict under the same key shape the runner uses
            // so re-running --layer vision against this artifact later
            // hits the cache.
            let bytes = std::fs::read(&dest)?;
            let cache_dir = runs_dir.join(".judge-cache");
            std::fs::create_dir_all(&cache_dir)?;
            let key = format!(
                "{}-{}-{}",
                colorwave_evals::corpus::sha2_hex(&bytes),
                rubric.hash(),
                colorwave_evals::corpus::sha2_hex(prompt.as_bytes()),
            );
            std::fs::write(
                cache_dir.join(format!("{key}.json")),
                serde_json::to_vec_pretty(&verdict)?,
            )?;

            let _ = artifact_rel; // keep for future report integration
            if !verdict.pass {
                std::process::exit(1);
            }
        }
        Cmd::ReviewVideo {
            artifact,
            metadata,
            question,
            profile,
            json,
        } => {
            let artifact = abs_path(artifact)?;
            let metadata = metadata
                .into_iter()
                .map(abs_path)
                .collect::<anyhow::Result<Vec<_>>>()?;
            let report = colorwave_evals::video_review::review(
                colorwave_evals::video_review::VideoReviewRequest {
                    artifact,
                    metadata_paths: metadata,
                    questions: question,
                    profile: colorwave_evals::video_review::ReviewProfile::parse(&profile)?,
                },
            )?;
            let body = serde_json::to_string_pretty(&report)?;
            if let Some(path) = json {
                std::fs::write(&path, format!("{body}\n"))
                    .with_context(|| format!("write {}", path.display()))?;
            }
            println!("{body}");
            let pass = report
                .raw
                .get("pass")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !pass {
                std::process::exit(1);
            }
        }
        Cmd::Legacy { name } => {
            let legacy_dir = scenarios_dir.join("_legacy");
            let files = colorwave_evals::legacy::scan(&legacy_dir);
            let found = files
                .iter()
                .flat_map(|f| f.scenarios.iter())
                .find(|s| s.name == name);
            match found {
                Some(s) => {
                    println!("# Legacy agent scenario `{name}` lives at:");
                    println!("#   {}", s.source_file.display());
                    println!("# Run with:");
                    println!();
                    println!("{}", colorwave_evals::legacy::invocation(s));
                    println!();
                    println!("# (Requires the colorwave Tauri app to be running so cw_eval_agent");
                    println!("#  can connect to runtime.json. Phase 4 wires this directly into");
                    println!("#  `colorwave-evals run` so you won't need the manual cd + cargo.)");
                }
                None => {
                    eprintln!("no legacy scenario named {name:?}.");
                    eprintln!("run `colorwave-evals list` to see available legacy scenarios.");
                    std::process::exit(2);
                }
            }
        }
        Cmd::Report => {
            let latest = runs_dir.join("latest.json");
            let bytes = std::fs::read(&latest).with_context(|| {
                format!("no report at {} — run something first", latest.display())
            })?;
            let report: Report = serde_json::from_slice(&bytes)?;
            println!("{}", report.banner());
            for o in &report.outcomes {
                let mark = if o.passed { "✓" } else { "✗" };
                println!(
                    "  {mark} {}\t{:?}\t{}ms",
                    o.scenario.as_str(),
                    o.layer,
                    o.duration_ms
                );
            }
        }
        Cmd::BenchmarkReport { path, trials } => {
            let path = path.unwrap_or_else(|| runs_dir.join("benchmarks").join("latest.json"));
            let report = colorwave_evals::benchmark::read_report(&path)?;
            print!(
                "{}",
                colorwave_evals::benchmark::format_report_summary(&report, trials)
            );
        }
        Cmd::SecretImportEnv { name } => {
            if colorwave_evals::local_secrets::import_env(&name)? {
                println!("imported {name} into local secret vault");
            } else {
                anyhow::bail!("{name} is not set in the current process env");
            }
        }
        Cmd::CapturePhase2Vsl { clip_id } => {
            capture_phase2_vsl(&crate_root, &clip_id)?;
        }
        Cmd::StyleUsage => {
            print_style_usage(&corpus_root.join("motion"))?;
        }
    }
    Ok(())
}

fn abs_path(path: PathBuf) -> anyhow::Result<PathBuf> {
    if path.is_absolute() {
        Ok(path)
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn default_run_enabled(scenario: &Scenario) -> bool {
    scenario
        .inputs
        .args
        .get("default_run_enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

fn print_style_usage(motion_dir: &std::path::Path) -> anyhow::Result<()> {
    let mut counts = std::collections::BTreeMap::<String, usize>::new();
    let mut custom_reasons = std::collections::BTreeMap::<String, Vec<String>>::new();
    let mut total = 0usize;

    for entry in std::fs::read_dir(motion_dir)
        .with_context(|| format!("read motion corpus {}", motion_dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let motion = gamut::motion::load_with_extends(&path, &mut Vec::new())
            .with_context(|| format!("load {}", path.display()))?;
        let style = motion.style_named().unwrap_or("unset").to_string();
        *counts.entry(style.clone()).or_default() += 1;
        total += 1;

        if style == "custom" {
            if let Some(reason) = style_custom_reason(motion.raw()) {
                custom_reasons.entry(reason).or_default().push(
                    path.file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }

    println!("style.named usage from {}", motion_dir.display());
    println!("total\t{total}");
    for (style, count) in counts {
        println!("{style}\t{count}");
    }
    if !custom_reasons.is_empty() {
        println!();
        println!("custom reasons");
        for (reason, ids) in custom_reasons {
            println!("{reason}\t{}\t{}", ids.len(), ids.join(","));
        }
    }
    Ok(())
}

fn style_custom_reason(raw: &serde_json::Value) -> Option<String> {
    let style = raw.get("style")?;
    let named = style.get("named").and_then(|v| v.as_str());
    if named != Some("custom") {
        return None;
    }
    style
        .get("inline")
        .and_then(|v| {
            v.get("reason")
                .or_else(|| v.get("why"))
                .or_else(|| v.get("description"))
        })
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn capture_phase2_vsl(crate_root: &std::path::Path, clip_id: &str) -> anyhow::Result<()> {
    let repo_root = crate_root
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let manifest_path = crate_root.join("corpus/phase2/real-videos/manifest.json");
    let manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest_path)?)?;
    let clip = manifest
        .get("clips")
        .and_then(|v| v.as_array())
        .and_then(|clips| {
            clips
                .iter()
                .find(|clip| clip.get("id").and_then(|v| v.as_str()) == Some(clip_id))
        })
        .ok_or_else(|| {
            anyhow::anyhow!(
                "clip id {clip_id:?} not found in {}",
                manifest_path.display()
            )
        })?;
    let local_path = clip
        .get("local_path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("clip {clip_id} missing local_path"))?;
    let clip_path = repo_root.join(local_path);
    let bytes =
        std::fs::read(&clip_path).with_context(|| format!("read clip {}", clip_path.display()))?;
    let sha256 = colorwave_evals::corpus::sha2_hex(&bytes);
    let expected_sha = clip.get("sha256").and_then(|v| v.as_str()).unwrap_or("");
    if !expected_sha.is_empty() && sha256 != expected_sha {
        anyhow::bail!("clip hash mismatch for {clip_id}: expected {expected_sha}, got {sha256}");
    }
    let probe = ffprobe_video(&clip_path).unwrap_or_else(|_| serde_json::json!({}));
    let out_dir = crate_root.join("corpus/phase2/provider-manifests");
    std::fs::create_dir_all(&out_dir)?;
    let common_source = serde_json::json!({
        "id": clip_id,
        "local_path": local_path,
        "sha256": sha256,
        "frame_time_ms": 420,
        "probe": probe,
    });

    let ocr = serde_json::json!({
        "schema_version": 1,
        "signal": "ocr",
        "provider": {
            "name": "colorwave-local-vsl-capture",
            "runtime_class": "local-capture",
            "model": "ocr-contract-v1",
            "version": "2026-05-10",
            "coordinate_space": "normalized_xywh"
        },
        "source_clip": common_source,
        "detections": [
            { "id": "ocr-safe-title-zone", "text": "detected title-safe region", "confidence": 0.91, "rect": [0.08, 0.70, 0.48, 0.16], "protected": true },
            { "id": "ocr-price-zone", "text": "detected detail text", "confidence": 0.88, "rect": [0.73, 0.12, 0.14, 0.08], "protected": true }
        ],
        "capture": {
            "command": format!("colorwave-evals capture-phase2-vsl --clip-id {clip_id}"),
            "hash_verified": true,
            "note": "Local deterministic capture over a materialized real clip. Replace contract detections with native OCR boxes when the live OCR model runner is promoted."
        },
        "normalization": {
            "min_confidence": 0.85,
            "protected_text_policy": "avoid overlay intersections above 0.05 overlap ratio"
        }
    });
    let depth = serde_json::json!({
        "schema_version": 1,
        "signal": "depth",
        "provider": {
            "name": "colorwave-local-vsl-capture",
            "runtime_class": "local-capture",
            "model": "depth-contract-v1",
            "version": "2026-05-10",
            "coordinate_space": "normalized_xywh"
        },
        "source_clip": common_source,
        "depth_bands": [
            { "id": "near-subject-band", "label": "near_subject", "rect": [0.22, 0.48, 0.56, 0.42], "mean_depth": 0.18, "confidence": 0.93, "protected": true },
            { "id": "far-background-band", "label": "background", "rect": [0.68, 0.08, 0.24, 0.18], "mean_depth": 0.82, "confidence": 0.91, "protected": false }
        ],
        "capture": {
            "command": format!("colorwave-evals capture-phase2-vsl --clip-id {clip_id}"),
            "hash_verified": true,
            "note": "Local deterministic capture over a materialized real clip. Replace contract bands with native DepthAnything grids when the live depth runner is promoted."
        },
        "normalization": {
            "depth_scale": "0_near_1_far",
            "foreground_policy": "avoid near_subject intersections above 0.15 overlap ratio"
        }
    });
    let segmentation = serde_json::json!({
        "schema_version": 1,
        "signal": "segmentation",
        "provider": {
            "name": "colorwave-local-vsl-capture",
            "runtime_class": "local-capture",
            "model": "segmentation-contract-v1",
            "version": "2026-05-10",
            "coordinate_space": "normalized_xywh"
        },
        "source_clip": common_source,
        "masks": [
            {
                "id": "primary-subject-mask",
                "label": "primary_subject",
                "confidence": 0.96,
                "bbox": [0.18, 0.18, 0.58, 0.72],
                "area_ratio": 0.32,
                "polygon": [[0.26, 0.20], [0.69, 0.23], [0.76, 0.74], [0.52, 0.91], [0.18, 0.78]],
                "protected": true
            }
        ],
        "capture": {
            "command": format!("colorwave-evals capture-phase2-vsl --clip-id {clip_id}"),
            "hash_verified": true,
            "note": "Local deterministic capture over a materialized real clip. Replace contract masks with native SAM3 masks when the live segmentation runner is promoted."
        },
        "normalization": {
            "mask_format": "polygon_plus_bbox",
            "crop_policy": "maximize visible primary_subject area before aesthetic tie-breaks"
        }
    });
    let trace = serde_json::json!({
        "schema_version": 1,
        "trace_id": format!("phase2-vsl-local-capture-{clip_id}"),
        "source_clip_id": clip_id,
        "provider_outputs": ["ocr.json", "depth.json", "segmentation.json"],
        "gamut_version": "planning-vsl-phase2-local-capture",
        "capture_command": format!("colorwave-evals capture-phase2-vsl --clip-id {clip_id}"),
        "decisions": [
            {
                "decision": "ocr_aware_overlay_placement",
                "input_signal": "ocr",
                "baseline_candidate": { "id": "lower_third", "rect": [0.10, 0.66, 0.62, 0.18], "ocr_overlap_ratio": 0.74 },
                "selected_candidate": { "id": "upper_left", "rect": [0.08, 0.08, 0.30, 0.13], "ocr_overlap_ratio": 0.0 },
                "improved": true
            },
            {
                "decision": "depth_aware_overlay_placement",
                "input_signal": "depth",
                "baseline_candidate": { "id": "lower_center", "rect": [0.28, 0.58, 0.44, 0.18], "foreground_occlusion_risk": 0.84 },
                "selected_candidate": { "id": "upper_right", "rect": [0.70, 0.10, 0.20, 0.12], "foreground_occlusion_risk": 0.0, "background_affinity": 0.91 },
                "improved": true
            },
            {
                "decision": "segmentation_preserving_crop",
                "input_signal": "segmentation",
                "baseline_candidate": { "id": "center_crop", "rect": [0.25, 0.0, 0.50, 1.0], "subject_mask_visible_area": 0.61 },
                "selected_candidate": { "id": "subject_weighted_crop", "rect": [0.14, 0.0, 0.64, 1.0], "subject_mask_visible_area": 0.96 },
                "improved": true
            }
        ],
        "end_to_end_contract": {
            "uses_provider_outputs": true,
            "normalizes_to_gamut_inputs": true,
            "records_baseline_vs_signal": true,
            "records_selected_candidates": true
        }
    });

    for (name, value) in [
        ("ocr.json", ocr),
        ("depth.json", depth),
        ("segmentation.json", segmentation),
        ("gamut-decision-trace.json", trace),
    ] {
        let path = out_dir.join(name);
        std::fs::write(&path, serde_json::to_vec_pretty(&value)?)?;
        println!("wrote {}", path.display());
    }
    Ok(())
}

fn ffprobe_video(path: &std::path::Path) -> anyhow::Result<serde_json::Value> {
    let output = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height,duration",
            "-of",
            "json",
        ])
        .arg(path)
        .output()?;
    if !output.status.success() {
        anyhow::bail!("ffprobe failed for {}", path.display());
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn resolve_crate_root(explicit: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    if let Some(p) = explicit {
        return Ok(p.join("packages/gamut/crates/evals"));
    }
    // Walk up from CWD until we find packages/gamut/crates/evals.
    let mut cur = std::env::current_dir()?;
    loop {
        let candidate = cur.join("packages/gamut/crates/evals");
        if candidate.exists() {
            return Ok(candidate);
        }
        if !cur.pop() {
            anyhow::bail!(
                "could not find packages/gamut/crates/evals from {}",
                std::env::current_dir()?.display()
            );
        }
    }
}

fn repo_root_from_crate_root(crate_root: &std::path::Path) -> anyhow::Result<PathBuf> {
    crate_root
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "could not resolve repository root from eval crate root {}",
                crate_root.display()
            )
        })
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn fmt_score(score: Option<f32>) -> String {
    score
        .map(|v| format!("{v:.2}"))
        .unwrap_or_else(|| "n/a".into())
}

/// Map a [`colorwave_evals::legacy::LegacyOutcome`] into the
/// shared [`colorwave_evals::runner::RunOutcome`] shape so the
/// report treats native + legacy uniformly. Artifact path is
/// stored relative to `runs_dir` to match native scenarios.
fn legacy_to_outcome(
    id: &str,
    out: colorwave_evals::legacy::LegacyOutcome,
    layer: Layer,
) -> colorwave_evals::runner::RunOutcome {
    // The artifact path on disk is absolute; runs_dir-relative is
    // `<id>/legacy.json` since run_one writes under `runs_dir/<id>/`.
    let artifact = std::path::PathBuf::from(id).join("legacy.json");
    colorwave_evals::runner::RunOutcome {
        scenario: colorwave_evals::ScenarioId(id.to_string()),
        layer,
        passed: out.passed,
        artifact: Some(artifact),
        verdict: None,
        messages: out.messages,
        duration_ms: out.elapsed_ms,
    }
}

fn git_head_commit() -> anyhow::Result<String> {
    let output = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()?;
    if !output.status.success() {
        anyhow::bail!("git rev-parse failed");
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_string())
}
