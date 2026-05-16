#!/usr/bin/env python3
"""
PaddleOCR wrapper for the worker's analysis pipeline.

Reads a video file, samples it at the same cadence the Rust worker uses
(default 250ms / 4 Hz), and emits one JSON line per sampled frame on
stdout:

  {"frameIdx": 0, "timestampMs": 0, "regions": [
      { "text": "Hello", "bbox": {"x":..,"y":..,"w":..,"h":..},
        "confidence": 0.97, "isOverlay": true }, ...
  ]}

Overlay-vs-context classification (heuristic for v0):
  • A region's *position-bucket* is its (clamped) bbox center quantized
    to a coarse grid. We compute it post-hoc across the whole clip.
  • If the same text + similar position appears in ≥3 sampled frames,
    it's flagged isOverlay = true. Otherwise isOverlay = false.
  • Top 15% / bottom 35% of frame → also bumped toward overlay.

Usage:
  python tools/ocr.py <video_path> <sample_every_ms>

Prereqs (one-time):
  uv pip install paddleocr  paddlepaddle  opencv-python
"""

import json
import math
import os
import sys
from collections import Counter

# ---------------------------------------------------------------------------
# Argument parsing — keep the Python startup path lean so a missing arg
# error doesn't pay for the heavy ML imports.
if len(sys.argv) != 3:
    print(json.dumps({"error": "usage: ocr.py <video> <every_ms>"}), file=sys.stderr)
    sys.exit(1)

video_path     = sys.argv[1]
sample_every_ms = int(sys.argv[2])
if not os.path.exists(video_path):
    print(json.dumps({"error": f"video not found: {video_path}"}), file=sys.stderr)
    sys.exit(1)

# Heavy imports now.
try:
    import cv2
    from paddleocr import PaddleOCR
except ImportError as e:
    print(json.dumps({"error": f"missing deps — `pip install paddleocr paddlepaddle opencv-python`: {e}"}),
          file=sys.stderr)
    sys.exit(1)

# PaddleOCR language pack. PaddleOCR's older "multi" / "ml" alias has
# been replaced with per-script models; default to English here and let
# the user override via REFRAME_OCR_LANG (e.g. "korean", "japan", "ch",
# "fr"). show_log silenced so stdout stays clean for our JSONL contract.
lang = os.environ.get("REFRAME_OCR_LANG", "en")
try:
    # PaddleOCR 5.x deprecated `use_angle_cls` and `show_log`; the
    # text-line orientation classifier is on by default.
    ocr = PaddleOCR(lang=lang)
except Exception as e:
    print(json.dumps({"error": f"PaddleOCR init failed for lang={lang!r}: {e}"}),
          file=sys.stderr)
    sys.exit(1)

# ---------------------------------------------------------------------------
# Pass 1 — collect raw detections per sampled frame.
cap = cv2.VideoCapture(video_path)
if not cap.isOpened():
    print(json.dumps({"error": f"can't open video: {video_path}"}), file=sys.stderr)
    sys.exit(1)
src_fps = cap.get(cv2.CAP_PROP_FPS) or 30.0

class FrameOut:
    __slots__ = ("frame_idx", "timestamp_ms", "img_w", "img_h", "regions")
    def __init__(self, fi, ts, w, h):
        self.frame_idx, self.timestamp_ms = fi, ts
        self.img_w, self.img_h = w, h
        self.regions = []

frames: list[FrameOut] = []
next_sample_ms = 0
frame_idx = 0
while True:
    ret, img = cap.read()
    if not ret:
        break
    ts = (frame_idx / src_fps) * 1000.0
    if ts < next_sample_ms:
        frame_idx += 1
        continue

    h, w = img.shape[:2]
    out = FrameOut(frame_idx, int(ts), w, h)

    # PaddleOCR 5.x: `predict()` returns a list of result dicts with
    # parallel `dt_polys` / `rec_texts` / `rec_scores` arrays. We only
    # ever pass one image at a time so we read result[0].
    try:
        results = ocr.predict(img)
    except Exception as e:
        print(json.dumps({"warn": f"frame {frame_idx} predict failed: {e}"}), file=sys.stderr)
        results = None

    if results:
        for r in results:
            polys  = r.get("dt_polys")  or []
            texts  = r.get("rec_texts") or []
            scores = r.get("rec_scores") or []
            for poly, text, conf in zip(polys, texts, scores):
                # poly is a 4×2 array of corner points in image coords.
                xs = [float(p[0]) for p in poly]
                ys = [float(p[1]) for p in poly]
                x0, x1 = min(xs), max(xs)
                y0, y1 = min(ys), max(ys)
                out.regions.append({
                    "text":       str(text),
                    "bbox":       { "x": x0, "y": y0, "w": x1 - x0, "h": y1 - y0 },
                    "confidence": float(conf),
                })

    frames.append(out)
    next_sample_ms = ts + sample_every_ms
    frame_idx += 1
cap.release()

# ---------------------------------------------------------------------------
# Pass 2 — overlay-vs-context classification.
#
# Two cheap signals:
#   • Frequency: same text + similar position across ≥3 frames → overlay.
#   • Vertical position: top 15% (chyron) or bottom 35% (lower-third)
#     → bumped toward overlay even if it appeared only once.

def position_key(text: str, bbox: dict, img_w: int, img_h: int) -> tuple:
    cx = (bbox["x"] + bbox["w"] / 2) / img_w
    cy = (bbox["y"] + bbox["h"] / 2) / img_h
    # Quantize position into 8x8 buckets so small jitters group together.
    return (text.strip().lower(), int(cx * 8), int(cy * 8))

freq: Counter = Counter()
for f in frames:
    for r in f.regions:
        freq[position_key(r["text"], r["bbox"], f.img_w, f.img_h)] += 1

for f in frames:
    for r in f.regions:
        cy_norm = (r["bbox"]["y"] + r["bbox"]["h"] / 2) / f.img_h
        in_chyron      = cy_norm < 0.15
        in_lowerthird  = cy_norm > 0.65
        recurring      = freq[position_key(r["text"], r["bbox"], f.img_w, f.img_h)] >= 3
        r["isOverlay"] = bool(recurring or in_chyron or in_lowerthird)

# ---------------------------------------------------------------------------
# Emit JSONL. One line per sampled frame.
for f in frames:
    print(json.dumps({
        "frameIdx":    f.frame_idx,
        "timestampMs": f.timestamp_ms,
        "regions":     f.regions,
    }))
