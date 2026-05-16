#!/usr/bin/env python3
"""
Fetch ArcFace `buffalo_s` ONNX into models/face_rec/.

`buffalo_s` is the small InsightFace recognition pack (~17 MB). The
package contains a face detector + landmark + recognition bundle; we
only want the recognition model — `w600k_mbf.onnx` (MobileFaceNet
trained with ArcFace loss, 512-d output).

We use the official `insightface` package because it's the canonical
distribution channel and doesn't require auth. The package downloads
to `~/.insightface/models/buffalo_s/` on first run; we then copy just
the recognition .onnx into our worker's models dir.

Run once:
  cd packages/gamut/crates/vsl
  uv pip install --python .venv/bin/python insightface onnxruntime numpy
  .venv/bin/python tools/fetch_arcface_onnx.py
"""

import pathlib
import shutil
import sys

OUT_DIR = pathlib.Path(__file__).resolve().parent.parent / "models" / "face_rec"
OUT_DIR.mkdir(parents=True, exist_ok=True)
DST = OUT_DIR / "arcface_buffalo_s.onnx"

if DST.exists():
    print(f"✓ already have {DST.name} ({DST.stat().st_size/1e6:.1f} MB)")
    sys.exit(0)

cache_dir = pathlib.Path.home() / ".insightface" / "models" / "buffalo_s"
recog = cache_dir / "w600k_mbf.onnx"

if not recog.exists():
    # Trigger download by instantiating FaceAnalysis. It asserts on a
    # missing detection model when filtered, but the side effect of
    # populating the cache is what we want.
    try:
        from insightface.app import FaceAnalysis
    except ImportError:
        print("install insightface: uv pip install --python .venv/bin/python insightface",
              file=sys.stderr)
        sys.exit(1)
    print("populating ~/.insightface cache (one-time, ~50 MB) …")
    try:
        FaceAnalysis(name="buffalo_s")
    except Exception:
        pass    # we only need the side effect

if not recog.exists():
    print(f"recognition model still missing at {recog} — check insightface logs",
          file=sys.stderr)
    sys.exit(1)

shutil.copy(recog, DST)
print(f"\n✓ wrote {DST} ({DST.stat().st_size/1e6:.1f} MB)")
print(f"  source: {recog}")
print("\nWorker will load this on next start.")
