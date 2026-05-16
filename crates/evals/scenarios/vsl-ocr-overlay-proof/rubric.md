# Rubric - vsl-ocr-overlay-proof

You are reviewing `summary.json` for an OCR-aware overlay avoidance proof.

Hard requirements:

- `decision` is `ocr_aware_overlay_avoidance`.
- The baseline placement overlaps meaningful source text.
- The signal-assisted placement preserves the OCR text.
- `vsl_signals` includes `ocr`.
- `signal_improved_decision` is true.
- `model_runtime_requirements` documents text boxes as the required input.

Score guidance:

- 0.90-1.00: the artifact clearly proves OCR changes placement and gives a
  concrete integration target.
- 0.70-0.89: OCR improves placement, but the protected text or box requirement
  is underspecified.
- 0.55-0.69: OCR is present but the before/after effect is weak.
- Below 0.55: generated overlays still cover important source text.
