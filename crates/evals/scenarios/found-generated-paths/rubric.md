# Rubric — found-generated-paths

You are reviewing `summary.json` for a source-policy benchmark. The scenario
checks whether the same Gamut pipeline can represent both found-footage and
generated-footage paths without mixing their counts or assumptions.

## Must

- `decision` is `found_generated_paths`.
- Top-level `passed` is true.
- `found_path.passed` is true with one clip-backed scene.
- `generated_path.passed` is true with two generated scenes.
- The reason explains that both paths are supported by the pipeline.
- Credential presence may be recorded but must not be required for the summary
  artifact to prove source-policy planning.

## Score Guidance

- 0.90-1.00: both paths are clearly separated, counts are correct, and the
  rationale is actionable.
- 0.70-0.89: passes the hard requirements with minor missing context.
- 0.55-0.69: both paths appear but one count or rationale is weak.
- below 0.55: one path is absent, counts are mixed, or the artifact is
  missing/corrupt.

## Output

Return only the JSON verdict required by the judge prompt.
