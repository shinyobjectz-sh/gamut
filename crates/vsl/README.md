# vsl

Native/standalone runtime that runs DINOv3 feature extraction,
Whisper-large-v3 transcription (via Groq), and pyannote speaker
diarization. Streams output to Convex via the HTTP endpoints in
`apps/colorwave-app/convex/videoReframeHttp.ts`.

In the Tauri desktop app: linked directly as the `vsl` Rust
library and invoked through native `reframe_*` commands. No localhost
worker is required.

For browser/dev tooling: `cargo run` starts the standalone HTTP server on
`127.0.0.1:8787`.

## First-time setup

1. Install system ffmpeg (`brew install ffmpeg` on macOS).
2. Copy `../colorwave-app/.env.local` keys into this dir's env (the worker
   reads from process env; if running standalone, `dotenvy` will load any
   `.env.local` next to the binary).
3. Accept the pyannote license once at
   https://hf.co/pyannote/speaker-diarization-3.1 — your `HF_TOKEN` must
   come from the same account that accepted.
4. Model weights live under `./models/` for local development. The
   desktop app treats bundled resources as the production source and
   can repair/copy them into app data on first launch via
   `reframe_repair_models`; `REFRAME_MODELS_DIR` remains the explicit
   developer override.

For packaged desktop builds, stage the local bundle before `tauri build`:

```bash
app/src-tauri/scripts/prepare-vsl-models-resource.sh
```

That copies `packages/gamut/crates/vsl/models` into
`app/src-tauri/resources/vsl/models`, which Tauri bundles as
`vsl/models`. The app can use the resource directly or repair it into
`<app-data>/vsl/models`.

## Endpoints

| Method | Path                    | Auth                          | Purpose                       |
|--------|-------------------------|-------------------------------|-------------------------------|
| GET    | `/health`               | open                          | liveness + version            |
| POST   | `/extract`              | `x-reframe-worker-secret`     | start extraction job          |
| POST   | `/extract/{jobId}/cancel` | `x-reframe-worker-secret`   | best-effort cancellation      |
| GET    | `/jobs/{jobId}`         | `x-reframe-worker-secret`     | poll job status               |

The shared secret defaults to `dev-shared-secret` and is overridden by
`REFRAME_WORKER_SECRET` in env. It applies only to the standalone HTTP
server; the Tauri desktop path uses in-process commands.

## Modules

```
src/
  lib.rs           — in-process runtime used by Tauri
  main.rs          — standalone HTTP entry: load env, init tracing, start server
  server.rs        — axum routes + shared job dispatcher (+ Convex callbacks)
  types.rs         — shared structs in camelCase wire format
  cache.rs         — sled-backed feature cache, keyed by featureHash
  convex_client.rs — POST /reframe/{progress,frames,audio} (worker-secret)
  dino.rs          — ONNX backbone + ffmpeg shell-out frame sampler
  heads/           — face + saliency MLP heads, registry, post-processing
  tracking.rs      — temporal IoU matcher → stable tracking_ids
  audio.rs         — Groq Whisper transcribe + pyannote (stub for now)
  training.rs      — head training scaffolding
scripts/
  scrape-unsplash.ts  — pull Unsplash photos for still-image training
  scrape-pexels.ts    — pull Pexels videos for motion / tracking training
  _env.ts             — env loader (looks at colorwave-app/.env.local)
  _manifest.ts        — append-only JSONL training manifest
tools/
  export-dino.py        — mint DINOv3 ONNX (fallback if HF mirror missing)
  auto-label-faces.py   — run MediaPipe over scraped Unsplash → face labels
  train-face-head.py    — train MLP face head on frozen DINOv3 features
  train-saliency-head.py — train saliency head from labeling-studio clicks
  diarize.py            — pyannote speaker diarization (one-shot per clip)
```

## Speaker diarization (pyannote)

Multi-speaker support comes from `pyannote/speaker-diarization-3.1` invoked
via `tools/diarize.py`. The Rust worker spawns one Python process per clip.
On any failure (missing Python, missing license acceptance, etc.) the
worker logs and falls back to single-speaker mode without aborting the run.

One-time setup:

```bash
pip install pyannote.audio torch
huggingface-cli login                         # accept the license once
# at https://hf.co/pyannote/speaker-diarization-3.1
```

The worker passes `HF_TOKEN` to the script automatically. Override the
Python interpreter or script path with:

```bash
REFRAME_PYTHON=/opt/conda/envs/diar/bin/python  cargo run
REFRAME_DIARIZE_SCRIPT=/path/to/diarize.py      cargo run
```

## Training the face head

```bash
# 1. Scrape (one-time, ~30 min)
bun run scrape:unsplash

# 2. Auto-label with MediaPipe teacher
pip install mediapipe opencv-python
python tools/auto-label-faces.py
# → cache/training/face-labels.jsonl

# 3. Train + export
pip install torch transformers onnx pillow tqdm
python tools/train-face-head.py
# → models/heads/face.onnx

# 4. Restart the worker. FrameIndex.objects starts containing faces.
cargo run
```

## Training the saliency head

The saliency head is trained on user clicks recorded by the in-app
labeling studio (`reframeLabels` rows with `kind = "subject_pick"`).
Click ≈ "this is the subject"; the head learns to reproduce that
attention from DINOv3 features.

```bash
# 1. Click around in the colorwave-app labeling studio.
#    Each click writes a row to Convex via api.videoReframe.recordLabel.

# 2. Pull labels back out for training.
bun run fetch:labels                 # → cache/training/labels-subject_pick.jsonl

# 3. Train + export. Each label is a Gaussian peak on a 32×32 target;
#    the head learns to predict the soft heatmap.
python tools/train-saliency-head.py
# → models/heads/saliency.onnx

# 4. Restart the worker. FrameIndex.saliency_peak starts firing,
#    feeding the editor BT's saliency branch.
cargo run
```

Both heads share the same architecture (2-layer MLP, ~25k params, sigmoid
output) and ONNX signature, so the worker code paths are symmetric — drop
in `<name>.onnx`, restart, done.

## DINOv3 weights

On first run the worker tries to download an ONNX export from
`onnx-community/dinov3-vits16-pretrain-lvd1689m-ONNX`. If that repo is
missing or stale:

```bash
pip install torch transformers onnx
huggingface-cli login          # accept the model license
python tools/export-dino.py    # writes models/dinov3/model.onnx
```

After that, restart the worker — it reads the local file directly.

## Building the training corpus

```bash
# default queries cover portraits / dialogue / multi-subject scenes
bun run scrape:unsplash
bun run scrape:pexels

# or target a category
bun run scrape:unsplash -- --query "two people talking" --count 100
bun run scrape:pexels   -- --query "interview" --count 30 --quality hd
```

Output lands in `cache/training/{unsplash,pexels}/` with a shared
`cache/training/manifest.jsonl` that the head trainer reads.
