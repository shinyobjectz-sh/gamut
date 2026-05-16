#!/usr/bin/env python3
"""
Train the body/person head — same MLP architecture as the face head,
trained against OpenCV HOG body labels. Useful for non-portrait clips
where face head misses but a person is still the subject.

Reads:  cache/training/body-labels.jsonl  (from auto-label-bodies.py)
Writes: models/heads/body.onnx
"""

import json
import pathlib
import sys

import torch
import torch.nn as nn
from torch.utils.data import DataLoader, Dataset
from transformers import AutoModel, AutoImageProcessor
from PIL import Image
from tqdm import tqdm
import math

ROOT          = pathlib.Path(__file__).resolve().parent.parent
LABELS_PATH   = ROOT / "cache" / "training" / "body-labels.jsonl"
IMG_ROOT      = ROOT / "cache" / "training"
FEATURE_CACHE = ROOT / "cache" / "training" / "body-features"
OUTPUT_HEAD   = ROOT / "models" / "heads" / "body.onnx"

BACKBONE_ID = "facebook/dinov3-vits16-pretrain-lvd1689m"
INPUT_SIZE  = 512
PATCH_SIZE  = 16
N_SIDE      = INPUT_SIZE // PATCH_SIZE
N_PATCHES   = N_SIDE * N_SIDE
EMBED_DIM   = 384

EPOCHS = 8
BATCH  = 32
LR     = 3e-4
HIDDEN = 96
POS_WEIGHT = 8.0


def _patch_target(boxes_xywh, img_w, img_h):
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
    return grid.flatten()


def cache_features(device):
    FEATURE_CACHE.mkdir(parents=True, exist_ok=True)
    print(f"loading backbone {BACKBONE_ID} …")
    processor = AutoImageProcessor.from_pretrained(BACKBONE_ID)
    backbone  = AutoModel.from_pretrained(BACKBONE_ID).to(device).eval()
    for p in backbone.parameters():
        p.requires_grad_(False)

    samples = []
    with LABELS_PATH.open() as f:
        labels = [json.loads(l) for l in f if l.strip()]

    for rec in tqdm(labels, desc="caching"):
        img_path = IMG_ROOT / rec["path"]
        cache_path = FEATURE_CACHE / (img_path.stem + ".pt")
        if cache_path.exists():
            samples.append(cache_path); continue
        try:
            img = Image.open(img_path).convert("RGB")
        except Exception as e:
            tqdm.write(f"skip {img_path}: {e}"); continue
        w, h = img.size
        inputs = processor(images=img, size={"height": INPUT_SIZE, "width": INPUT_SIZE},
                           return_tensors="pt").to(device)
        with torch.no_grad():
            out = backbone(pixel_values=inputs["pixel_values"])
            seq = out.last_hidden_state[:, -N_PATCHES:, :]
            patches = seq.squeeze(0).cpu()
        target = _patch_target(rec["boxes"], w, h)
        torch.save({"patches": patches, "target": target}, cache_path)
        samples.append(cache_path)
    print(f"cached {len(samples)} samples")
    return samples


class CachedSet(Dataset):
    def __init__(self, paths): self.paths = paths
    def __len__(self): return len(self.paths)
    def __getitem__(self, i):
        d = torch.load(self.paths[i], weights_only=True)
        return d["patches"], d["target"]


class BodyHead(nn.Module):
    def __init__(self):
        super().__init__()
        self.net = nn.Sequential(
            nn.Linear(EMBED_DIM, HIDDEN), nn.GELU(), nn.Linear(HIDDEN, 1),
        )
    def forward(self, x):
        return torch.sigmoid(self.net(x).squeeze(-1))


def main() -> int:
    if not LABELS_PATH.exists():
        print(f"no labels at {LABELS_PATH} — run auto-label-bodies.py first",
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
        print(f"only {len(paths)} samples — scrape more first", file=sys.stderr)
        return 1

    n_train = int(len(paths) * 0.9)
    train_dl = DataLoader(CachedSet(paths[:n_train]), batch_size=BATCH, shuffle=True,  num_workers=2)
    val_dl   = DataLoader(CachedSet(paths[n_train:]), batch_size=BATCH, shuffle=False, num_workers=2)

    model = BodyHead().to(device)
    opt   = torch.optim.AdamW(model.parameters(), lr=LR, weight_decay=1e-4)
    bce   = nn.BCELoss(reduction="none")

    for epoch in range(EPOCHS):
        model.train()
        running = 0.0
        for patches, target in train_dl:
            patches, target = patches.to(device), target.to(device)
            pred = model(patches)
            w = torch.where(target > 0.5, POS_WEIGHT, 1.0)
            loss = (bce(pred, target) * w).mean()
            opt.zero_grad(); loss.backward(); opt.step()
            running += loss.item() * patches.size(0)
        train_loss = running / max(1, n_train)

        model.eval()
        with torch.no_grad():
            v_running = 0.0
            for patches, target in val_dl:
                patches, target = patches.to(device), target.to(device)
                v_running += bce(model(patches), target).mean().item() * patches.size(0)
            val_loss = v_running / max(1, len(paths) - n_train)
        print(f"epoch {epoch+1:>2}: train {train_loss:.4f}  val {val_loss:.4f}")

    OUTPUT_HEAD.parent.mkdir(parents=True, exist_ok=True)
    for p in OUTPUT_HEAD.parent.glob("body.onnx*"):
        p.unlink()
    dummy = torch.randn(1, N_PATCHES, EMBED_DIM, device=device)
    torch.onnx.export(
        model.eval(), (dummy,), OUTPUT_HEAD.as_posix(),
        input_names=["patches"], output_names=["scores"],
        dynamic_axes={"patches":{0:"batch",1:"n_patches"},
                      "scores": {0:"batch",1:"n_patches"}},
        opset_version=17, do_constant_folding=True,
    )
    import onnx
    m = onnx.load(OUTPUT_HEAD.as_posix(), load_external_data=True)
    onnx.save_model(m, OUTPUT_HEAD.as_posix(), save_as_external_data=False)
    for p in OUTPUT_HEAD.parent.glob("body.onnx.data*"):
        p.unlink()
    print(f"\nexported → {OUTPUT_HEAD}")
    return 0

if __name__ == "__main__":
    sys.exit(main())
