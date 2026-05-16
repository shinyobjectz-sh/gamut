//! L3 — Vision judge. Hands an artifact + rubric to a vision model
//! and gets back a verdict.
//!
//! Default backend: Gemini (long-video native; up to ~hour video).
//! Resolves `GEMINI_API_KEY` from ColorWave's local secret broker vault first,
//! with process env as a CI/team fallback.
//!
//! Caching: keyed by `sha256(artifact_bytes) + sha256(rubric_body) +
//! sha256(prompt_template)`. A re-run with unchanged inputs is free.
//! Cache lives at `runs/.judge-cache/<key>.json`.
//!
//! Verdict shape is intentionally minimal — pass/fail + score +
//! rationale. The rubric does the heavy lifting of saying *what*
//! to judge.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::runner::RunOptions;
use crate::scenario::Scenario;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Verdict {
    pub pass: bool,
    pub score: f32,
    pub rationale: String,
    /// Backend that produced this verdict (e.g. "gemini-2.x").
    pub backend: String,
    /// Cache hit if true; live judge call if false.
    pub from_cache: bool,
}

/// Judge a pipeline artifact against a rubric. Phase 1 stub: returns
/// a deterministic dummy verdict so the runner contract is exercised
/// end-to-end before the live Gemini call lands in Phase 2.
pub(crate) fn run(
    scenario: &Scenario,
    artifact_rel: &Path,
    opts: &RunOptions,
    messages: &mut Vec<String>,
) -> anyhow::Result<Verdict> {
    let rubric_path = scenario.rubric_path().ok_or_else(|| {
        anyhow::anyhow!(
            "vision layer requires rubric.md in scenario {}",
            scenario.id.as_str()
        )
    })?;
    let rubric = crate::rubric::Rubric::load(&rubric_path)?;

    let artifact_abs = opts.runs_dir.join(artifact_rel);
    let bytes = std::fs::read(&artifact_abs)?;
    let artifact_hash = crate::corpus::sha2_hex(&bytes);
    let rubric_hash = rubric.hash();
    let prompt_hash = crate::corpus::sha2_hex(PROMPT_TEMPLATE.as_bytes());
    let cache_key = format!("{artifact_hash}-{rubric_hash}-{prompt_hash}");

    let cache_dir = opts.runs_dir.join(".judge-cache");
    std::fs::create_dir_all(&cache_dir)?;
    let cache_file = cache_dir.join(format!("{cache_key}.json"));
    if cache_file.exists() {
        let mut cached: Verdict = serde_json::from_slice(&std::fs::read(&cache_file)?)?;
        cached.from_cache = true;
        messages.push(format!("vision: cache hit ({})", &cache_key[..8]));
        return Ok(cached);
    }

    // Live Gemini call. If judge credentials are missing the judge returns a
    // typed `Deferred` verdict so the eval suite can continue and surface the
    // missing key in the report; silently passing would defeat L3.
    let verdict = match crate::gemini::judge(&artifact_abs, &rubric.body, PROMPT_TEMPLATE) {
        Ok(v) => {
            messages.push(format!(
                "vision: {backend} verdict pass={pass} score={score:.2}",
                backend = v.backend,
                pass = v.pass,
                score = v.score,
            ));
            v
        }
        Err(e) => {
            messages.push(format!(
                "vision: deferred — {e}. Cache key {cache_key} not written.",
            ));
            // Deferred ≠ pass. Mark the verdict failed so the
            // overall scenario doesn't claim success against a
            // judge that didn't run. Caller sees pass=false +
            // backend="deferred" and can filter from regression
            // alerts if --layer vision was best-effort.
            return Ok(Verdict {
                pass: false,
                score: 0.0,
                rationale: format!("Gemini call failed; eval deferred. Reason: {e}"),
                backend: "deferred".into(),
                from_cache: false,
            });
        }
    };
    std::fs::write(&cache_file, serde_json::to_vec_pretty(&verdict)?)?;
    Ok(verdict)
}

/// Prompt template the judge wraps around the rubric + artifact.
/// Versioned: any change to this string invalidates every cached
/// verdict (it's part of the cache key).
const PROMPT_TEMPLATE: &str = include_str!("../prompts/judge-v1.md");

/// Resolve the path the Gemini backend will load (Phase 2 use).
#[allow(dead_code)]
pub(crate) fn artifact_for_judge(opts: &RunOptions, rel: &Path) -> PathBuf {
    opts.runs_dir.join(rel)
}
