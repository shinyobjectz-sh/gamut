#!/usr/bin/env python3
"""
Fetch YAMNet ONNX into models/audio/.

YAMNet (Google, 2019) — MobileNetV1-based audio classifier trained on
AudioSet's 521 classes. Per ~0.96s window of 16 kHz mono audio, outputs:
  - scores:     [521]   per-class confidences
  - embeddings: [1024]  bottleneck audio features

We use it for both: scores give us free coarse labels (music/speech/
applause/dog/...), embeddings give us a trainable substrate for any
audio head we want later (mood, language, SFX type).

Try direct ONNX mirrors; fall back to converting from TFLite via
tf2onnx if needed.

Output: models/audio/yamnet.onnx (~14 MB raw, ~3.5 MB quantized)
"""

import os
import pathlib
import sys
import urllib.request

OUT_DIR = pathlib.Path(__file__).resolve().parent.parent / "models" / "audio"
OUT_DIR.mkdir(parents=True, exist_ok=True)
DST = OUT_DIR / "yamnet.onnx"
LABELS_DST = OUT_DIR / "yamnet_class_map.csv"

if DST.exists() and LABELS_DST.exists():
    print(f"✓ already have {DST.name} ({DST.stat().st_size/1e6:.1f} MB) + labels")
    sys.exit(0)

SOURCES = [
    "https://huggingface.co/onnx-community/yamnet/resolve/main/onnx/model.onnx",
    "https://huggingface.co/Xenova/yamnet/resolve/main/onnx/model.onnx",
    "https://huggingface.co/microsoft/yamnet/resolve/main/yamnet.onnx",
]
LABELS_SOURCES = [
    "https://raw.githubusercontent.com/tensorflow/models/master/research/audioset/yamnet/yamnet_class_map.csv",
]

token = os.environ.get("HF_TOKEN")
def _fetch(url, dst):
    req = urllib.request.Request(url)
    if token: req.add_header("Authorization", f"Bearer {token}")
    with urllib.request.urlopen(req) as r, open(dst, "wb") as f:
        while True:
            chunk = r.read(1 << 20)
            if not chunk: break
            f.write(chunk)

def _try(urls, dst, min_size):
    last = None
    for url in urls:
        try:
            print(f"trying {url} …")
            _fetch(url, dst)
            if dst.stat().st_size > min_size:
                print(f"  ✓ wrote {dst.name} ({dst.stat().st_size/1e6:.2f} MB)")
                return True
            dst.unlink(missing_ok=True)
        except Exception as e:
            last = e
            print(f"  failed: {e}")
            dst.unlink(missing_ok=True)
    print(f"  all sources failed, last: {last}", file=sys.stderr)
    return False

if not LABELS_DST.exists():
    if not _try(LABELS_SOURCES, LABELS_DST, 5_000):
        sys.exit(1)

if not DST.exists():
    if not _try(SOURCES, DST, 1_000_000):
        # Last-resort: convert from TFHub. Heavy path; only run when
        # the user explicitly asks for it.
        print("\nDirect mirrors failed. To convert from TFHub manually:",
              file=sys.stderr)
        print("  uv pip install tensorflow tensorflow-hub tf2onnx",
              file=sys.stderr)
        print("  python -m tf2onnx.convert "
              "--saved-model $(python -c \"import tensorflow_hub as h; "
              "print(h.resolve('https://tfhub.dev/google/yamnet/1'))\") "
              f"--output {DST} --opset 17", file=sys.stderr)
        sys.exit(1)

print(f"\n✓ done: {DST}")
