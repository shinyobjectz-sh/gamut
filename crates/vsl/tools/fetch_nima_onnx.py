#!/usr/bin/env python3
"""
Fetch NIMA (Neural Image Assessment) ONNX into models/aesthetic/.

NIMA (Talebi & Milanfar, 2017) — MobileNetV2 trained on AVA dataset.
Output: 10-bin distribution over quality score 1..10. Mean of the
distribution is the aesthetic score.

Try multiple ONNX mirrors. If all fail, fall back to converting
shimaa83/NIMA from torch to ONNX.

Output: models/aesthetic/nima.onnx (~14 MB)
"""

import os
import pathlib
import sys
import urllib.request

OUT_DIR = pathlib.Path(__file__).resolve().parent.parent / "models" / "aesthetic"
OUT_DIR.mkdir(parents=True, exist_ok=True)
DST = OUT_DIR / "nima.onnx"

if DST.exists():
    print(f"✓ {DST.name} already exists ({DST.stat().st_size/1e6:.1f} MB)")
    sys.exit(0)

SOURCES = [
    "https://huggingface.co/onnx-community/nima/resolve/main/onnx/model.onnx",
    "https://huggingface.co/Xenova/nima/resolve/main/onnx/model.onnx",
    "https://huggingface.co/idealo/image-quality-assessment/resolve/main/nima.onnx",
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

print(f"\nAll direct mirrors failed. Last: {last}", file=sys.stderr)
print("Manual: clone https://github.com/idealo/image-quality-assessment "
      "and convert with tf2onnx.", file=sys.stderr)
sys.exit(1)
