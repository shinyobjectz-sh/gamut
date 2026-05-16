//! Rubric loader. A rubric is a markdown file describing what a
//! good output looks like in natural language. The vision judge
//! reads it verbatim and asks the model to issue a verdict.
//!
//! Reusable rubrics live under `rubrics/`; per-scenario rubrics
//! live at `scenarios/<id>/rubric.md`. Per-scenario takes priority.
//!
//! A rubric is plain markdown — no front-matter, no schema. The
//! judge prompts the model with: "Here is a rubric. Here is an
//! artifact. Issue a verdict {pass, score 0–1, rationale}."

use std::path::{Path, PathBuf};

use anyhow::Context;

#[derive(Debug, Clone)]
pub struct Rubric {
    pub id: String,
    pub path: PathBuf,
    pub body: String,
}

impl Rubric {
    pub fn load(path: impl Into<PathBuf>) -> anyhow::Result<Self> {
        let path: PathBuf = path.into();
        let body = std::fs::read_to_string(&path)
            .with_context(|| format!("read rubric {}", path.display()))?;
        let id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string();
        Ok(Self { id, path, body })
    }

    /// Hash of the rubric body — keys the judge cache so changing
    /// the rubric invalidates verdicts even if the artifact didn't
    /// change.
    pub fn hash(&self) -> String {
        crate::corpus::sha2_hex(self.body.as_bytes())
    }
}

/// Resolve a rubric reference: per-scenario `scenarios/<id>/rubric.md`
/// takes priority; falls back to `rubrics/<name>.md`. Returns None
/// if neither exists (Surface/Pipeline scenarios have no rubric).
pub fn resolve(
    scenario_root: &Path,
    rubrics_dir: &Path,
    fallback_name: Option<&str>,
) -> Option<PathBuf> {
    let per_scenario = scenario_root.join("rubric.md");
    if per_scenario.exists() {
        return Some(per_scenario);
    }
    if let Some(name) = fallback_name {
        let p = rubrics_dir.join(format!("{name}.md"));
        if p.exists() {
            return Some(p);
        }
    }
    None
}
