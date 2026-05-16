# phase2-ui-export-automation-benchmark

Headless Playwright benchmark for the ColorWave render modal's success,
cancel, and error flows.

The automation checks that `RenderModal.svelte` still exposes the production
labels/states, drives a modal UI harness through the three export paths, and
writes a report plus screenshots under `runs/`. It complements the Tauri/RPC
render benchmark by covering user-facing modal states that are not visible from
the headless render path alone.
