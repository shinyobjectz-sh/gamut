# Rubric — vsl-placement-choice

You are reviewing `summary.json` for a VSL-assisted caption/overlay placement
benchmark. The scenario checks whether subject understanding changes placement
in vertical social formats.

## Must

- `decision` is `caption_overlay_placement`.
- `target_ar` is `R9x16`.
- `vsl_improved_decision` is true.
- `caption_shift` and `overlay_shift` are meaningful positive shifts.
- The VSL placements move away from the baseline center toward a
  subject-relative safe position.
- The used VSL subject has high confidence and plausible bbox/motion values.

## Score Guidance

- 0.90-1.00: both caption and overlay placement clearly respond to VSL subject
  evidence.
- 0.70-0.89: hard requirements pass with minor missing explanation.
- 0.55-0.69: one placement responds but the other is weak or ambiguous.
- below 0.55: VSL does not change placement, shifts are wrong, or the artifact is
  missing/corrupt.

## Output

Return only the JSON verdict required by the judge prompt.
