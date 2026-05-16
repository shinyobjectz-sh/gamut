# tauri-export-judge — grade a Tauri WebCodecs render

This scenario drives an output through the **real** colorwave Tauri
renderer (the production WebCodecs path in `app/src/lib/render.js`)
and grades that artifact against a vision rubric, without substituting
the L2 pipeline's ffmpeg fast-check render.

## Why this exists

The Phase 3.5 ffmpeg fast-check renders wireframe geometry, not the
finished composition. A WebCodecs export is what users actually see:
real motion graphics, real timing, real visual quality. When a
visible regression matters, grade *that* output, not the wireframe.

## How to use

### Automated (preferred)

Run:

```sh
doppler run -- cargo run -p colorwave-evals -- \
  run --layer vision --only tauri-export-judge
```

The runner sends a `Render/Trigger` RPC carrying the fixture
under `corpus/compositions/minimal-3s.html`; the JS listener in
`src/lib/renderEvalBridge.ts` installs the composition, runs the
WebCodecs path, and writes the bytes to `runs/<id>/render.webm`.
If the app is not already running, the eval starts Vite + the Tauri
dev app, waits for RPC readiness, and tears both down after the
scenario. Auto-started eval apps run with `COLORWAVE_EVAL_HEADLESS=1`,
which hides the Tauri window while keeping the production webview alive
for WebCodecs. The judge then grades the rendered file against this
scenario's `rubric.md`.

Override the fixture / resolution / format via `inputs.toml`'s
`[args]` block. Set `headless_auto_start = false` there when debugging
and you want to see the app window.

### Manual (judge an ad-hoc export)

1. Trigger an export through the Render modal (Render → Save).
   Pick `webm` or `mp4` and a known path.
2. Run the judge directly:

   ```sh
   doppler run -- cargo run -p colorwave-evals -- \
     judge tauri-export-judge ~/Desktop/colorwave-eval-export.mp4
   ```

Either path prints a `{pass, score, rationale}` JSON and caches
the verdict by (artifact-hash, rubric-hash, prompt-hash). Re-runs
against the same artifact + rubric are free.

## Adapting the rubric

The shipped `rubric.md` is intentionally generic — verifies
duration plausibility, stable framing, and that the export is a
real video file (not an empty container). For specific quality
checks (caption legibility, motion-graphic synchronisation, brand
palette adherence, etc.) duplicate this scenario and tighten the
rubric per use case. Keep one scenario = one expectation.

## Implementation notes

The automation lives in three places:

- `proto/colorwave.proto` — `service Render { Trigger ... }`
- `app/src-tauri/src/rpc/render_bridge.rs` + the dispatcher in
  `lib.rs` route the request to the JS listener in `App.svelte`.
- `app/src-tauri/examples/cw_eval_render.rs` is the CLI shim the
  eval crate shells out to; it does the WebSocket handshake.

The pipeline branch in `colorwave-evals/src/pipeline.rs`
(`run_tauri_render`) reads `args.fixture_html` + `args.dest_format`
+ `args.{width,height,fps}` + `args.headless_auto_start` from this
scenario's `inputs.toml`.
