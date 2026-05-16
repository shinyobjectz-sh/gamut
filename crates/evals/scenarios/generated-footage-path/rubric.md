# Rubric — generated-footage-path

You are reviewing `summary.json` for a source-policy benchmark. The scenario
checks whether Gamut can intentionally use generated-footage placeholders when
no suitable clip assets are available.

## Must

- `decision` is `generated_footage_path`.
- `path_kind` is `generated`.
- `passed` is true.
- There are zero clip-backed scenes.
- There are exactly two generated scenes.
- The artifact records whether a live FAL credential was present without
  treating credential absence as a source-policy failure.

## Score Guidance

- 0.90-1.00: generated source policy is explicit, counts are correct, and the
  reason clearly distinguishes placeholder planning from live provider use.
- 0.70-0.89: passes the hard requirements with minor rationale gaps.
- 0.55-0.69: generated behavior is visible but counts or credential handling are
  ambiguous.
- below 0.55: found footage appears in the generated-only path, generated count
  is wrong, or the artifact is missing/corrupt.

## Output

Return only the JSON verdict required by the judge prompt.
