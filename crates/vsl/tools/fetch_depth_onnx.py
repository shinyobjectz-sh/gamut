#!/usr/bin/env python3
"""
Fetch DepthAnythingV2-small ONNX into models/depth/.

Depth-Anything-V2 (TikTok / HKU, 2024) — current SOTA monocular relative-depth
estimator. The "small" variant is ~50 MB and runs in ~80 ms/frame on CoreML at
518×518. Output is a single-channel relative-depth map (higher = closer).

We try huggingface mirrors first; fall back to converting the PyTorch model
via transformers if needed.

Output: models/depth/depth_anything_v2_small.onnx
"""

import os
import pathlib
import sys
import urllib.request

OUT_DIR = pathlib.Path(__file__).resolve().parent.parent / "models" / "depth"
OUT_DIR.mkdir(parents=True, exist_ok=True)
DST = OUT_DIR / "depth_anything_v2_small.onnx"

if DST.exists():
    print(f"✓ already have {DST.name} ({DST.stat().st_size/1e6:.1f} MB)")
    sys.exit(0)

# Hosted mirrors. Many copies exist; try a few.
SOURCES = [
    "https://huggingface.co/onnx-community/depth-anything-v2-small/resolve/main/onnx/model.onnx",
    "https://huggingface.co/Xenova/depth-anything-v2-small/resolve/main/onnx/model.onnx",
    "https://huggingface.co/depth-anything/Depth-Anything-V2-Small/resolve/main/depth_anything_v2_vits.onnx",
]

token = os.environ.get("HF_TOKEN")
def _fetch(url: str, dst: pathlib.Path):
    req = urllib.request.Request(url)
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    with urllib.request.urlopen(req) as r, open(dst, "wb") as f:
        while True:
            chunk = r.read(1 << 20)
            if not chunk: break
            f.write(chunk)

last_err = None
for url in SOURCES:
    try:
        print(f"trying {url} …")
        _fetch(url, DST)
        if DST.stat().st_size > 5_000_000:        # > 5 MB sanity check
            print(f"✓ wrote {DST} ({DST.stat().st_size/1e6:.1f} MB)")
            sys.exit(0)
        DST.unlink(missing_ok=True)
    except Exception as e:
        last_err = e
        print(f"  failed: {e}")
        DST.unlink(missing_ok=True)

# Last-resort: export from transformers.
print("\ndownloads failed, trying transformers export …")
try:
    import torch
    from transformers import AutoImageProcessor, AutoModelForDepthEstimation
except ImportError:
    print(f"all sources failed and transformers unavailable. last error: {last_err}",
          file=sys.stderr)
    sys.exit(1)

model_id = "depth-anything/Depth-Anything-V2-Small-hf"
print(f"loading {model_id} …")
proc = AutoImageProcessor.from_pretrained(model_id)
model = AutoModelForDepthEstimation.from_pretrained(model_id).eval()

import numpy as np
dummy = np.zeros((518, 518, 3), dtype=np.uint8)
inputs = proc(images=[dummy], return_tensors="pt")

class Wrap(torch.nn.Module):
    def __init__(self, m): super().__init__(); self.m = m
    def forward(self, pixel_values):
        return self.m(pixel_values=pixel_values).predicted_depth

print(f"exporting to ONNX → {DST} …")
torch.onnx.export(
    Wrap(model).eval(),
    (inputs["pixel_values"],),
    str(DST),
    input_names=["pixel_values"],
    output_names=["depth"],
    dynamic_axes={"pixel_values": {0: "B"}, "depth": {0: "B"}},
    opset_version=17,
    do_constant_folding=True,
)
print(f"✓ wrote {DST} ({DST.stat().st_size/1e6:.1f} MB)")
