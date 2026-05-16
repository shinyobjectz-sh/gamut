#!/usr/bin/env python3
"""
Train the saliency head — a small MLP that reads frozen DINOv3 patch
features and emits a per-patch "where would a human point" score.

Training signal: subject-pick clicks recorded in the labeling studio.
Each click becomes a Gaussian peak on a (32, 32) target heatmap; the
head learns to reproduce that distribution from DINO features.

Pipeline:
  1. `bun run fetch:labels --kind subject_pick`
        → cache/training/labels-subject_pick.jsonl
  2. For each label row, extract that frame from the source video,
     run DINOv3, build the gaussian target.
  3. Train the same MLP architecture used for the face head, but with
     MSE loss against the soft heatmap (clicks are rare; treating it
     binary makes the model collapse).
  4. Export ONNX with the same signature as face.onnx so the worker's
     SaliencyHead can load it without code changes.

Re-run anytime new labels arrive — overwrites models/heads/saliency.onnx.

Prereqs:
    pip install torch transformers onnx pillow tqdm opencv-python
"""

import json
import math
import pathlib
import sys

import cv2
import torch
import torch.nn as nn
from torch.utils.data import DataLoader, Dataset
from transformers import AutoModel, AutoImageProcessor
from PIL import Image
from tqdm import tqdm

# ---------------------------------------------------------------------------
ROOT          = pathlib.Path(__file__).resolve().parent.parent
LABELS_PATH   = ROOT / "cache" / "training" / "labels-subject_pick.jsonl"
FEATURE_CACHE = ROOT / "cache" / "training" / "saliency-features"
OUTPUT_HEAD   = ROOT / "models" / "heads" / "saliency.onnx"

BACKBONE_ID = "facebook/dinov3-vits16-pretrain-lvd1689m"
INPUT_SIZE  = 512
PATCH_SIZE  = 16
N_SIDE      = INPUT_SIZE // PATCH_SIZE      # 32
N_PATCHES   = N_SIDE * N_SIDE
EMBED_DIM   = 384

EPOCHS    = 12
BATCH     = 32
LR        = 3e-4
HIDDEN    = 96
GAUSS_SIGMA_PATCHES = 1.5                  # spread of click → patch heatmap


# ---------------------------------------------------------------------------
# Step 1: pull each labeled frame from its source video and cache features
# ---------------------------------------------------------------------------

def _gaussian_target(cx_px: float, cy_px: float, w: int, h: int) -> torch.Tensor:
    """Build a (N_SIDE, N_SIDE) gaussian centered at the click."""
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
    return g.flatten()                     # (N,)


def _frame_at_ms(video_path: pathlib.Path, frame_idx: int, fps: float) -> Image.Image | None:
    cap = cv2.VideoCapture(str(video_path))
    if not cap.isOpened():
        return None
    target_ms = (frame_idx / max(fps, 1.0)) * 1000.0
    cap.set(cv2.CAP_PROP_POS_MSEC, target_ms)
    ok, frame = cap.read()
    cap.release()
    if not ok:
        return None
    return Image.fromarray(cv2.cvtColor(frame, cv2.COLOR_BGR2RGB))


def cache_features(device: torch.device) -> list[pathlib.Path]:
    FEATURE_CACHE.mkdir(parents=True, exist_ok=True)
    print(f"loading backbone {BACKBONE_ID} …")
    processor = AutoImageProcessor.from_pretrained(BACKBONE_ID)
    backbone  = AutoModel.from_pretrained(BACKBONE_ID).to(device).eval()
    for p in backbone.parameters():
        p.requires_grad_(False)

    samples = []
    with LABELS_PATH.open() as f:
        labels = [json.loads(line) for line in f if line.strip()]

    for rec in tqdm(labels, desc="caching"):
        x      = float(rec["payload"]["x"])
        y      = float(rec["payload"]["y"])
        clip   = rec["clipId"]
        frame  = int(rec["frameIdx"])
        w      = int(rec["width"])
        h      = int(rec["height"])
        fps    = float(rec["fps"])
        src    = pathlib.Path(rec["sourcePath"])

        cache_path = FEATURE_CACHE / f"{clip}_{frame}.pt"
        if cache_path.exists():
            samples.append(cache_path); continue
        if not src.exists():
            tqdm.write(f"skip {clip} f{frame}: source not found at {src}")
            continue
        img = _frame_at_ms(src, frame, fps)
        if img is None:
            tqdm.write(f"skip {clip} f{frame}: decode failed")
            continue

        inputs = processor(images=img, size={"height": INPUT_SIZE, "width": INPUT_SIZE},
                           return_tensors="pt").to(device)
        with torch.no_grad():
            out = backbone(pixel_values=inputs["pixel_values"])
            # See train-face-head.py: DINOv3 has CLS + 4 register tokens
            # before the patches. Take the trailing N_PATCHES.
            seq = out.last_hidden_state[:, -N_PATCHES:, :]
            patches = seq.squeeze(0).cpu()                                   # (N, D)

        target = _gaussian_target(x, y, w, h)
        torch.save({"patches": patches, "target": target}, cache_path)
        samples.append(cache_path)

    print(f"cached {len(samples)} samples → {FEATURE_CACHE}")
    return samples


# ---------------------------------------------------------------------------
# Step 2: dataset + head + train + export
# ---------------------------------------------------------------------------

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
        print(f"no labels at {LABELS_PATH} — run `bun run fetch:labels` first",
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
        print(f"only {len(paths)} samples — keep labeling before training",
              file=sys.stderr)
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
