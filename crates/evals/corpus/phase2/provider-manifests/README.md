# Phase 2 Provider Manifests

These files pin the first provider-output contract for end-to-end VSL decisions.
They use the same normalized coordinates consumed by the Gamut planning APIs,
while preserving provider/model/provenance metadata so the eval can distinguish
real signal inputs from text-only heuristics.

Refresh the manifests from a materialized local clip with:

```sh
cargo run --manifest-path packages/gamut/crates/evals/Cargo.toml -- \
  capture-phase2-vsl --clip-id pexels-16873592
```

The capture command verifies the clip hash, probes video metadata with ffprobe,
and writes `ocr.json`, `depth.json`, `segmentation.json`, and
`gamut-decision-trace.json`. The current capture is deterministic and local; it
preserves the exact provider-output contract while native OCR/depth/SAM3 capture
is promoted.
