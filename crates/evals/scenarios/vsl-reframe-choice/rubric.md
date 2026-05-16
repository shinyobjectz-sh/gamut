# Rubric — vsl-reframe-choice

You are reviewing `summary.json` for a VSL-assisted reframe benchmark. The
scenario checks whether subject understanding improves a vertical crop.

## Must

- `decision` is `reframe_crop`.
- `target_ar` is `R9x16`.
- `expected_vsl_subject_frame` is 4.
- `vsl_improved_decision` is true.
- The baseline crop is centered while the VSL crop shifts toward the confident
  right-side subject.
- The used VSL subject has high confidence, meaningful bbox area, and low motion.

## Score Guidance

- 0.90-1.00: crop difference and subject evidence clearly prove the VSL win.
- 0.70-0.89: hard requirements pass with minor missing explanation.
- 0.55-0.69: VSL crop changes but subject evidence is weak or ambiguous.
- below 0.55: VSL does not shift the crop correctly, target AR is wrong, or the
  artifact is missing/corrupt.

## Output

Return only the JSON verdict required by the judge prompt.
