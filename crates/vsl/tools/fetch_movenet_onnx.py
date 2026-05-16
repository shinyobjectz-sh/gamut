#!/usr/bin/env python3
"""
Fetch a 17-COCO-keypoint pose ONNX into models/pose/.

We picked YOLOv8n-pose over MoveNet because Ultralytics ships ONNX
directly without auth gating. Output topology is identical: the same
17 COCO keypoints (nose, eyes, ears, shoulders, elbows, wrists, hips,
knees, ankles) with confidence per keypoint.

If you'd rather use MoveNet, swap `MODEL_NAME` to "movenet_thunder"
and supply the ONNX manually — both runtimes share the post-processing.

Output: models/pose/yolov8n-pose.onnx (~6.5 MB)
"""

import pathlib
import sys
import urllib.request

OUT_DIR = pathlib.Path(__file__).resolve().parent.parent / "models" / "pose"
OUT_DIR.mkdir(parents=True, exist_ok=True)
DST = OUT_DIR / "yolov8n-pose.onnx"

if DST.exists():
    print(f"✓ already have {DST.name} ({DST.stat().st_size/1e6:.1f} MB)")
    sys.exit(0)

# Step 1: get the .pt weights from Ultralytics' GitHub release (no auth).
PT_URL = "https://github.com/ultralytics/assets/releases/download/v8.3.0/yolov8n-pose.pt"
pt_path = OUT_DIR / "yolov8n-pose.pt"

if not pt_path.exists():
    print(f"downloading {PT_URL} …")
    urllib.request.urlretrieve(PT_URL, pt_path)
    print(f"  → {pt_path} ({pt_path.stat().st_size/1e6:.1f} MB)")

# Step 2: export to ONNX via the ultralytics package. Uses opset 17,
# fixed input size 640×640, dynamic batch off (we always run B=1).
try:
    from ultralytics import YOLO
except ImportError:
    print("install ultralytics: uv pip install --python .venv/bin/python ultralytics",
          file=sys.stderr)
    sys.exit(1)

print("exporting to ONNX (one-time, ~30s) …")
model = YOLO(str(pt_path))
exported = model.export(format="onnx", imgsz=640, opset=17, simplify=True, dynamic=False)
exported_path = pathlib.Path(exported)

if exported_path.resolve() != DST.resolve():
    exported_path.replace(DST)

print(f"\n✓ wrote {DST} ({DST.stat().st_size/1e6:.1f} MB)")
print("\nWorker will load this on next start.")
