#!/usr/bin/env python3
"""
Fetch CLIP ViT-B/32 ONNX into models/clip/.

Foundation for:
  - aesthetic scoring (LAION-Aesthetics linear head over image embeds)
  - auto-thumbnails (rank frames by aesthetic + saliency)
  - B-roll matcher (cosine similarity in CLIP space across clips)
  - zero-shot search (text encoder, fetched separately when needed)

Output:
  models/clip/clip_vision.onnx   (image encoder, ~150 MB)
  models/clip/clip_preprocessor.json
"""

import json
import os
import pathlib
import sys
import urllib.request

OUT = pathlib.Path(__file__).resolve().parent.parent / "models" / "clip"
OUT.mkdir(parents=True, exist_ok=True)
DST_VISION = OUT / "clip_vision.onnx"
DST_TEXT   = OUT / "clip_text.onnx"
DST_PREP   = OUT / "clip_preprocessor.json"
DST_TOK    = OUT / "tokenizer.json"

if DST_VISION.exists() and DST_TEXT.exists() and DST_PREP.exists() and DST_TOK.exists():
    print(f"✓ already have CLIP vision + text ({DST_VISION.stat().st_size/1e6:.1f} + "
          f"{DST_TEXT.stat().st_size/1e6:.1f} MB)")
    sys.exit(0)

# Vision encoder mirrors. Vit-B/32 is the standard base model.
VISION_SOURCES = [
    "https://huggingface.co/Xenova/clip-vit-base-patch32/resolve/main/onnx/vision_model.onnx",
    "https://huggingface.co/onnx-community/clip-vit-base-patch32/resolve/main/onnx/vision_model.onnx",
]
PREP_SOURCES = [
    "https://huggingface.co/Xenova/clip-vit-base-patch32/resolve/main/preprocessor_config.json",
    "https://huggingface.co/openai/clip-vit-base-patch32/resolve/main/preprocessor_config.json",
]
TEXT_SOURCES = [
    "https://huggingface.co/Xenova/clip-vit-base-patch32/resolve/main/onnx/text_model.onnx",
    "https://huggingface.co/onnx-community/clip-vit-base-patch32/resolve/main/onnx/text_model.onnx",
]
TOK_SOURCES = [
    "https://huggingface.co/Xenova/clip-vit-base-patch32/resolve/main/tokenizer.json",
    "https://huggingface.co/openai/clip-vit-base-patch32/resolve/main/tokenizer.json",
]

token = os.environ.get("HF_TOKEN")
def _fetch(url, dst):
    req = urllib.request.Request(url)
    if token: req.add_header("Authorization", f"Bearer {token}")
    with urllib.request.urlopen(req) as r, open(dst, "wb") as f:
        while True:
            chunk = r.read(1 << 20)
            if not chunk: break
            f.write(chunk)

def _try(urls, dst, min_size):
    last = None
    for url in urls:
        try:
            print(f"trying {url} …")
            _fetch(url, dst)
            if dst.stat().st_size > min_size:
                print(f"  ✓ {dst.name} ({dst.stat().st_size/1e6:.2f} MB)")
                return True
            dst.unlink(missing_ok=True)
        except Exception as e:
            last = e
            print(f"  failed: {e}")
            dst.unlink(missing_ok=True)
    print(f"  all sources failed, last: {last}", file=sys.stderr)
    return False

if not DST_VISION.exists():
    if not _try(VISION_SOURCES, DST_VISION, 50_000_000): sys.exit(1)
if not DST_TEXT.exists():
    if not _try(TEXT_SOURCES, DST_TEXT, 30_000_000): sys.exit(1)
if not DST_PREP.exists():
    if not _try(PREP_SOURCES, DST_PREP, 200): sys.exit(1)
if not DST_TOK.exists():
    if not _try(TOK_SOURCES, DST_TOK, 1_000): sys.exit(1)

# Sanity-check the preprocessor we landed.
prep = json.loads(DST_PREP.read_text())
print(f"\npreprocessor: image_size={prep.get('size') or prep.get('crop_size')}, "
      f"mean={prep.get('image_mean')}, std={prep.get('image_std')}")
print(f"\n✓ CLIP ready at {OUT}")
