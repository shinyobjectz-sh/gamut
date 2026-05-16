# Gamut Evals

The eval harness for Gamut, ColorWave's video intelligence package.
It lives next to the code it tests, runs as a single CLI, and produces
inspectable artifacts.

Canonical doctrine: see `../../../../docs/gamut-eval-doctrine.md`.
Roadmap and autonomous work strategy: see `../../../../docs/gamut-roadmap.md`.
Autonomous checkpoint loop: see `../../../../docs/gamut-agent-loop.md`.
Phase 2 real-world proof gates: see `../../../../docs/gamut-phase2-evals.md`.

## Why this exists

Unit tests prove pieces compile and pass their stated contract. Evals
prove the **whole system does real work** — that an agent driving the
Gamut surface produces a watchable video, that captions land where
they should, that the iterate loop actually converges.

The hole evals fill (per the framework discipline):

- **Tests expectation, not implementation.** "After scenario S, the
  rendered MP4 satisfies rubric R" — not "fn X returns Y."
- **Real transport.** Drives MCP stdio / Tauri invoke / WebSocket RPC
  the same way real agents do. Mocks belong in unit tests.
- **Always lands an artifact.** Pipeline+ runs write a file under
  `runs/<scenario>/`. Diff-able, judge-able, inspectable.
- **Drift-trapped.** New Gamut command without a Surface entry
  fails the suite (delegates to `cw-mcp-server/examples/eval.rs`).
- **Honest about deferred.** Provider-dependent / paid / network
  paths surface as `Deferred` with a reason. No silent skips.

## Layers

| Layer | Bar | Speed | Run on |
|-------|-----|-------|--------|
| **L0 Unit** | per-fn `#[cfg(test)]` | ms | every save |
| **L1 Surface** | every command exercised once via real transport; drift trap | seconds | every commit / CI |
| **L2 Pipeline** | multi-step; lands an artifact on disk | tens of seconds | nightly + on-demand |
| **L3 Vision** | rendered artifact judged by Gemini against a rubric | minutes; cost-gated | weekly + on-demand |

Each layer is a strict superset of the previous. `--layer vision` runs
Pipeline first; the judge only fires if Pipeline produced an artifact.

## Filesystem layout

```
packages/gamut/crates/evals/
├── Cargo.toml
├── README.md            this file
├── src/                 lib + bin
├── prompts/             versioned judge prompt templates
├── corpus/              seed inputs (hash-pinned)
│   ├── briefs/          *.toml — durations, platforms, intents
│   ├── asset-maps/      *.jsonc — claude.md format
│   ├── brand-kits/      *.toml — colors, fonts
│   ├── motion/          *.md — MOTION.md style / pacing fixtures
│   ├── frames/          *.png — reference still inputs
│   └── clips/           *.mp4 — small (≤2s) reference videos
├── scenarios/           one folder per scenario (see template below)
├── rubrics/             reusable rubric snippets (caption.md, etc.)
├── runs/                output per run, indexed by timestamp
└── golden/              last-known-good outputs (LFS or .gitignored)
```

## Scenario template

Every scenario is a folder under `scenarios/`:

```
scenarios/<id>/
├── README.md          what this checks + why it exists
├── inputs.toml        refs into corpus + scenario-specific args
├── expectations.toml  L1/L2 assertions (file_exists, text_contains, ...)
└── rubric.md          L3 natural-language pass criteria (optional)
```

A `Surface`-only scenario has just `expectations.toml` (no
`artifacts =`, no `rubric.md`). A `Pipeline` scenario adds artifact
expectations. A `Vision` scenario adds `rubric.md`. The runner picks
the highest layer the scenario supports up to the requested `--layer`
cap.

## Running

Judge credentials are broker-first for local work. Save `GEMINI_API_KEY` in
ColorWave's local secrets so the eval CLI can read the encrypted local vault
without exporting plaintext into the agent shell. `doppler run --` remains an
optional team/CI fallback.

```sh
# Discover what's available — new-format scenarios + legacy agent
# scenarios from scenarios*.toml, in one unified list.
cargo run --manifest-path packages/gamut/crates/evals/Cargo.toml -- list

# One-time local setup when a key currently lives in Doppler/env. This writes
# the encrypted local vault and does not print the secret value.
doppler run -- cargo run --manifest-path packages/gamut/crates/evals/Cargo.toml -- \
  secret-import-env GEMINI_API_KEY

# Run new-format scenarios. Pipeline cap by default; --layer vision
# invokes the Gemini judge (cached by artifact + rubric + prompt
# hash). A bare `run` runs the native scenarios only — legacy
# agent scenarios are opt-in (they need the Tauri app running).
cargo run --manifest-path packages/gamut/crates/evals/Cargo.toml -- run
cargo run --manifest-path packages/gamut/crates/evals/Cargo.toml -- run --layer vision
cargo run --manifest-path packages/gamut/crates/evals/Cargo.toml -- run --only single-clip-draft

# Run empirical benchmarks. This runs repeated trials, requires the
# judge for every artifact, aggregates score distributions, and can
# compare/promote compact JSON baselines under baselines/benchmark/.
cargo run --manifest-path packages/gamut/crates/evals/Cargo.toml -- benchmark --keep-going
cargo run --manifest-path packages/gamut/crates/evals/Cargo.toml -- benchmark --only browser-headless-export --trials 1
cargo run --manifest-path packages/gamut/crates/evals/Cargo.toml -- benchmark --compare latest
cargo run --manifest-path packages/gamut/crates/evals/Cargo.toml -- benchmark --keep-going --promote-baseline latest

# Run a legacy agent scenario through the runner (drives
# cw_eval_agent under the hood; requires the Tauri app to be
# running so the example can read runtime.json).
cargo run --manifest-path packages/gamut/crates/evals/Cargo.toml -- run --only legacy:smoke_responds

# CI-friendly browser export: starts Vite if needed and renders with
# Playwright/Chromium, no Tauri app or runtime.json required.
cargo run --manifest-path packages/gamut/crates/evals/Cargo.toml -- run --only browser-headless-export

# Grade an externally-produced artifact against any scenario's
# rubric.md. Lets you point the judge at a manual Tauri WebCodecs
# export, golden review iteration, or any other off-pipeline file.
cargo run --manifest-path packages/gamut/crates/evals/Cargo.toml -- judge \
    tauri-export-judge ~/Desktop/my-render.mp4

# Print the canonical cw_eval_agent invocation for a legacy
# scenario — useful for triaging from outside the runner.
cargo run --manifest-path packages/gamut/crates/evals/Cargo.toml -- legacy smoke_responds

# Print the last run's summary.
cargo run --manifest-path packages/gamut/crates/evals/Cargo.toml -- report

# Print the latest benchmark report without re-running judges. Add
# --trials when you need artifact paths and per-trial judge status.
cargo run --manifest-path packages/gamut/crates/evals/Cargo.toml -- benchmark-report
cargo run --manifest-path packages/gamut/crates/evals/Cargo.toml -- benchmark-report --trials
```

## Programmatic Tauri renders (Phase 4.1)

Scenarios with `args.render_backend = "tauri-webcodecs"` drive
the Tauri app's WebCodecs renderer through a `Render/Trigger` RPC.
If no live RPC runtime is available, the runner starts Vite + the
Tauri dev app for the duration of the scenario. Auto-started eval apps
default to `args.headless_auto_start = true`, which sets
`COLORWAVE_EVAL_HEADLESS=1` and hides the Tauri window while preserving
the production webview/WebCodecs path. This is unattended desktop
headless; CI hosts still need a desktop-capable webview environment.
The flow:

1. Eval runner shells out to `app/src-tauri/examples/cw_eval_render`.
2. The example connects to the app's RPC server
   (`runtime.json`) and sends `Render/Trigger` carrying the
   fixture HTML + resolution + format + dest path.
3. The server emits `rpc:render_trigger`; the JS listener in
   `src/lib/renderEvalBridge.ts` installs the composition, runs
   `renderComposition()`, and writes the bytes via
   `render_save_video`.
4. JS calls `render_eval_complete`; the server returns a
   `RenderTriggerResponse` with the saved-file metadata.
5. The pipeline picks up `runs/<id>/render.<ext>` as the
   scenario's artifact; the L3 vision judge grades it.

Fixtures live under `corpus/compositions/<id>.html`. The bundled
`minimal-3s.html` is the smallest viable smoke. Add a sibling
fixture (one expectation per scenario) for content-specific
quality checks.

## Browser-Headless Exports

Scenarios with `args.render_backend = "browser-headless"` shell out to
`app/scripts/headless-render.mjs`. The script starts Vite if
`127.0.0.1:1420` is not already serving, launches Playwright Chromium in
headless mode, imports the real app render modules, writes
`runs/<id>/render.webm`, and records `headless-render-report.json`.

Use this path for CI and browser-renderer regressions. It does not
exercise Tauri RPC, `runtime.json`, or native save/MP4 conversion; keep
`tauri-export-judge` for production desktop shell coverage.

## Empirical Benchmarks

`run` remains the fast correctness sweep. `benchmark` is the empirical
capability sweep for judging how Gamut behaves as the non-deterministic
video intelligence layer behind ColorWave.

Benchmark mode:

- runs each selected native scenario for one or more trials;
- requires a judge verdict for every produced artifact;
- records pass rate, median score, p10/p90 score, mean duration, and hard
  failures;
- writes `runs/benchmarks/latest.json` plus timestamped reports;
- optionally compares against compact JSON baselines in
`baselines/benchmark/`.

Phase 2 scenarios are opt-in gates for claims that need real corpora, provider
outputs, comparative edits, long-form workflows, or app UI export artifacts.
They set `default_run_enabled = false` and `benchmark_enabled = false`, so the
normal correctness sweep and promoted Phase 1 baseline stay green while the
unproven claims remain executable:

```sh
cargo run --manifest-path packages/gamut/crates/evals/Cargo.toml -- run --keep-going \
  --only phase2-real-video-generalization \
  --only phase2-production-vsl-signals \
  --only phase2-aesthetic-optimality-comparative \
  --only phase2-longform-variance-robustness \
  --only phase2-ui-export-coverage
```

Scenario metadata can be supplied under `[args]` in `inputs.toml`:

```toml
[args]
benchmark_area = "draft"       # draft, motion, vsl, render, source_policy, ...
deterministic = false          # false defaults to five trials
default_trials = 5
baseline_id = "brief-ad-v1"
```

If metadata is omitted, the benchmark infers a capability area from the
scenario id and treats the scenario as deterministic. Baseline promotion
should only happen after reviewing the artifacts and judge rationales; the
baseline stores summaries, not rendered videos.

## Headless observability artifacts

Every corpus-backed Pipeline scenario now writes `observability.json`
alongside `draft.json`, `wireframe.json`, and `summary.json`. This
artifact is the Tauri-free way to inspect what the draft pipeline did
with scene roles, source kinds, transitions, overlays/captions, motion
intents, brand hints, and optional `MOTION.md` guidance.

Set `args.motion_md = "<id>"` to load
`corpus/motion/<id>.md` through Gamut's motion parser and embed
its resolved style, pacing, caption, composition, and transition fields
into `observability.json`. The `motion-md-observability` scenario is the
canonical smoke for this path.

## What lives where (vs. existing test surfaces)

- **Per-crate `#[cfg(test)] mod tests`** — L0 only. Don't move them.
- **`packages/server/examples/eval.rs`** — L1. The catalogue
  drift trap belongs in the MCP server (where the catalogue lives).
  This crate's L1 wraps that example as one of many checks.
- **`app/src-tauri/examples/cw_eval_*.rs`** — L1 (live-app smoke
  via the WebSocket RPC). Keep there; this crate's L1 invokes them.
- **`app/src-tauri/evals/scenarios*.toml` + `runs/*.json`** — predates
  this crate; will migrate into `packages/gamut/crates/evals/scenarios/`
  as scenarios are touched. No big-bang migration.
- **`app/src-tauri/src/compose/diagnostics.rs`** (`compose_run_diagnostics`)
  — in-app self-test, surfaced via Settings UI. Stays in app; this
  crate's Surface layer can call it via the RPC bridge.

## When to add an eval

Triggers (all of these should produce a new scenario or extend an
existing one):

- New `#[tauri::command]` in `app/src-tauri/src/compose/` →
  Surface entry (and a Pipeline entry if it's part of a multi-step
  flow).
- New `vsl` HTTP endpoint → at least a Surface entry.
- New gen provider → Pipeline + Vision scenario covering its
  happy path.
- New consumer (caption, transition, thumbnail) → Vision scenario
  with a rubric.md describing what success looks like for that
  consumer specifically.
- A user-visible regression — bake the regression's specific failure
  mode into a rubric so the judge catches it forever.

## Anti-patterns

- **Testing implementation.** "Function X must call function Y" —
  the eval doesn't care; the rubric does.
- **Mocking the transport.** Mocks pass while real users break.
- **Fake artifacts.** "Returns success: true" without producing a file
  is a Surface check, not a Pipeline eval.
- **Silent skips.** A `Deferred` case must carry a reason
  ("provider unreachable", "paid path", "model not on disk").
- **Updating golden without explaining why.** Golden updates need a
  one-line commit message stating *what changed and was that
  intentional*.

## See also

- `packages/gamut/README.md` — the package-level map for Gamut and
  its internal crate boundaries.
- `docs/evals-runbook.md` — headless-container command sequence,
  prerequisites, and current Tauri-render setup blockers.
- `docs/secrets.md` — local secret broker first, Doppler as optional team/CI
  integration.
