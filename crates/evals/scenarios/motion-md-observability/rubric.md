# Rubric — motion-md-observability

You are reviewing `summary.json` for a MOTION.md observability benchmark. The
scenario checks whether parsed Swiss Pulse guidance is visible in Gamut's
headless artifacts, even before every guidance field is fully materialized into
the draft.

## Must

- The artifact includes `motion_md_present: true`.
- The parsed motion name is `Swiss Pulse Product Launch`.
- `style_named` is `swiss_pulse`.
- `transition_default` is `match_cut`.
- `caption_position` is `lower_third`.
- The summary still contains a valid three-scene draft and transition list.
- The draft materializes the guidance: the first transition is the opener and
  may remain `HardCut`; post-open transitions must be `MatchCut`, all scenes
  have `swiss_pulse:medium` motion intent, and a lower-third caption overlay is
  present.
- `motion_md_present_but_not_materialized`, `no_scene_motion_intents`, and
  `no_caption_overlays` are false.

## Score Guidance

- 0.90-1.00: parsed guidance is clearly materialized into transitions, motion
  intents, and caption overlay policy.
- 0.70-0.89: hard requirements pass but some observability detail is thin.
- 0.55-0.69: MOTION.md is present but key style/pacing/caption fields are
  incomplete.
- below 0.55: MOTION.md parsing failed, draft structure is missing, or the
  artifact is corrupt.

## Output

Return only the JSON verdict required by the judge prompt.
