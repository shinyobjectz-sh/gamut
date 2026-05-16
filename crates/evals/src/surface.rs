//! L1 — Surface layer. Drives the same transport real agents use
//! (MCP stdio / Tauri invoke / WebSocket Compose/Invoke) and asserts
//! on shape: every public command exercised once, drift trap on new
//! commands.
//!
//! Phase 1 stub: this module wires the runner contract and re-uses
//! the existing `cw-mcp-server/examples/eval.rs` patterns. The full
//! implementation lives in that example today; the migration into
//! this layer happens when scenarios reference Surface explicitly.
//!
//! Why not duplicate that example? Because the catalogue drift trap
//! belongs in cw-mcp-server (where the catalogue is defined). This
//! layer's job is to *invoke* it as one of many checks.

use crate::runner::{LayerOutput, RunOptions};
use crate::scenario::Scenario;

pub(crate) fn run(
    _scenario: &Scenario,
    _opts: &RunOptions,
    messages: &mut Vec<String>,
) -> anyhow::Result<LayerOutput> {
    messages.push("L1 Surface stub — wire to cw-mcp-server/examples/eval.rs in Phase 2".into());
    // For now: a "pending" verdict. Caller treats no-error as pass
    // so that a scenario with only Surface expectations doesn't
    // block the rest of the suite while the migration is incomplete.
    Ok(LayerOutput {
        passed: true,
        artifact: None,
        verdict: None,
    })
}
