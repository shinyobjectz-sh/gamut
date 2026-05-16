# agent-stock-portland-render-review

Runs the live Colorwave agent through the Portland stock-promo brief, captures
the agent-authored CW XML and cwtest sidecar, renders that generated XML, runs
the local CW XML assertions, and sends the resulting video plus metadata to the
Gemini `stock-agent` reviewer.

This is the full-pipeline counterpart to fixture-backed CW XML render proofs:
the XML, tests, media choices, and copy come from the agent run.

Run with the Tauri app open and signed in:

```sh
CARGO_TARGET_DIR=/tmp/cw-evals-target doppler run -- cargo run \
  --manifest-path packages/gamut/crates/evals/Cargo.toml -- \
  run --only agent-stock-portland-render-review --keep-going
```
