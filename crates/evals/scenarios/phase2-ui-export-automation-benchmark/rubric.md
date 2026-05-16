# Rubric - Phase 2 UI Export Automation

You are reviewing `ui-export-flow-report.json`, produced by headless UI
automation for the ColorWave render modal.

Hard requirements:

- The source check confirms the production `RenderModal.svelte` still contains
  the expected render, cancel, save, and error UI labels.
- The success flow reaches a saved final state and records a saved path.
- The cancel flow returns to idle and does not report partial success.
- The error flow reaches an error state, surfaces the simulated encoder
  failure, and leaves retry available.
- Screenshots are emitted for success, cancel, and error states.

Score guidance:

- 0.90-1.00: all three UI flows are automated with concrete final states and
  screenshots.
- 0.70-0.89: all flows exist, but one report field is thin.
- 0.55-0.69: only partial flow coverage or weak linkage to the production modal.
- Below 0.55: missing, non-automated, or not tied to the export modal.
