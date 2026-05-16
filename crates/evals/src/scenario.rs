//! Scenario loader. A scenario is a directory under
//! `packages/gamut/crates/evals/scenarios/<id>/` containing:
//!
//! ```text
//! <id>/
//! ├── README.md           what this checks + why it exists
//! ├── inputs.toml         refs into corpus + scenario-specific args
//! ├── expectations.toml   L1/L2 assertions
//! ├── rubric.md           L3 natural-language pass criteria
//! └── golden/             last known-good artifacts (optional)
//! ```
//!
//! The scenario id is the directory name. Loader is forgiving about
//! missing optional pieces (e.g. a Surface-only scenario has no
//! rubric.md), strict about the required ones.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(transparent)]
pub struct ScenarioId(pub String);

impl ScenarioId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Hydrated scenario. Only the always-present fields are eager;
/// rubric + golden are loaded lazily.
#[derive(Debug, Clone)]
pub struct Scenario {
    pub id: ScenarioId,
    pub root: PathBuf,
    pub inputs: Inputs,
    pub expectations: Expectations,
}

/// Scenario inputs. References into `corpus/` are by stable id —
/// e.g. `brief = "minimal-30s-ad"` resolves to
/// `corpus/briefs/minimal-30s-ad.toml`. Resolved at run time.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Inputs {
    /// Brief id (resolves to corpus/briefs/<id>.toml).
    #[serde(default)]
    pub brief: Option<String>,
    /// Asset map id (resolves to corpus/asset-maps/<id>.jsonc).
    #[serde(default)]
    pub asset_map: Option<String>,
    /// Brand kit id (resolves to corpus/brand-kits/<id>.toml).
    #[serde(default)]
    pub brand_kit: Option<String>,
    /// Per-scenario overrides — scenario-specific args (provider,
    /// AR, agent_test_names, etc.).
    #[serde(default)]
    pub args: toml::Table,
}

/// L1/L2 assertions on the scenario's outputs. The vocab here mirrors
/// `app/src-tauri/evals/scenarios*.toml` so existing scenarios can
/// move without rewriting predicates.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Expectations {
    /// Files the run must produce, relative to `runs/<id>/`.
    #[serde(default)]
    pub artifacts: Vec<String>,
    /// String predicates over JSON / text artifacts.
    #[serde(default)]
    pub text_contains: Vec<String>,
    /// Negative string predicates.
    #[serde(default)]
    pub text_lacks: Vec<String>,
    /// Tool calls that must appear (when driving via MCP).
    #[serde(default)]
    pub tool_name_seen: Vec<String>,
    /// Composition predicates (forwarded to `Composition.Get` after
    /// the run).
    #[serde(default)]
    pub composition_contains: Vec<String>,
    #[serde(default)]
    pub composition_revision_at_least: Option<u64>,
}

impl Scenario {
    /// Load a scenario from its directory. Returns `Err` if the
    /// required files (`inputs.toml`, `expectations.toml`) are
    /// missing or malformed.
    pub fn load(root: impl Into<PathBuf>) -> anyhow::Result<Self> {
        let root: PathBuf = root.into();
        let id = ScenarioId(
            root.file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("scenario root has no filename: {}", root.display())
                })?
                .to_string(),
        );
        let inputs = read_toml(&root.join("inputs.toml"))?;
        let expectations = read_toml(&root.join("expectations.toml"))?;
        Ok(Self {
            id,
            root,
            inputs,
            expectations,
        })
    }

    /// Path to the scenario's rubric.md, if present (L3 only).
    pub fn rubric_path(&self) -> Option<PathBuf> {
        let p = self.root.join("rubric.md");
        p.exists().then_some(p)
    }

    /// List every scenario under `scenarios/`. Sorted by id for
    /// deterministic output.
    pub fn list_all(scenarios_dir: &Path) -> anyhow::Result<Vec<Scenario>> {
        let mut out = Vec::new();
        if !scenarios_dir.exists() {
            return Ok(out);
        }
        for entry in std::fs::read_dir(scenarios_dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            // Underscore prefix marks a template / non-scenario folder
            // (e.g. `_template/`). Skipped so `list` and `run` only
            // see real scenarios.
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('_') {
                continue;
            }
            match Scenario::load(entry.path()) {
                Ok(s) => out.push(s),
                Err(e) => tracing::warn!(
                    "skipping malformed scenario at {}: {e}",
                    entry.path().display()
                ),
            }
        }
        out.sort_by(|a, b| a.id.0.cmp(&b.id.0));
        Ok(out)
    }
}

fn read_toml<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> anyhow::Result<T> {
    if !path.exists() {
        return Ok(T::default());
    }
    let text = std::fs::read_to_string(path)?;
    Ok(toml::from_str(&text)?)
}
