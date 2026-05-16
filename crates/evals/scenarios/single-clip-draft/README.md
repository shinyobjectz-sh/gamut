# single-clip-draft — first real end-to-end scenario

The simplest scenario that proves the eval framework actually
exercises real code: load a corpus brief + asset map, run
`gamut::draft::builder::build_draft`, render the wireframe, write the
artifacts, and ask Gemini whether the resulting draft is sensible
for the brief.

## What this validates

- `build_draft` produces a non-empty draft when given a 30-second
  brief and three tagged clips.
- The draft's scene count matches the brief's `scene_count = 3`.
- The draft uses every available asset at least once (no orphan
  clips and no mystery scenes).
- Total scene duration is within ±15% of the brief's
  `duration_ms = 30000` (the build_draft heuristics aren't
  stenographic; some drift is expected).
- The wireframe layer produces one scene-graph per scene at 16×9.
- The final draft, expressed as a summary, holds together
  semantically — the vision judge reads `summary.json` and rates
  whether scene durations + clip choices + tags would plausibly
  yield "a quick product highlight reel" (the brief's intent).

## Why it exists

This is the framework's existence proof. Until this scenario passes,
the harness only proves itself, not any real colorwave logic. Every
future scenario builds on the same shape: corpus → pipeline →
artifact → rubric.

## Failure modes that should make this start failing

- `build_draft` heuristics change in a way that drops or duplicates
  scenes. Either intentional (update the rubric's scene-count
  expectation) or a regression.
- `wireframe_for_draft` returns empty graphs for valid drafts.
- The summary.json shape changes (rubric will reference fields by
  name; rename without updating the rubric ⇒ judge can't verify).
- The intent ↔ tags ↔ durations relationship gets visibly
  incoherent (e.g. a 30s brief produces 90s of scenes; or every
  scene picks the same clip).

## Why no real video judge yet

The Tauri-based render path requires `vendor/bit/` (currently
missing). The ffmpeg fast-check render is Phase 3.5. Until then
the rubric judges the draft *semantics* rather than the rendered
*output* — still a real eval, still hits Gemini, still validates
real work, just one layer shy of true video review.
