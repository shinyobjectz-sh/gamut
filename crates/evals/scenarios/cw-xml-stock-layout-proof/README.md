# cw-xml-stock-layout-proof

Browser-headless CW XML render using real local stock footage from the
Phase 2 Pexels cache.

This is intentionally more complex than the render-smoke fixture:

- three real video clips;
- three shots and scenes;
- text placement around people, faces, and screen/room context;
- CW XML constraints for safe area, negative space, saliency, and OCR avoidance;
- sampled frame/box checks through `composition.cwtest.toml`;
- intended Gemini review profile: `stock-agent`.

Run:

```sh
CARGO_TARGET_DIR=/tmp/cw-evals-target cargo run \
  --manifest-path packages/gamut/crates/evals/Cargo.toml -- \
  run --only cw-xml-stock-layout-proof --keep-going
```

The scenario declares `review_profile = "stock-agent"`, so the pipeline also
writes `video-review-report.json` and fails the eval if Gemini finds a video
review failure.

To rerun just the review manually:

```sh
CARGO_TARGET_DIR=/tmp/cw-evals-target doppler run -- cargo run \
  --manifest-path packages/gamut/crates/evals/Cargo.toml -- \
  review-video packages/gamut/crates/evals/runs/cw-xml-stock-layout-proof/render.webm \
  --profile stock-agent \
  --metadata packages/gamut/crates/evals/runs/cw-xml-stock-layout-proof/headless-render-report.json \
  --metadata packages/gamut/crates/evals/runs/cw-xml-stock-layout-proof/cw-xml-test-report.json
```
