# Rubric - vsl-depth-overlay-proof

You are reviewing `summary.json` for a depth-aware overlay placement proof.

Hard requirements:

- `decision` is `depth_aware_overlay_placement`.
- The baseline placement has high foreground occlusion risk.
- The signal-assisted placement moves to a lower-risk background region.
- `vsl_signals` includes `depth`.
- `signal_improved_decision` is true.
- `model_runtime_requirements` documents the expected depth-map input.

Score guidance:

- 0.90-1.00: the baseline-vs-signal contrast is clear and future model
  requirements are specific enough for implementation.
- 0.70-0.89: the decision improves, but the artifact lacks enough runtime
  detail to guide a model integration.
- 0.55-0.69: depth is mentioned but the placement improvement is ambiguous.
- Below 0.55: no meaningful depth-aware decision is shown.
