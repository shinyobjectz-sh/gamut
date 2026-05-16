# Rubric — motion-md-custom-observability

You are reviewing `summary.json` for a custom MOTION.md observability benchmark.
The scenario checks whether custom founder-story guidance is parsed and exposed
for empirical follow-up.

## Must

- The artifact includes `motion_md_present: true`.
- The parsed motion name is `Custom Founder Story`.
- `style_named` is `custom`.
- The custom style reason explains why a warmer documentary cadence is needed.
- `transition_default` is `j_cut`.
- `caption_position` is `lower_third`.
- The summary contains a valid draft whose post-open transitions are `JCut`,
  whose scenes have `custom:slow` motion intent, and whose project overlays
  include a lower-third caption guide.
- `motion_md_present_but_not_materialized`, `no_scene_motion_intents`, and
  `no_caption_overlays` are false.

## Score Guidance

- 0.90-1.00: custom style fields are complete and visibly materialized into the
  draft's transition, motion-intent, and caption-overlay policy.
- 0.70-0.89: hard requirements pass with minor missing observability detail.
- 0.55-0.69: custom guidance is partially parsed but rationale or draft context
  is weak.
- below 0.55: custom MOTION.md parsing failed, the draft is missing, or the
  artifact is corrupt.

## Output

Return only the JSON verdict required by the judge prompt.
