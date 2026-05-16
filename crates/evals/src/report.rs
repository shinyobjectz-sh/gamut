//! Run reporting. Aggregates `RunOutcome`s into a top-level summary
//! and writes JSON + a human-readable banner.
//!
//! Output convention:
//!
//! - `runs/latest.json` — machine-readable summary; symlink-style
//!   to the most recent run.
//! - `runs/<timestamp>/report.json` — full per-run record.
//! - stdout — terse banner with pass/fail counts.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::runner::RunOutcome;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub started_at_unix: i64,
    pub commit: Option<String>,
    pub layer_cap: crate::Layer,
    pub outcomes: Vec<RunOutcome>,
}

impl Report {
    pub fn pass_count(&self) -> usize {
        self.outcomes.iter().filter(|o| o.passed).count()
    }
    pub fn fail_count(&self) -> usize {
        self.outcomes.iter().filter(|o| !o.passed).count()
    }
    pub fn total(&self) -> usize {
        self.outcomes.len()
    }

    /// Write the report to `runs_dir/latest.json` (overwriting) and
    /// `runs_dir/<timestamp>/report.json` (append-only history).
    pub fn write(&self, runs_dir: &Path) -> anyhow::Result<()> {
        std::fs::create_dir_all(runs_dir)?;
        let json = serde_json::to_vec_pretty(self)?;
        std::fs::write(runs_dir.join("latest.json"), &json)?;

        let stamp = self.started_at_unix.to_string();
        let stamp_dir = runs_dir.join(&stamp);
        std::fs::create_dir_all(&stamp_dir)?;
        std::fs::write(stamp_dir.join("report.json"), &json)?;
        Ok(())
    }

    /// One-line banner for stdout.
    pub fn banner(&self) -> String {
        format!(
            "evals: {pass} pass, {fail} fail (of {total}) — layer cap {layer:?}",
            pass = self.pass_count(),
            fail = self.fail_count(),
            total = self.total(),
            layer = self.layer_cap,
        )
    }
}
