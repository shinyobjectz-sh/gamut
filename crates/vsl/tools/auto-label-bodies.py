#!/usr/bin/env python3
"""
Auto-label persons in scraped Unsplash photos using OpenCV's HOG person
detector as a teacher. Same pattern as auto-label-faces.py but for full
bodies. The trained DINO head learns "where's a person" — useful for
non-portrait clips where face head misses.

Output: cache/training/body-labels.jsonl
        Each line: {"path": "unsplash/<id>.jpg", "boxes": [[x,y,w,h], ...]}
"""

import json
import pathlib
import sys

import cv2

ROOT     = pathlib.Path(__file__).resolve().parent.parent
SRC_DIR  = ROOT / "cache" / "training" / "unsplash"
OUT_PATH = ROOT / "cache" / "training" / "body-labels.jsonl"

hog = cv2.HOGDescriptor()
hog.setSVMDetector(cv2.HOGDescriptor_getDefaultPeopleDetector())

def detect_bodies(path: pathlib.Path) -> list[list[float]]:
    img = cv2.imread(str(path))
    if img is None:
        return []
    # Resize down for speed — HOG is slow on large images.
    h, w = img.shape[:2]
    scale = min(1.0, 800.0 / max(h, w))
    if scale < 1.0:
        img = cv2.resize(img, (int(w * scale), int(h * scale)))
    rects, weights = hog.detectMultiScale(
        img,
        winStride = (8, 8),
        padding   = (8, 8),
        scale     = 1.05,
    )
    boxes: list[list[float]] = []
    for (x, y, ww, hh), conf in zip(rects, weights):
        if conf < 0.4:
            continue
        # Scale back to original coords.
        boxes.append([x / scale, y / scale, ww / scale, hh / scale])
    return boxes

def main() -> int:
    if not SRC_DIR.exists():
        print(f"no scraped images at {SRC_DIR}", file=sys.stderr)
        return 1

    OUT_PATH.parent.mkdir(parents=True, exist_ok=True)
    n_total = n_with = n_boxes = 0
    with OUT_PATH.open("w") as f:
        for path in sorted(SRC_DIR.glob("*.jpg")):
            boxes = detect_bodies(path)
            n_total += 1
            if boxes:
                n_with += 1
                n_boxes += len(boxes)
            f.write(json.dumps({
                "path": f"unsplash/{path.name}",
                "boxes": [[float(x) for x in b] for b in boxes],
            }) + "\n")
            if n_total % 50 == 0:
                print(f"  {n_total} images, {n_with} w/bodies, {n_boxes} boxes")

    print(f"\ndone — {n_total} images, {n_with} with bodies, {n_boxes} boxes")
    print(f"wrote {OUT_PATH}")
    return 0

if __name__ == "__main__":
    sys.exit(main())
