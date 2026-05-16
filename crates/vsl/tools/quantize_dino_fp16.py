#!/usr/bin/env python3
"""
Convert the DINOv3 ONNX to fp16 in place (next to the original).

Why: DINO is the dominant per-frame cost in the worker (~530 ms/frame
on CoreML at fp32). fp16 typically halves that on Apple GPU/ANE with
no measurable quality drop for our use case (cosine tracking + heads).
The original fp32 stays around — caller can flip back via env var.

Run once after `model.onnx` lands:
  cd packages/gamut/crates/vsl
  uv pip install --python .venv/bin/python onnxconverter_common
  .venv/bin/python tools/quantize_dino_fp16.py
"""

import pathlib
import sys

import onnx

SRC = pathlib.Path(__file__).resolve().parent.parent / "models" / "dinov3" / "model.onnx"
DST = SRC.with_name("model_fp16.onnx")

if not SRC.exists():
    print(f"source missing: {SRC}", file=sys.stderr)
    sys.exit(1)

if DST.exists():
    print(f"✓ {DST.name} already exists ({DST.stat().st_size/1e6:.1f} MB)")
    sys.exit(0)

try:
    from onnxconverter_common.float16 import convert_float_to_float16
except ImportError:
    print("install: uv pip install --python .venv/bin/python onnxconverter_common",
          file=sys.stderr)
    sys.exit(1)

print(f"loading {SRC} ({SRC.stat().st_size/1e6:.1f} MB) …")
m = onnx.load(str(SRC))

print("converting fp32 → fp16 …")
# keep_io_types=True keeps inputs/outputs as fp32 so the Rust side
# doesn't have to do any casting; only internal weights/activations
# become fp16. min_positive_val/max_finite_val avoid the rare
# overflow on attention softmax inputs that some ViTs hit.
m_fp16 = convert_float_to_float16(
    m,
    keep_io_types=True,
    disable_shape_infer=False,
    min_positive_val=1e-7,
    max_finite_val=1e4,
)

print(f"writing {DST} …")
onnx.save(m_fp16, str(DST))
print(f"✓ wrote {DST} ({DST.stat().st_size/1e6:.1f} MB)")
print(f"  source was {SRC.stat().st_size/1e6:.1f} MB → ~{DST.stat().st_size/SRC.stat().st_size:.0%} of original")
