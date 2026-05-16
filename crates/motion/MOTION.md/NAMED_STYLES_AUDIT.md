# Named Styles Audit

Status: keep the current eight named foundations for the alpha Motion surface.

The current set is:

- `swiss_pulse`
- `velvet_standard`
- `deconstructed`
- `maximalist_type`
- `data_drift`
- `soft_signal`
- `folk_frequency`
- `shadow_cut`

## Decision

Do not add or remove named foundations yet.

The eight styles cover the major moods ColorWave currently needs for agent
planning without forcing a narrow industry taxonomy:

- Analytical or technical: `swiss_pulse`
- Premium or enterprise: `velvet_standard`
- Raw or adversarial: `deconstructed`
- Launch or hype: `maximalist_type`
- Futuristic or AI-native: `data_drift`
- Human or intimate: `soft_signal`
- Community or vivid consumer: `folk_frequency`
- Dark or cinematic: `shadow_cut`

This is broad enough for the current VSL/Motion/Gamut loop, and small enough
that agents can choose a foundation without treating style selection as an
open-ended prompt-writing exercise.

## Audit Findings

- The same eight names are documented in `visual-styles.md`.
- `schema.json` exposes the eight names plus `custom` as `style.named`
  examples.
- The frontend `NamedStyle` type and schema sync test include all schema
  examples.
- The Motion linter warns when `style.named` is outside the canonical set.
- GSAP defaults map each canonical style to a primary ease fallback.
- Evals currently exercise `swiss_pulse`; they do not yet provide usage data
  to justify adding or removing styles.

## Change Criteria

Only change the canonical set after collecting real usage or eval evidence.
Useful signals:

- Repeated user or agent selection of `custom` for the same missing mood.
- Low or zero selection of a named style across real projects.
- Eval evidence that a style causes worse planning, crop, caption, overlay, or
  review decisions than either a neighboring style or `custom`.
- A new ColorWave workflow that needs a distinct foundation not represented by
  the current mood map.

## Non-Goals

- Do not replace `style.named` with a large ontology.
- Do not add near-duplicates that differ only by industry.
- Do not remove a style because it has not appeared in the current small eval
  set.

## Next Data Step

Track `style.named` selections in local project metadata or eval observability
before revisiting this list.

Current eval support: `colorwave-evals style-usage` reports Motion corpus
counts by `style.named` and groups repeated custom reasons.
