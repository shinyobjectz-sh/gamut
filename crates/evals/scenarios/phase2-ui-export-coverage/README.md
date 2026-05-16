# phase2-ui-export-coverage

Opt-in Phase 2 gate for proving production app UI export flows, beyond
browser-headless rendering.

The gate proves committed UI-export evidence exists. The judged automation
layer lives in `phase2-ui-export-automation-benchmark`, which drives a headless
render-modal harness through success, cancellation, and error states while
checking the production `RenderModal.svelte` labels still exist.
