#!/usr/bin/env python3
"""
Convert the DepthAnythingV2-Small ONNX to fp16 in place (next to the
original). Same approach as tools/quantize_dino_fp16.py — keep IO
in fp32 so the Rust caller doesn't have to cast, internal weights
+ activations become fp16 for ~2× speedup on Apple GPU/ANE.

Run once after `model.onnx` lands:
  cd packages/gamut/crates/vsl
  uv pip install --python .venv/bin/python onnxconverter_common
  .venv/bin/python tools/quantize_depth_fp16.py
"""

import pathlib
import sys

import onnx

SRC = pathlib.Path(__file__).resolve().parent.parent / "models" / "depth" / "depth_anything_v2_small.onnx"
DST = SRC.with_name("depth_anything_v2_small_fp16.onnx")

if not SRC.exists():
    print(f"source missing: {SRC}", file=sys.stderr)
    sys.exit(1)

if DST.exists():
    print(f"✓ {DST.name} exists ({DST.stat().st_size/1e6:.1f} MB)")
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
print(f"  source was {SRC.stat().st_size/1e6:.1f} MB → "
      f"~{DST.stat().st_size/SRC.stat().st_size:.0%} of original")
