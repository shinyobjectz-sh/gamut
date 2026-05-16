#!/usr/bin/env python3
"""
One-shot converter: PaddleOCR PaddleX cached models → ONNX.

PaddleOCR 5.x ships its inference graph as `inference.json` (the new
PIR format) plus `inference.pdiparams` (binary weights). The Rust ort
runtime needs ONNX. This script runs `paddle2onnx` on the three models
the OCR pipeline uses (det, rec, cls) and writes them to
`models/ocr/<lang>/{det,rec,cls}.onnx`, which the worker's `ocr.rs`
loads on startup.

Run once per language. The PaddleX cache (`~/.paddlex/official_models/`)
must already contain the source models — paddleocr 5.x downloads them
on first use, so just running the worker once with `ocr:true` populates
the cache. After this conversion the worker no longer needs PaddleOCR
or paddlepaddle at runtime.

Prereqs:
  uv pip install paddle2onnx onnx
"""

import os
import pathlib
import subprocess
import sys

PADDLEX_CACHE = pathlib.Path.home() / ".paddlex" / "official_models"
OUT_ROOT      = pathlib.Path(__file__).resolve().parent.parent / "models" / "ocr"

# (paddlex_dirname, output_filename) pairs per language.
LANG_MODELS: dict[str, list[tuple[str, str]]] = {
    "en": [
        ("PP-OCRv5_server_det",        "det.onnx"),
        ("en_PP-OCRv5_mobile_rec",      "rec.onnx"),
        ("PP-LCNet_x1_0_textline_ori",  "cls.onnx"),
    ],
    # Add languages here as needed; PaddleX caches them on first use.
    # "korean": [
    #     ("PP-OCRv5_server_det",            "det.onnx"),
    #     ("korean_PP-OCRv5_mobile_rec",     "rec.onnx"),
    #     ("PP-LCNet_x1_0_textline_ori",     "cls.onnx"),
    # ],
}

DICT_FILENAMES = {
    "en":     "en_PP-OCRv5_dict.txt",
    "korean": "korean_PP-OCRv5_dict.txt",
    "japan":  "japan_PP-OCRv5_dict.txt",
    "ch":     "ch_PP-OCRv5_dict.txt",
}


def find_paddle2onnx() -> str:
    """Resolve paddle2onnx from the same venv as the script (uv pip install
    drops binaries in <venv>/bin/, which isn't on the user's PATH)."""
    candidate = pathlib.Path(sys.executable).parent / "paddle2onnx"
    if candidate.exists():
        return str(candidate)
    return "paddle2onnx"   # fall back to PATH lookup


def convert_one(model_dir: pathlib.Path, out_path: pathlib.Path) -> None:
    if out_path.exists():
        print(f"  ✓ {out_path.name} already exists, skipping")
        return
    if not (model_dir / "inference.pdiparams").exists():
        print(f"  ✗ {model_dir} not in PaddleX cache — run paddleocr once "
              f"to populate it, then re-run this script.", file=sys.stderr)
        sys.exit(1)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run([
        find_paddle2onnx(),
        "--model_dir",      str(model_dir),
        "--model_filename", "inference.json",
        "--params_filename","inference.pdiparams",
        "--save_file",      str(out_path),
        "--opset_version",  "17",
        "--enable_onnx_checker", "True",
    ], check=True)
    print(f"  ✓ wrote {out_path}")


def extract_charset(lang: str) -> None:
    """Pull the recognition model's `character_dict` (a YAML list inside
    `inference.yml`) and write it as a plain one-token-per-line file
    next to the ONNX models. The Rust loader only knows about plain text."""
    name = DICT_FILENAMES.get(lang)
    if name is None: return

    rec_dir_name = next(
        (paddlex for paddlex, out in LANG_MODELS.get(lang, []) if out == "rec.onnx"),
        None,
    )
    if rec_dir_name is None:
        print(f"  ! no rec model registered for lang {lang}", file=sys.stderr)
        return

    yml = PADDLEX_CACHE / rec_dir_name / "inference.yml"
    if not yml.exists():
        print(f"  ! {yml} missing — can't extract charset", file=sys.stderr)
        return

    try:
        import yaml
    except ImportError:
        # paddleocr always installs PyYAML so this should never fire.
        print("  ! pyyaml unavailable; skipping charset extraction", file=sys.stderr)
        return

    raw = yaml.safe_load(yml.read_text())
    chars = raw.get("PostProcess", {}).get("character_dict")
    if not chars:
        print(f"  ! character_dict missing from {yml}", file=sys.stderr)
        return

    out = OUT_ROOT / lang / name
    out.parent.mkdir(parents=True, exist_ok=True)
    # PaddleOCR YAML occasionally yields ints/floats for digit tokens; coerce.
    out.write_text("\n".join(str(c) for c in chars) + "\n")
    print(f"  ✓ extracted charset → {out.name} ({len(chars)} tokens)")


def main() -> int:
    lang = os.environ.get("REFRAME_OCR_LANG", "en")
    models = LANG_MODELS.get(lang)
    if models is None:
        print(f"unknown lang {lang!r}; add it to LANG_MODELS in this script",
              file=sys.stderr)
        return 1

    out_dir = OUT_ROOT / lang
    print(f"Converting {len(models)} PaddleOCR models to ONNX → {out_dir}")
    for paddlex_name, out_name in models:
        convert_one(PADDLEX_CACHE / paddlex_name, out_dir / out_name)
    extract_charset(lang)
    print(f"\nDone. The worker will load these on next start.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
