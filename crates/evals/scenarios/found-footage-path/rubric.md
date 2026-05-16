# Rubric — found-footage-path

You are reviewing `summary.json` for a source-policy benchmark. The scenario
checks whether Gamut can stay on the found-footage path when concrete clip
assets are available.

## Must

- `decision` is `found_footage_path`.
- `path_kind` is `found`.
- `passed` is true.
- There is exactly one clip-backed scene.
- There are zero generated scenes.
- The reason explains that found footage stayed on concrete clip assets.

## Score Guidance

- 0.90-1.00: all fields are present, coherent, and show a clean found-footage
  decision.
- 0.70-0.89: passes the hard requirements with minor missing explanatory detail.
- 0.55-0.69: partially indicates found-footage behavior but has incomplete
  counts or weak rationale.
- below 0.55: generated placeholders appear, clip scene count is wrong, or the
  artifact is missing/corrupt.

## Output

Return only the JSON verdict required by the judge prompt.
