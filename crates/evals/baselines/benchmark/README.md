# Benchmark Baselines

Compact benchmark baselines live in this directory. They summarize scenario
score distributions and thresholds; they do not replace the full artifacts under
`runs/benchmarks/`.

## Current Calibration Notes

- `latest.json` is the reviewed benchmark baseline for the default native matrix
  including browser-headless export, cross-AR render quality scenarios, and the
  first Phase 2 production VSL signal contract benchmark.
- `browser-headless-export` records `probed_duration_ms` in
  `headless-render-report.json` so the WebM duration contract is visible before
  a judge scores the artifact.
- Cross-AR render quality scenarios verify WebM duration in the headless report
  and judge `render-poster.png` for nonblank output, caption readability,
  subject preservation, and overlay occlusion.
- `phase2-production-vsl-signals` validates committed OCR, depth, and
  segmentation provider-output manifests plus a Gamut decision trace. It is a
  contract benchmark; live provider capture remains tracked separately.
- `phase2-real-video-decision-benchmark` consumes the hash-pinned real-video
  corpus manifest, verifies materialized clip hashes, and judges per-clip Gamut
  planning decisions before full real-video render/edit benchmarks land.
- `phase2-aesthetic-pairwise-benchmark` materializes Gamut-vs-baseline
  candidate pairs from the Phase 2 aesthetic manifest and judges a rendered
  contact sheet for hierarchy, readability, occlusion, and subject protection.
- `phase2-longform-*-benchmark` scenarios run three trials each over the Phase
  2 long-form founder-story, recipe-tutorial, and real-estate workflows. They
  judge `summary.json` while requiring draft, wireframe, ffmpeg render,
  export-report, and observability artifacts.
- `phase2-ui-export-automation-benchmark` drives the render modal success,
  cancel, and error paths headlessly, emits screenshots for each final state,
  and checks the production modal labels remain present.
- Baseline promotion still requires judge credentials and artifact/rationale
  review. Do not promote from a report with failing scenarios.
