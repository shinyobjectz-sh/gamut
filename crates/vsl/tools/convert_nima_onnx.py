#!/usr/bin/env python3
"""
Build NIMA from the original Keras checkpoint and export to ONNX.

Source: idealo/image-quality-assessment publishes pretrained weights
on GitHub releases as `weights_mobilenet_aesthetic_0.07.hdf5`. The
graph is MobileNetV2 backbone + 10-way softmax head; the score is
the expected value of the 1..10 distribution.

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

# Step 1: pull the .hdf5 weights from the idealo GitHub release.
WEIGHTS_URL = (
    "https://github.com/idealo/image-quality-assessment/releases/download/"
    "v1.0/MobileNet_aesthetic_0.07.hdf5"
)
weights_path = OUT_DIR / "weights_mobilenet_aesthetic.hdf5"
if not weights_path.exists():
    print(f"downloading {WEIGHTS_URL} …")
    try:
        urllib.request.urlretrieve(WEIGHTS_URL, weights_path)
        print(f"  → {weights_path} ({weights_path.stat().st_size/1e6:.1f} MB)")
    except Exception as e:
        print(f"  failed: {e}", file=sys.stderr)
        # Fall through and try alternative URLs
        for alt in [
            "https://github.com/idealo/image-quality-assessment/releases/download/"
            "1.0.0/MobileNet_aesthetic_0.07.hdf5",
        ]:
            try:
                print(f"  trying {alt} …")
                urllib.request.urlretrieve(alt, weights_path)
                print(f"  → ok"); break
            except Exception as e2:
                print(f"  failed: {e2}", file=sys.stderr)

if not weights_path.exists():
    print(f"\nweights download failed. NIMA original release may be gone.",
          file=sys.stderr)
    print("The original repo at https://github.com/idealo/image-quality-assessment "
          "has gone unmaintained. Fall back to deriving an aesthetic proxy from "
          "existing focus_map + saliency in the planner.", file=sys.stderr)
    sys.exit(1)

# Step 2: build the keras graph + load weights + export to ONNX.
try:
    import tensorflow as tf
    import tf2onnx
    from tensorflow.keras.applications import MobileNet
    from tensorflow.keras.layers import Dense, Dropout
    from tensorflow.keras.models import Model
except ImportError as e:
    print(f"install deps: uv pip install --python .venv/bin/python "
          f"tensorflow tf2onnx  ({e})", file=sys.stderr)
    sys.exit(1)

print("building MobileNet + 10-way softmax head …")
base = MobileNet(input_shape=(224, 224, 3), include_top=False, pooling="avg",
                 weights=None)
x = Dropout(0.75)(base.output)
x = Dense(10, activation="softmax")(x)
model = Model(inputs=base.input, outputs=x)
model.load_weights(str(weights_path))

print(f"exporting to ONNX → {DST} …")
spec = (tf.TensorSpec((None, 224, 224, 3), tf.float32, name="input"),)
model_proto, _ = tf2onnx.convert.from_keras(model, input_signature=spec, opset=17)
DST.write_bytes(model_proto.SerializeToString())
print(f"✓ wrote {DST} ({DST.stat().st_size/1e6:.1f} MB)")
