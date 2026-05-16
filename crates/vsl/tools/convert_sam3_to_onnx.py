#!/usr/bin/env python3
"""
Spike (parked): export facebook/sam3 to ONNX for the Rust ort runtime.

Tried 2026-05. Both export paths fail at transformers-internal sites,
not user code:

  1. dynamo exporter (default) — Sam3's DETR decoder does
     attn_output.reshape(B, Q, num_heads * head_dim) after a transpose,
     which has non-contiguous strides. torch.export's symbolic shape
     prop rejects the view: `Cannot view tensor with shape
     [1, 201, 8, 32] and strides ... as [s43, 201, 256]`. Patching
     would mean adding `.contiguous()` calls inside transformers.

  2. legacy TorchScript exporter (dynamo=False) — dies inside CLIP's
     text mask path: transformers/masking_utils.py:492 does
     `q_length.shape[0], q_length[0]` on a value that is sometimes
     just an int under jit.trace. Generic transformers bug, not SAM3.

Per-submodule export wouldn't help: even if vision_encoder +
mask_decoder exported cleanly, we'd need to reimplement ~800 lines of
Sam3Model.forward (DETR encoder/decoder, dot-product scoring, presence
head) in Rust to glue them. That's a port, not a spike.

Verdict: keep SAM3 on the Python sidecar (tools/sam3.py) until either
Meta publishes ONNX weights or transformers ships a stable Sam3 export
path. Re-run this script periodically to check.

Output (when it works):
  models/sam3/
    sam3.onnx              (~1.8 GB at fp32)
    sam3_tokenizer.json
    sam3_preprocessor.json (image_mean, image_std, image_size, rescale)
"""

import json
import pathlib
import shutil
import sys

import onnx
import torch
from transformers import Sam3Model, Sam3Processor

OUT = pathlib.Path(__file__).resolve().parent.parent / "models" / "sam3"
OUT.mkdir(parents=True, exist_ok=True)
ONNX_PATH = OUT / "sam3.onnx"

print("loading facebook/sam3 …")
model = Sam3Model.from_pretrained("facebook/sam3").eval()
processor = Sam3Processor.from_pretrained("facebook/sam3")

# Build one realistic example input. The processor handles image resize
# and tokenization; we crack it open to learn the resolved shapes.
import numpy as np
dummy_img = np.zeros((720, 1280, 3), dtype=np.uint8)
inputs = processor(
    images=[dummy_img],
    text="person",
    return_tensors="pt",
)

print("input keys:", list(inputs.keys()))
print("pixel_values:", tuple(inputs["pixel_values"].shape))
print("input_ids:",   tuple(inputs["input_ids"].shape))


# Wrap the model so the ONNX graph has a tidy I/O contract: explicit
# tensor inputs, no kwargs, no dataclass output.
class Sam3OnnxWrapper(torch.nn.Module):
    def __init__(self, m):
        super().__init__()
        self.m = m

    def forward(self, pixel_values, input_ids, attention_mask):
        out = self.m(
            pixel_values=pixel_values,
            input_ids=input_ids,
            attention_mask=attention_mask,
        )
        # SAM3 output is DETR-shaped:
        #   pred_masks      [B, 200, 288, 288]  per-query mask logits
        #   pred_boxes      [B, 200, 4]         per-query box (cxcywh, 0-1)
        #   pred_logits     [B, 200, num_cls]   per-query class logits
        #   presence_logits [B, 200]            per-query presence score
        return out.pred_masks, out.pred_boxes, out.pred_logits, out.presence_logits


wrapper = Sam3OnnxWrapper(model).eval()

print("running smoke forward …")
with torch.no_grad():
    smoke = wrapper(
        inputs["pixel_values"],
        inputs["input_ids"],
        inputs["attention_mask"],
    )
print("smoke output shapes:", [tuple(t.shape) for t in smoke])


print(f"exporting → {ONNX_PATH}  (this can take a few minutes)…")
# Static batch=1 (we sample frames sequentially) keeps the export tidy.
# Token length stays dynamic so prompts of different word counts work.
# Requires the local transformers patch (.contiguous() before .reshape()
# in Sam3's DETR cross-attn) — see modeling_sam3.py:403, :540.
try:
    torch.onnx.export(
        wrapper,
        (inputs["pixel_values"], inputs["input_ids"], inputs["attention_mask"]),
        str(ONNX_PATH),
        input_names  = ["pixel_values", "input_ids", "attention_mask"],
        output_names = ["pred_masks", "pred_boxes", "pred_logits", "presence_logits"],
        dynamic_shapes = {
            "pixel_values":   None,
            "input_ids":      {1: "T"},
            "attention_mask": {1: "T"},
        },
        opset_version       = 18,
        do_constant_folding = True,
    )
except Exception as e:
    import traceback
    print(f"\n!!! end-to-end export failed: {e}", file=sys.stderr)
    traceback.print_exc()
    sys.exit(2)


# SAM3 fp32 is ~3 GB, above protobuf's 2 GB single-file limit. ONNX
# external-data is mandatory; ort's `commit_from_file` reads the sidecar
# transparently as long as it sits next to the .onnx.
print(f"onnx written: {ONNX_PATH.stat().st_size / 1e9:.2f} GB graph")
data_sidecar = ONNX_PATH.with_suffix(".onnx.data")
if data_sidecar.exists():
    print(f"  + external weights: {data_sidecar.stat().st_size / 1e9:.2f} GB at {data_sidecar.name}")


# Companion artifacts the Rust loader needs.
print("dumping tokenizer + preprocessor stats …")
tk_src = pathlib.Path(processor.tokenizer.name_or_path)
tk_file = next(
    (p for p in [tk_src / "tokenizer.json"] if p.exists()),
    None,
)
if tk_file is None:
    # Re-save from the in-memory fast tokenizer (always present for SAM3).
    processor.tokenizer.save_pretrained(OUT)
else:
    shutil.copy(tk_file, OUT / "sam3_tokenizer.json")

img_proc = processor.image_processor
size = getattr(img_proc, "size", None)
# transformers ≥4.45 returns a SizeDict (not a plain dict) — coerce.
if size is not None and not isinstance(size, dict):
    size = {k: getattr(size, k) for k in ("height", "width", "longest_edge", "shortest_edge")
            if getattr(size, k, None) is not None}
preproc = {
    "image_size": size,
    "mean":       list(getattr(img_proc, "image_mean", [])),
    "std":        list(getattr(img_proc, "image_std", [])),
    "rescale":    float(getattr(img_proc, "rescale_factor", 1.0 / 255.0)),
}
(OUT / "sam3_preprocessor.json").write_text(json.dumps(preproc, indent=2))

print(f"\n✓ wrote {ONNX_PATH}")
print(f"  size: {ONNX_PATH.stat().st_size / 1e9:.2f} GB")
print(f"  + tokenizer + preprocessor at {OUT}")
