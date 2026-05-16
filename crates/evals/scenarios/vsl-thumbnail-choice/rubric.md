# Rubric — vsl-thumbnail-choice

You are reviewing `summary.json` for a VSL-assisted thumbnail benchmark. The
scenario checks whether visual understanding improves a baseline thumbnail
choice.

## Must

- `decision` is `thumbnail`.
- `baseline_chosen_index` is 0.
- `vsl_chosen_index` is 2.
- `expected_vsl_index` is 2.
- `vsl_improved_decision` is true.
- The selected VSL frame has stronger aesthetic/saliency/subject signals and
  lower text/motion penalties than the baseline.

## Score Guidance

- 0.90-1.00: the artifact clearly proves why VSL picked the better frame.
- 0.70-0.89: hard requirements pass with minor missing explanation.
- 0.55-0.69: the chosen index is right but supporting signals are incomplete.
- below 0.55: VSL does not improve the decision, indexes are wrong, or the
  artifact is missing/corrupt.

## Output

Return only the JSON verdict required by the judge prompt.
