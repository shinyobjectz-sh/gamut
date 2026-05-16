#!/usr/bin/env python3
"""
Pyannote speaker diarization wrapper. One-shot: takes a WAV path on argv,
emits a single JSON line on stdout. Designed to be spawned per-clip from
the Rust worker (see src/audio.rs::pyannote_diarize).

Output:
  { "turns": [{"startMs": 0, "endMs": 2400, "speakerId": "speaker_0"}, ...],
    "confidence": 0.85 }

Errors go to stderr and the process exits non-zero so the Rust side can
surface a clear log line.

Prereqs (one-time):
  pip install pyannote.audio
  huggingface-cli login        # accept the model license at
                               # https://hf.co/pyannote/speaker-diarization-3.1
  export HF_TOKEN=hf_...       # the worker also passes this through
"""

import json
import os
import sys

def fail(msg: str) -> None:
    print(json.dumps({"error": msg}), file=sys.stderr)
    sys.exit(1)

def main() -> int:
    if len(sys.argv) != 2:
        fail("usage: diarize.py <wav_path>")

    wav_path = sys.argv[1]
    if not os.path.exists(wav_path):
        fail(f"wav not found: {wav_path}")

    hf_token = os.environ.get("HF_TOKEN", "").strip()
    if not hf_token:
        fail("HF_TOKEN not set")

    # Imports are lazy so a `--help` or arg-error path doesn't pay the
    # ~3 s torch/pyannote load cost.
    try:
        import torch
        from pyannote.audio import Pipeline
    except ImportError as e:
        fail(f"missing deps — `pip install pyannote.audio torch`: {e}")

    # pyannote 3.x renamed `use_auth_token` → `token`. Try the new name
    # first and fall back so this works across versions.
    try:
        pipeline = Pipeline.from_pretrained(
            "pyannote/speaker-diarization-3.1",
            token=hf_token,
        )
    except TypeError:
        pipeline = Pipeline.from_pretrained(
            "pyannote/speaker-diarization-3.1",
            use_auth_token=hf_token,
        )
    if pipeline is None:
        fail("pipeline loader returned None — check HF token + license acceptance "
             "at https://hf.co/pyannote/speaker-diarization-3.1")

    # Pick the fastest available device. pyannote 3.1 supports MPS+CUDA.
    if torch.cuda.is_available():
        pipeline.to(torch.device("cuda"))
    elif getattr(torch.backends, "mps", None) and torch.backends.mps.is_available():
        pipeline.to(torch.device("mps"))

    diarization = pipeline(wav_path)

    # Normalize speaker IDs to "speaker_0", "speaker_1", ... so the Rust
    # side never has to know about pyannote's "SPEAKER_00" convention.
    speaker_map: dict[str, str] = {}
    turns = []
    for turn, _track, raw_id in diarization.itertracks(yield_label=True):
        if raw_id not in speaker_map:
            speaker_map[raw_id] = f"speaker_{len(speaker_map)}"
        turns.append({
            "startMs":   int(turn.start * 1000),
            "endMs":     int(turn.end   * 1000),
            "speakerId": speaker_map[raw_id],
        })

    # pyannote doesn't expose a single confidence; we use a heuristic
    # based on how decisively segments map to a single speaker. v0 just
    # reports a fixed 0.85 when the run succeeds — the editor's BT only
    # uses this as a coarse gate.
    print(json.dumps({"turns": turns, "confidence": 0.85}))
    return 0


if __name__ == "__main__":
    sys.exit(main())
