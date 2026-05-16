#!/usr/bin/env python3
"""
SAM 3 wrapper for the worker's analysis pipeline.

facebook/sam3 is a 0.9B-param promptable segmenter that supports
text + visual prompts and works on both images and video. We use the
text-promptable image API to find instances of common video subjects
on sampled frames, and emit one JSON line per sample on stdout:

  {"frameIdx": 30, "timestampMs": 1000, "masks": [
      { "label": "person", "bbox": {"x":..,"y":..,"w":..,"h":..},
        "polygon": [x1,y1, x2,y2, …], "confidence": 0.93 }, ...
  ]}

Why a polygon instead of an RLE / pixel mask:
  • Convex stores arrays cheaply but not raw image bytes.
  • Editor-side hover-to-identify only needs the outline.
  • cv2.findContours converts the binary mask to a polygon in one call.

Usage:
  python tools/sam3.py <video_path> <sample_every_ms>

Prereqs (one-time):
  uv pip install transformers torch pillow opencv-python  # CUDA optional
  huggingface-cli login    # facebook/sam3 may be gated
"""

import json
import os
import sys

if len(sys.argv) != 3:
    print(json.dumps({"error": "usage: sam3.py <video> <every_ms>"}), file=sys.stderr)
    sys.exit(1)

video_path     = sys.argv[1]
sample_every_ms = int(sys.argv[2])
if not os.path.exists(video_path):
    print(json.dumps({"error": f"video not found: {video_path}"}), file=sys.stderr)
    sys.exit(1)

# Heavy imports.
try:
    import cv2
    import torch
    from PIL import Image
    from transformers import Sam3Model, Sam3Processor
except ImportError as e:
    print(json.dumps({"error":
        f"missing deps — `pip install transformers torch pillow opencv-python`: {e}"}),
        file=sys.stderr)
    sys.exit(1)

# Concept set the planner finds useful. Each text prompt is one forward
# pass through SAM 3, so this is the dominant cost. Keep small.
CONCEPTS = ["person", "face", "hand", "vehicle", "animal", "text"]

# Picking a device. CUDA when present, else MPS on Apple Silicon, else CPU.
device = (
    "cuda" if torch.cuda.is_available()
    else "mps" if getattr(torch.backends, "mps", None) and torch.backends.mps.is_available()
    else "cpu"
)
print(json.dumps({"meta": {"device": device, "concepts": CONCEPTS}}), file=sys.stderr)

try:
    model = Sam3Model.from_pretrained("facebook/sam3").to(device).eval()
    processor = Sam3Processor.from_pretrained("facebook/sam3")
except Exception as e:
    print(json.dumps({"error":
        f"sam3 load failed (model gated? token missing? hf-cli login): {e}"}),
        file=sys.stderr)
    sys.exit(1)


def mask_to_polygon(mask) -> list[float]:
    """Largest external contour of the mask, simplified, flattened."""
    arr = mask.cpu().numpy().astype("uint8") if hasattr(mask, "cpu") else mask.astype("uint8")
    contours, _ = cv2.findContours(arr, cv2.RETR_EXTERNAL, cv2.CHAIN_APPROX_TC89_KCOS)
    if not contours:
        return []
    largest = max(contours, key=cv2.contourArea)
    if cv2.contourArea(largest) < 12:    # noise floor
        return []
    return [float(v) for v in largest.flatten().tolist()]


def segment_frame(pil_img: Image.Image, w: int, h: int) -> list[dict]:
    """Run all concepts against one frame; return merged mask list."""
    masks = []
    for concept in CONCEPTS:
        try:
            inputs = processor(images=pil_img, text=concept, return_tensors="pt").to(device)
            with torch.no_grad():
                outputs = model(**inputs)
            results = processor.post_process_instance_segmentation(
                outputs,
                threshold=0.5,
                mask_threshold=0.5,
                target_sizes=[[h, w]],
            )[0]
        except Exception as e:
            print(json.dumps({"warn": f"sam3 inference failed for '{concept}': {e}"}),
                  file=sys.stderr)
            continue

        seg     = results.get("segmentation", [])
        bboxes  = results.get("boxes",        [])
        scores  = results.get("scores",       [])
        for mask, bbox, score in zip(seg, bboxes, scores):
            s = float(score)
            if s < 0.5:
                continue
            x0, y0, x1, y1 = (float(v) for v in bbox.tolist())
            polygon = mask_to_polygon(mask)
            if not polygon:
                continue
            masks.append({
                "label":      concept,
                "bbox":       { "x": x0, "y": y0, "w": x1 - x0, "h": y1 - y0 },
                "polygon":    polygon,
                "confidence": s,
            })
    return masks


# ---------------------------------------------------------------------------
# Sample the video at the configured cadence.
cap = cv2.VideoCapture(video_path)
if not cap.isOpened():
    print(json.dumps({"error": f"can't open video: {video_path}"}), file=sys.stderr)
    sys.exit(1)
src_fps = cap.get(cv2.CAP_PROP_FPS) or 30.0

next_sample_ms = 0.0
frame_idx = 0
while True:
    ret, img = cap.read()
    if not ret:
        break
    ts_ms = (frame_idx / src_fps) * 1000.0
    if ts_ms < next_sample_ms:
        frame_idx += 1
        continue

    h, w = img.shape[:2]
    pil = Image.fromarray(cv2.cvtColor(img, cv2.COLOR_BGR2RGB))
    masks = segment_frame(pil, w, h)

    print(json.dumps({
        "frameIdx":    frame_idx,
        "timestampMs": int(ts_ms),
        "masks":       masks,
    }))
    sys.stdout.flush()

    next_sample_ms = ts_ms + sample_every_ms
    frame_idx += 1

cap.release()
