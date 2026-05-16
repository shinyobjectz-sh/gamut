# browser-headless-export — render without Tauri

This scenario renders the same minimal composition fixture through a
headless Playwright/Chromium browser instead of the Tauri WebCodecs RPC
path. It is the CI-friendly export path: no desktop webview, no
`runtime.json`, no Tauri app process.

The renderer still imports the real app modules from Vite:

- `src/lib/composition.svelte.js`
- `src/lib/render.js`

That keeps the frame capture and WebCodecs implementation close to the
user-facing export path while removing the Tauri shell dependency.

Use this scenario for browser/CI regressions. Keep
`tauri-export-judge` for production-shell regressions, because only the
Tauri scenario exercises the actual desktop RPC bridge and native save
command.

## Benchmark Status

On 2026-05-10, the Playwright render report recorded a 3463ms export, but
`ffprobe` saw a 0.8s WebM and the judge rejected the artifact as not satisfying
the video-export rubric. The WebCodecs renderer now writes a terminal frame at
the composition end and the headless report records `probed_duration_ms` so the
duration contract is visible in artifacts. The scenario extracts
`render-poster.png` for judge review because Gemini may treat inline WebM as a
static image; the judge grades visual integrity while ffprobe covers duration.
Run the scenario directly for render debugging:

```sh
cargo run --manifest-path packages/gamut/crates/evals/Cargo.toml -- run --only browser-headless-export
```
