#!/usr/bin/env python3
"""
Export DINOv3 ViT-S/16 to ONNX with the layout `dino.rs` expects.

Run this once on any machine with Python + PyTorch installed; commit the
resulting `model.onnx` to your model store, or just keep it locally — the
worker reads from `models/dinov3/model.onnx`.

Why this exists: the worker prefers a canonical HF ONNX repo
(`onnx-community/dinov3-vits16-...`). When that's missing or stale, this
script reproduces the export deterministically. The output names
(`pixel_values` input, `last_hidden_state` output) match what `dino.rs`
queries via `ort::inputs!`.

Usage:
    pip install torch transformers onnx
    huggingface-cli login                      # accept the model license
    python tools/export-dino.py
    # writes ../models/dinov3/model.onnx
"""

import os
import sys
import pathlib
import torch
from transformers import AutoModel

MODEL_ID = "facebook/dinov3-vits16-pretrain-lvd1689m"
INPUT_SIZE = 512                                # must match INPUT_SIZE in dino.rs
OUTPUT_PATH = (
    pathlib.Path(__file__).resolve().parent.parent
    / "models" / "dinov3" / "model.onnx"
)

def main() -> int:
    print(f"loading {MODEL_ID} …")
    model = AutoModel.from_pretrained(MODEL_ID).eval()

    # Wrap to expose only the patch-token sequence we want at inference.
    class Wrapper(torch.nn.Module):
        def __init__(self, m: torch.nn.Module) -> None:
            super().__init__()
            self.m = m

        def forward(self, pixel_values: torch.Tensor) -> torch.Tensor:
            out = self.m(pixel_values=pixel_values)
            # Most HF DINOv3 heads expose `last_hidden_state`; if your
            # local checkout uses a different name, adjust here.
            return out.last_hidden_state

    wrapped = Wrapper(model).eval()
    dummy = torch.randn(1, 3, INPUT_SIZE, INPUT_SIZE)

    OUTPUT_PATH.parent.mkdir(parents=True, exist_ok=True)
    # Clean any prior export — we mix file layouts (external-data vs
    # inlined) on the same path and stale `.data` files confuse the
    # ONNX loader.
    for p in OUTPUT_PATH.parent.glob("model.onnx*"):
        p.unlink()

    print(f"exporting → {OUTPUT_PATH}")
    torch.onnx.export(
        wrapped,
        (dummy,),
        OUTPUT_PATH.as_posix(),
        input_names=["pixel_values"],
        output_names=["last_hidden_state"],
        dynamic_axes={
            "pixel_values":      {0: "batch"},
            "last_hidden_state": {0: "batch"},
        },
        opset_version=17,
        do_constant_folding=True,
    )

    # PyTorch's exporter writes weights as external `.data` files when
    # the model is large. ort's external-data resolver needs the file
    # to live next to the graph and *also* needs the absolute path on
    # the loader side. We force-inline by round-tripping through onnx.
    import onnx
    model = onnx.load(OUTPUT_PATH.as_posix(), load_external_data=True)
    onnx.save_model(model, OUTPUT_PATH.as_posix(), save_as_external_data=False)
    for p in OUTPUT_PATH.parent.glob("model.onnx.data*"):
        p.unlink()
    for p in OUTPUT_PATH.parent.glob("*.weight"):
        p.unlink()

    size_mb = OUTPUT_PATH.stat().st_size / (1024 * 1024)
    print(f"done — {OUTPUT_PATH.name} {size_mb:.1f} MB (weights inlined)")
    return 0

if __name__ == "__main__":
    sys.exit(main())
