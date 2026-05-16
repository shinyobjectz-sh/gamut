#!/usr/bin/env python3
"""
Auto-label faces in scraped Unsplash photos using OpenCV's bundled Haar
cascade as a teacher. Output is a JSONL file the head trainer reads.

Why OpenCV Haar instead of MediaPipe / RetinaFace:
  - zero extra downloads (the cascade ships in opencv-python)
  - mediapipe 0.10+ removed the `solutions` API; the new `tasks` API
    needs separate .tflite model files
  - good-enough teacher labels on Unsplash-quality stills
  - the trained DINO head inherits robustness from foundation features,
    so it degrades gracefully on cases that trip Haar

Input:  cache/training/unsplash/*.jpg  (from scrape-unsplash.ts)
Output: cache/training/face-labels.jsonl
        Each line: {"path": "unsplash/<id>.jpg", "boxes": [[x,y,w,h], ...]}
"""

import json
import pathlib
import sys

import cv2

ROOT      = pathlib.Path(__file__).resolve().parent.parent
SRC_DIR   = ROOT / "cache" / "training" / "unsplash"
OUT_PATH  = ROOT / "cache" / "training" / "face-labels.jsonl"

CASCADE_PATH = pathlib.Path(cv2.data.haarcascades) / "haarcascade_frontalface_default.xml"
detector     = cv2.CascadeClassifier(str(CASCADE_PATH))

def detect_faces(path: pathlib.Path) -> list[list[float]]:
    img = cv2.imread(str(path))
    if img is None:
        return []
    gray = cv2.cvtColor(img, cv2.COLOR_BGR2GRAY)
    # Tuned for medium-recall: the head trainer needs *some* positives
    # in most labeled images; missing a few faces is OK because DINO
    # features will fill the gap during inference.
    rects = detector.detectMultiScale(
        gray,
        scaleFactor   = 1.1,
        minNeighbors  = 4,
        minSize       = (40, 40),
    )
    return [[float(x), float(y), float(w), float(h)] for (x, y, w, h) in rects]

def main() -> int:
    if not SRC_DIR.exists():
        print(f"no scraped images at {SRC_DIR} — run `bun run scrape:unsplash` first",
              file=sys.stderr)
        return 1

    OUT_PATH.parent.mkdir(parents=True, exist_ok=True)
    n_total = n_with_faces = n_boxes = 0
    with OUT_PATH.open("w") as f:
        for path in sorted(SRC_DIR.glob("*.jpg")):
            boxes = detect_faces(path)
            n_total += 1
            if boxes:
                n_with_faces += 1
                n_boxes += len(boxes)
            rec = {"path": f"unsplash/{path.name}", "boxes": boxes}
            f.write(json.dumps(rec) + "\n")
            if n_total % 50 == 0:
                print(f"  {n_total} images, {n_with_faces} w/faces, {n_boxes} boxes")

    print(f"\ndone — {n_total} images, {n_with_faces} with faces, {n_boxes} boxes total")
    print(f"wrote {OUT_PATH}")
    return 0

if __name__ == "__main__":
    sys.exit(main())
