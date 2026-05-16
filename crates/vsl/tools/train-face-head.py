#!/usr/bin/env python3
"""
Train the face head — a small MLP that reads frozen DINOv3 patch features
and emits a per-patch face-presence score.

Pipeline:
  1. For each labeled image, run DINOv3 → patch features (cached on disk).
  2. Convert MediaPipe bboxes into a per-patch binary target
     (a patch is "face" if any pixel of its receptive field overlaps a box).
  3. Train MLP head with binary cross-entropy.
  4. Export head as ONNX matching the signature `face.rs` expects:
        input:  patches (B, N, D)  f32
        output: scores  (B, N)     f32 (sigmoid applied)

Re-run anytime new labels arrive — it overwrites models/heads/face.onnx.

Prereqs:
    pip install torch transformers onnx pillow tqdm
    # And run tools/auto-label-faces.py first.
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

# ---------------------------------------------------------------------------
# Config
# ---------------------------------------------------------------------------
ROOT          = pathlib.Path(__file__).resolve().parent.parent
LABELS_PATH   = ROOT / "cache" / "training" / "face-labels.jsonl"
IMG_ROOT      = ROOT / "cache" / "training"
FEATURE_CACHE = ROOT / "cache" / "training" / "dino-features"
OUTPUT_HEAD   = ROOT / "models" / "heads" / "face.onnx"

BACKBONE_ID = "facebook/dinov3-vits16-pretrain-lvd1689m"
INPUT_SIZE  = 512
PATCH_SIZE  = 16
N_SIDE      = INPUT_SIZE // PATCH_SIZE     # 32
N_PATCHES   = N_SIDE * N_SIDE              # 1024
EMBED_DIM   = 384                          # ViT-S

EPOCHS    = 8
BATCH     = 32
LR        = 3e-4
HIDDEN    = 96


# ---------------------------------------------------------------------------
# Step 1: cache DINO features per labeled image (one-time, slow)
# ---------------------------------------------------------------------------

def _patch_target(boxes_xywh: list[list[float]], img_w: int, img_h: int) -> torch.Tensor:
    """Build (N_SIDE, N_SIDE) binary target. A patch counts as face if any
    of its pixels overlap any face box."""
    grid = torch.zeros(N_SIDE, N_SIDE, dtype=torch.float32)
    cell_w = img_w / N_SIDE
    cell_h = img_h / N_SIDE
    for x, y, w, h in boxes_xywh:
        c0 = max(0, int(math.floor(x / cell_w)))
        c1 = min(N_SIDE - 1, int(math.floor((x + w) / cell_w)))
        r0 = max(0, int(math.floor(y / cell_h)))
        r1 = min(N_SIDE - 1, int(math.floor((y + h) / cell_h)))
        if c1 < c0 or r1 < r0:
            continue
        grid[r0:r1 + 1, c0:c1 + 1] = 1.0
    return grid.flatten()                  # (N,)


def cache_features(device: torch.device) -> list[pathlib.Path]:
    """Iterate labels, run DINOv3 on each image, save (patches, target).
    Returns the list of cached samples."""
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
        inputs = processor(images=img, size={"height": INPUT_SIZE, "width": INPUT_SIZE},
                           return_tensors="pt").to(device)
        with torch.no_grad():
            out = backbone(pixel_values=inputs["pixel_values"])
            # DINOv3 prepends 1 CLS + 4 register tokens to the patch
            # sequence. Take the trailing N_PATCHES regardless of how
            # many "extras" the model adds, so this stays correct
            # across DINOv2/v3/v4.
            seq = out.last_hidden_state[:, -N_PATCHES:, :]
            patches = seq.squeeze(0).cpu()                                 # (N, D)
        target = _patch_target(rec["boxes"], w, h)                        # (N,)
        torch.save({"patches": patches, "target": target}, cache_path)
        samples.append(cache_path)

    print(f"cached {len(samples)} samples → {FEATURE_CACHE}")
    return samples


# ---------------------------------------------------------------------------
# Step 2: dataset + head model
# ---------------------------------------------------------------------------

class CachedSet(Dataset):
    def __init__(self, paths: list[pathlib.Path]):
        self.paths = paths
    def __len__(self): return len(self.paths)
    def __getitem__(self, i):
        d = torch.load(self.paths[i], weights_only=True)
        return d["patches"], d["target"]


class FaceHead(nn.Module):
    """MLP applied per-patch. Input (B, N, D) → output (B, N)."""
    def __init__(self, dim: int = EMBED_DIM, hidden: int = HIDDEN):
        super().__init__()
        self.net = nn.Sequential(
            nn.Linear(dim, hidden),
            nn.GELU(),
            nn.Linear(hidden, 1),
        )

    def forward(self, patches: torch.Tensor) -> torch.Tensor:
        # Sigmoid baked in so the ONNX export is plug-and-play for the worker.
        return torch.sigmoid(self.net(patches).squeeze(-1))


# ---------------------------------------------------------------------------
# Step 3: train + export
# ---------------------------------------------------------------------------

def main() -> int:
    if not LABELS_PATH.exists():
        print(f"no labels at {LABELS_PATH} — run tools/auto-label-faces.py first",
              file=sys.stderr)
        return 1

    device = torch.device(
        "mps" if torch.backends.mps.is_available()
        else "cuda" if torch.cuda.is_available()
        else "cpu"
    )
    print(f"device: {device}")

    paths = cache_features(device)
    if len(paths) < 50:
        print(f"only {len(paths)} samples — scrape more before training", file=sys.stderr)
        return 1

    n_train = int(len(paths) * 0.9)
    train_ds = CachedSet(paths[:n_train])
    val_ds   = CachedSet(paths[n_train:])
    train_dl = DataLoader(train_ds, batch_size=BATCH, shuffle=True,  num_workers=2)
    val_dl   = DataLoader(val_ds,   batch_size=BATCH, shuffle=False, num_workers=2)

    model = FaceHead().to(device)
    opt   = torch.optim.AdamW(model.parameters(), lr=LR, weight_decay=1e-4)
    # Class imbalance: most patches are non-face. Weight positives ~10x.
    loss_fn = nn.BCELoss(reduction="none")

    for epoch in range(EPOCHS):
        model.train()
        running = 0.0
        for patches, target in train_dl:
            patches, target = patches.to(device), target.to(device)
            pred = model(patches)
            w = torch.where(target > 0.5, 10.0, 1.0)
            loss = (loss_fn(pred, target) * w).mean()
            opt.zero_grad(); loss.backward(); opt.step()
            running += loss.item() * patches.size(0)
        train_loss = running / len(train_ds)

        model.eval()
        with torch.no_grad():
            v_running = 0.0
            for patches, target in val_dl:
                patches, target = patches.to(device), target.to(device)
                pred = model(patches)
                v_running += loss_fn(pred, target).mean().item() * patches.size(0)
            val_loss = v_running / max(1, len(val_ds))
        print(f"epoch {epoch+1:>2}: train {train_loss:.4f}  val {val_loss:.4f}")

    OUTPUT_HEAD.parent.mkdir(parents=True, exist_ok=True)
    # Clean any prior export — torch's exporter may produce sibling
    # `.data` files which confuse ort if mixed with an inlined model.
    for p in OUTPUT_HEAD.parent.glob("face.onnx*"):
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
    # Inline weights so the worker doesn't need to resolve external data.
    import onnx
    m = onnx.load(OUTPUT_HEAD.as_posix(), load_external_data=True)
    onnx.save_model(m, OUTPUT_HEAD.as_posix(), save_as_external_data=False)
    for p in OUTPUT_HEAD.parent.glob("face.onnx.data*"):
        p.unlink()
    print(f"\nexported → {OUTPUT_HEAD}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
