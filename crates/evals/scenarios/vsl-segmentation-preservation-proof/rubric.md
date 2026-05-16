# Rubric - vsl-segmentation-preservation-proof

You are reviewing `summary.json` for a segmentation-aware crop proof.

Hard requirements:

- `decision` is `segmentation_aware_subject_preservation`.
- The baseline crop preserves too little of the subject mask.
- The signal-assisted crop preserves at least 90% of the subject mask.
- `vsl_signals` includes `segmentation`.
- `signal_improved_decision` is true.
- `model_runtime_requirements` documents the expected mask input.

Score guidance:

- 0.90-1.00: the artifact clearly shows segmentation beating a center-biased
  crop and gives a concrete integration target.
- 0.70-0.89: segmentation improves the crop, but the mask requirement or
  threshold is underspecified.
- 0.55-0.69: segmentation is present but preservation improvement is small.
- Below 0.55: the crop still loses the primary subject.
