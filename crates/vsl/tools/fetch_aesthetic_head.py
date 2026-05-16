#!/usr/bin/env python3
"""
Fetch the LAION-Aesthetics linear head and convert to ONNX.

LAION-Aesthetics (christophschuhmann/improved-aesthetic-predictor) —
a tiny MLP trained on top of CLIP-ViT-L/14 image embeddings to
predict aesthetic score (1..10) over the LAION-5B aesthetic subset.

We use CLIP-ViT-B/32 in our pipeline (smaller, well-supported ONNX)
not L/14, so the original head doesn't drop in directly. There are
two paths:

  (a) ship the L/14 head + a separate L/14 vision encoder (~600 MB)
  (b) re-train a small MLP on CLIP-B/32 embeddings using the AVA
      labels — half a day, but bounded.

For first ship we go with (a) — the head + a separate L/14 encoder
just for aesthetic scoring. Auto-thumbnails, search, B-roll matching
all use B/32 embeds (cheaper); aesthetic uses L/14. Best of both.

Output:
  models/aesthetic/clip_l14_vision.onnx     (CLIP-ViT-L/14 vision encoder, ~890 MB)
  models/aesthetic/laion_aesthetic.onnx     (linear MLP head)
"""

import os
import pathlib
import sys
import urllib.request

OUT = pathlib.Path(__file__).resolve().parent.parent / "models" / "aesthetic"
OUT.mkdir(parents=True, exist_ok=True)

VISION_DST = OUT / "clip_l14_vision.onnx"
HEAD_DST   = OUT / "laion_aesthetic.onnx"
HEAD_PT    = OUT / "sac+logos+ava1-l14-linearMSE.pth"

# Step 1 — CLIP-ViT-L/14 vision encoder for the head's input space.
CLIP_L14_SOURCES = [
    "https://huggingface.co/Xenova/clip-vit-large-patch14/resolve/main/onnx/vision_model.onnx",
    "https://huggingface.co/onnx-community/clip-vit-large-patch14/resolve/main/onnx/vision_model.onnx",
]

# Step 2 — the linear MLP head weights from the original repo's release.
HEAD_SOURCES = [
    "https://github.com/christophschuhmann/improved-aesthetic-predictor/raw/main/sac%2Blogos%2Bava1-l14-linearMSE.pth",
    "https://huggingface.co/camenduru/improved-aesthetic-predictor/resolve/main/sac%2Blogos%2Bava1-l14-linearMSE.pth",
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
                print(f"  ✓ {dst.name} ({dst.stat().st_size/1e6:.1f} MB)")
                return True
            dst.unlink(missing_ok=True)
        except Exception as e:
            last = e
            print(f"  failed: {e}")
            dst.unlink(missing_ok=True)
    print(f"  all failed, last: {last}", file=sys.stderr)
    return False

# Vision encoder — try mirrors.
if not VISION_DST.exists():
    if not _try(CLIP_L14_SOURCES, VISION_DST, 100_000_000):
        print("  CLIP-L/14 ONNX unavailable — falling back to plan B "
              "(re-train MLP on CLIP-B/32 embeddings, see script header)",
              file=sys.stderr)
        sys.exit(2)

# Head weights .pth.
if not HEAD_PT.exists():
    if not _try(HEAD_SOURCES, HEAD_PT, 1_000):
        sys.exit(1)

# Convert .pth → .onnx. The head is a tiny MLP:
#   Linear(768, 1024) → Dropout → Linear(1024, 128) → Dropout
#   → Linear(128, 64) → Dropout → Linear(64, 16) → Linear(16, 1)
# Wait — for L/14 the embedding dim is 768. Let's verify on load.
if not HEAD_DST.exists():
    print(f"\nconverting head .pth → onnx …")
    try:
        import torch, torch.nn as nn
    except ImportError:
        print("uv pip install --python .venv/bin/python torch", file=sys.stderr)
        sys.exit(1)

    state = torch.load(str(HEAD_PT), map_location="cpu", weights_only=False)
    # The original MLP architecture from the repo:
    class MLP(nn.Module):
        def __init__(self, input_size: int):
            super().__init__()
            self.layers = nn.Sequential(
                nn.Linear(input_size, 1024), nn.Dropout(0.2),
                nn.Linear(1024, 128),       nn.Dropout(0.2),
                nn.Linear(128, 64),         nn.Dropout(0.1),
                nn.Linear(64, 16),
                nn.Linear(16, 1),
            )
        def forward(self, x): return self.layers(x)

    # CLIP-L/14 image embedding is 768-d.
    head = MLP(768)
    head.load_state_dict(state)
    head.eval()

    dummy = torch.zeros(1, 768)
    torch.onnx.export(
        head, dummy, str(HEAD_DST),
        input_names=["embedding"],
        output_names=["aesthetic_score"],
        dynamic_axes={"embedding": {0: "B"}, "aesthetic_score": {0: "B"}},
        opset_version=17, do_constant_folding=True,
    )
    print(f"✓ wrote {HEAD_DST} ({HEAD_DST.stat().st_size/1e6:.2f} MB)")

print(f"\n✓ aesthetic chain ready: {VISION_DST.name} → {HEAD_DST.name}")
