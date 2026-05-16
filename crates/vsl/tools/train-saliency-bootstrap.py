#!/usr/bin/env python3
"""
Bootstrap the saliency head from existing face labels.

Why this exists: train-saliency-head.py reads click data from the
labeling studio (`reframeLabels` rows). On day-zero you have zero clicks
and a useless saliency head. This script generates synthetic clicks by
treating each face's center as a "subject pick" on its Unsplash photo,
trains the same saliency-head architecture, and exports models/heads/
saliency.onnx.

Once real user clicks accumulate, run train-saliency-head.py instead —
it'll overwrite this with the user-supervised version. Until then, the
bootstrap head gives the BT a meaningful saliency_peak to fall back on.

Prereqs:
  - cache/training/face-labels.jsonl  (from auto-label-faces.py)
  - cache/training/unsplash/*.jpg     (from scrape-unsplash.ts)
  - DINO + ONNX deps (same as train-face-head.py)
"""

import json
import math
import pathlib
import sys

import torch
import torch.nn as nn
from torch.utils.data import DataLoader, Dataset
from transformers import AutoModel, AutoImageProcessor
from PIL import Image
from tqdm import tqdm

ROOT          = pathlib.Path(__file__).resolve().parent.parent
LABELS_PATH   = ROOT / "cache" / "training" / "face-labels.jsonl"
IMG_ROOT      = ROOT / "cache" / "training"
FEATURE_CACHE = ROOT / "cache" / "training" / "saliency-bootstrap-features"
OUTPUT_HEAD   = ROOT / "models" / "heads" / "saliency.onnx"

BACKBONE_ID = "facebook/dinov3-vits16-pretrain-lvd1689m"
INPUT_SIZE  = 512
PATCH_SIZE  = 16
N_SIDE      = INPUT_SIZE // PATCH_SIZE
N_PATCHES   = N_SIDE * N_SIDE
EMBED_DIM   = 384

EPOCHS    = 12
BATCH     = 32
LR        = 3e-4
HIDDEN    = 96
GAUSS_SIGMA_PATCHES = 1.5


def _gaussian_target(cx_px: float, cy_px: float, w: int, h: int) -> torch.Tensor:
    cell_w = w / N_SIDE
    cell_h = h / N_SIDE
    cx_p   = cx_px / cell_w
    cy_p   = cy_px / cell_h
    ys, xs = torch.meshgrid(
        torch.arange(N_SIDE, dtype=torch.float32),
        torch.arange(N_SIDE, dtype=torch.float32),
        indexing="ij",
    )
    g = torch.exp(-((xs - cx_p) ** 2 + (ys - cy_p) ** 2) / (2 * GAUSS_SIGMA_PATCHES ** 2))
    g /= g.max().clamp_min(1e-6)
    return g.flatten()


def cache_features(device: torch.device) -> list[pathlib.Path]:
    FEATURE_CACHE.mkdir(parents=True, exist_ok=True)
    print(f"loading backbone {BACKBONE_ID} …")
    processor = AutoImageProcessor.from_pretrained(BACKBONE_ID)
    backbone  = AutoModel.from_pretrained(BACKBONE_ID).to(device).eval()
    for p in backbone.parameters():
        p.requires_grad_(False)

    samples = []
    with LABELS_PATH.open() as f:
        records = [json.loads(line) for line in f if line.strip()]

    # Skip records with no faces — there's no synthetic click to make.
    records = [r for r in records if r.get("boxes")]

    for rec in tqdm(records, desc="caching"):
        img_path = IMG_ROOT / rec["path"]
        cache_path = FEATURE_CACHE / (img_path.stem + ".pt")
        if cache_path.exists():
            samples.append(cache_path); continue
        try:
            img = Image.open(img_path).convert("RGB")
        except Exception as e:
            tqdm.write(f"skip {img_path}: {e}")
            continue
        w, h = img.size

        # Take the largest face's center as the synthetic click — that's
        # where a human "where's the subject" pick would land for a
        # portrait. Smaller faces get ignored.
        boxes  = rec["boxes"]
        biggest = max(boxes, key=lambda b: b[2] * b[3])
        bx, by, bw, bh = biggest
        cx, cy = bx + bw / 2, by + bh / 2

        inputs = processor(images=img, size={"height": INPUT_SIZE, "width": INPUT_SIZE},
                           return_tensors="pt").to(device)
        with torch.no_grad():
            out = backbone(pixel_values=inputs["pixel_values"])
            seq = out.last_hidden_state[:, -N_PATCHES:, :]
            patches = seq.squeeze(0).cpu()

        target = _gaussian_target(cx, cy, w, h)
        torch.save({"patches": patches, "target": target}, cache_path)
        samples.append(cache_path)

    print(f"cached {len(samples)} samples → {FEATURE_CACHE}")
    return samples


class CachedSet(Dataset):
    def __init__(self, paths): self.paths = paths
    def __len__(self): return len(self.paths)
    def __getitem__(self, i):
        d = torch.load(self.paths[i], weights_only=True)
        return d["patches"], d["target"]


class SaliencyHead(nn.Module):
    def __init__(self, dim: int = EMBED_DIM, hidden: int = HIDDEN):
        super().__init__()
        self.net = nn.Sequential(
            nn.Linear(dim, hidden),
            nn.GELU(),
            nn.Linear(hidden, 1),
        )

    def forward(self, patches: torch.Tensor) -> torch.Tensor:
        return torch.sigmoid(self.net(patches).squeeze(-1))


def main() -> int:
    if not LABELS_PATH.exists():
        print(f"no face labels at {LABELS_PATH} — run tools/auto-label-faces.py first",
              file=sys.stderr)
        return 1

    device = torch.device(
        "mps" if torch.backends.mps.is_available()
        else "cuda" if torch.cuda.is_available()
        else "cpu"
    )
    print(f"device: {device}")

    paths = cache_features(device)
    if len(paths) < 30:
        print(f"only {len(paths)} face-bearing images — scrape more first", file=sys.stderr)
        return 1

    n_train = int(len(paths) * 0.9)
    train_dl = DataLoader(CachedSet(paths[:n_train]), batch_size=BATCH, shuffle=True,  num_workers=2)
    val_dl   = DataLoader(CachedSet(paths[n_train:]), batch_size=BATCH, shuffle=False, num_workers=2)

    model = SaliencyHead().to(device)
    opt   = torch.optim.AdamW(model.parameters(), lr=LR, weight_decay=1e-4)
    loss_fn = nn.MSELoss()

    for epoch in range(EPOCHS):
        model.train()
        running = 0.0
        for patches, target in train_dl:
            patches, target = patches.to(device), target.to(device)
            pred = model(patches)
            loss = loss_fn(pred, target)
            opt.zero_grad(); loss.backward(); opt.step()
            running += loss.item() * patches.size(0)
        train_loss = running / max(1, n_train)

        model.eval()
        with torch.no_grad():
            v_running = 0.0
            for patches, target in val_dl:
                patches, target = patches.to(device), target.to(device)
                v_running += loss_fn(model(patches), target).item() * patches.size(0)
            val_loss = v_running / max(1, len(paths) - n_train)
        print(f"epoch {epoch+1:>2}: train {train_loss:.4f}  val {val_loss:.4f}")

    OUTPUT_HEAD.parent.mkdir(parents=True, exist_ok=True)
    for p in OUTPUT_HEAD.parent.glob("saliency.onnx*"):
        p.unlink()
    dummy = torch.randn(1, N_PATCHES, EMBED_DIM, device=device)
    torch.onnx.export(
        model.eval(),
        (dummy,),
        OUTPUT_HEAD.as_posix(),
        input_names=["patches"],
        output_names=["scores"],
        dynamic_axes={
            "patches": {0: "batch", 1: "n_patches"},
            "scores":  {0: "batch", 1: "n_patches"},
        },
        opset_version=17,
        do_constant_folding=True,
    )
    import onnx
    m = onnx.load(OUTPUT_HEAD.as_posix(), load_external_data=True)
    onnx.save_model(m, OUTPUT_HEAD.as_posix(), save_as_external_data=False)
    for p in OUTPUT_HEAD.parent.glob("saliency.onnx.data*"):
        p.unlink()
    print(f"\nexported → {OUTPUT_HEAD}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
