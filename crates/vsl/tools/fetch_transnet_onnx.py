#!/usr/bin/env python3
"""
Fetch TransNetV2 ONNX into models/scenecut/.

TransNetV2 (Soucek & Lokoc, 2020) — robust shot-boundary detector.
Input: 100 frames stacked, each 27×48 (NHWC) RGB.
Output: per-frame transition score in [0, 1] over a 100-frame window.

Mirrors I'll try:
  - onnx-community/transnetv2 (most reliable)
  - tubebox/transnetv2 (community port)

Output: models/scenecut/transnetv2.onnx (~10 MB)
"""

import os
import pathlib
import sys
import urllib.request

OUT_DIR = pathlib.Path(__file__).resolve().parent.parent / "models" / "scenecut"
OUT_DIR.mkdir(parents=True, exist_ok=True)
DST = OUT_DIR / "transnetv2.onnx"

if DST.exists():
    print(f"✓ already have {DST.name} ({DST.stat().st_size/1e6:.1f} MB)")
    sys.exit(0)

SOURCES = [
    "https://huggingface.co/onnx-community/transnetv2/resolve/main/onnx/model.onnx",
    "https://huggingface.co/Xenova/transnetv2/resolve/main/onnx/model.onnx",
    "https://huggingface.co/tubebox/transnetv2/resolve/main/transnetv2.onnx",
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

last = None
for url in SOURCES:
    try:
        print(f"trying {url} …")
        _fetch(url, DST)
        if DST.stat().st_size > 1_000_000:
            print(f"✓ wrote {DST} ({DST.stat().st_size/1e6:.1f} MB)")
            sys.exit(0)
        DST.unlink(missing_ok=True)
    except Exception as e:
        last = e
        print(f"  failed: {e}")
        DST.unlink(missing_ok=True)

print(f"\nAll sources failed. Last error: {last}", file=sys.stderr)
print("Manual fallback: clone https://github.com/soCzech/TransNetV2 and export via tf2onnx.",
      file=sys.stderr)
sys.exit(1)
