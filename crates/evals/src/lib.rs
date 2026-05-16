//! colorwave-evals — the eval harness for colorwave.
//!
//! Four layers, strict supersets:
//!
//! - **L0 Unit** — inline `#[cfg(test)] mod tests` per crate. Not
//!   exposed here; runs via `cargo test`.
//! - **L1 Surface** — every public command exercised once via its
//!   real transport (Tauri invoke / MCP stdio / WebSocket RPC) with
//!   a drift-trap that fails the suite if a new command lacks a
//!   case. Implemented in [`surface`].
//! - **L2 Pipeline** — multi-step flows mirroring agent sessions,
//!   each landing an artifact on disk under `runs/<scenario>/`.
//!   Implemented in [`pipeline`].
//! - **L3 Vision** — rendered artifacts rated by a vision judge
//!   against a rubric.md. Verdict cached by (artifact-hash,
//!   rubric-hash). Implemented in [`judge`].
//!
//! Anchors (filesystem):
//!
//! ```text
//! packages/gamut/crates/evals/
//! ├── corpus/        seed inputs (briefs, asset-maps, frames, clips)
//! ├── scenarios/     one folder per scenario
//! ├── rubrics/       reusable rubric snippets for L3
//! ├── runs/          per-run output (JSON + artifacts)
//! └── golden/        last-known-good outputs (LFS or .gitignored)
//! ```
//!
//! Run via:
//!
//! ```sh
//! doppler run -- cargo run -p colorwave-evals -- list
//! doppler run -- cargo run -p colorwave-evals -- run <scenario>
//! doppler run -- cargo run -p colorwave-evals -- run --layer vision <scenario>
//! ```

pub mod benchmark;
pub mod corpus;
pub mod gemini;
pub mod judge;
pub mod legacy;
pub mod local_secrets;
pub mod longform_raw;
pub mod pipeline;
pub mod render;
pub mod report;
pub mod rubric;
pub mod runner;
pub mod scenario;
pub mod surface;
pub mod video_review;

pub use runner::{run_scenario, RunOptions, RunOutcome};
pub use scenario::{Scenario, ScenarioId};

/// Eval layer. The `Layer::Vision` variant is a strict superset of
/// `Pipeline`; running `--layer vision` runs Pipeline first and only
/// invokes the judge if the pipeline produced an artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layer {
    /// L1. Per-command catalogue coverage; transport-level happy
    /// path; drift trap.
    Surface,
    /// L2. Multi-step scenario; lands an artifact on disk.
    Pipeline,
    /// L3. Pipeline + vision judge against rubric.md.
    Vision,
}
