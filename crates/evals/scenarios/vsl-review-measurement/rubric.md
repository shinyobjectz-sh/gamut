# Rubric — vsl-review-measurement

You are reviewing `summary.json` for a VSL-assisted review benchmark. The
scenario checks whether VSL subject evidence turns a weak composition review
into a passing, actionable measurement.

## Must

- `decision` is `review_measurement`.
- `baseline_passed` is false.
- `vsl_passed` is true.
- `vsl_improved_decision` is true.
- Baseline subject prominence is low and VSL subject prominence is high enough
  to pass the review.
- The baseline review includes a diagnostic and the VSL review clears it.

## Score Guidance

- 0.90-1.00: the artifact clearly shows before/after review improvement and the
  diagnostic is actionable.
- 0.70-0.89: hard requirements pass with minor missing explanation.
- 0.55-0.69: improvement is visible but diagnostic or score evidence is weak.
- below 0.55: VSL does not improve the review, pass flags are wrong, or the
  artifact is missing/corrupt.

## Output

Return only the JSON verdict required by the judge prompt.
