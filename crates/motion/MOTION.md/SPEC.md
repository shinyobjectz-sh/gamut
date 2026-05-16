# motion.md spec — v1 (alpha)

A `MOTION.md` file is a UTF-8 markdown document with a YAML front matter block. It describes the motion, voice, pacing, and compositional identity of a video project so humans and agents can both read it.

## Foundations

`MOTION.md` is **not** a self-contained design system. It layers on top of two universal foundations that ship with HyperFrames:

- **`motion-principles.md`** — pedagogy: how to think about motion. Easing as emotion, speed as weight, build/breathe/resolve, anti-patterns to question. Read by the agent on every session, regardless of project. *Not* migrated into MOTION.md.
- **`visual-styles.md`** — a library of named identities (Swiss Pulse, Velvet Standard, Deconstructed, Maximalist Type, Data Drift, Soft Signal, Folk Frequency, Shadow Cut). Each is a complete thumbnail (palette, typography, motion signature, GSAP eases, transition shader, anti-patterns).

A `MOTION.md` file is the *diff* between a project's identity and its named foundation. Reference a foundation via `style.named:` and override only what makes this project different.

## File format

```
---
<YAML front matter — machine-readable tokens>
---

# <freeform title>

## <canonical section>
<rationale, examples, anti-patterns, do's and don'ts>

## <next canonical section>
...
```

The front matter is a YAML mapping. The body is GitHub-flavored markdown organized into `##` sections.

## Required fields

- `version: 1`
- `name: <string>` — human label for the file

`feel` is strongly encouraged but not required: a one-sentence answer to *"what should the viewer FEEL?"* Drives most downstream agent decisions.

Everything else is optional. Unknown fields are preserved (not errored) for forward compatibility.

## Front-matter token groups

| Group | Purpose |
|---|---|
| `extends` | Path to another MOTION.md to inherit from. Relative path or `~/.colorwave/...`. |
| `inherits` | Boolean. Default `true`. `false` opts out of the broader cascade. |
| `feel` | Single sentence: what should the viewer FEEL? |
| `anti_patterns` | Array of "lazy defaults" the agent should question. Inherited from foundations; projects add specifics. |
| `palette` | Color tokens by role (page, surface, fg, accent, …). |
| `typography` | Font stacks and roles (`title`, `lower_third`, `caption`, `credit`). |
| `pacing` | `default: slow\|medium\|fast\|veryfast`, `cut_cadence_ms`, `rhythm`. |
| `motion` | GSAP-aligned: `eases`, `durations`, `rules`. |
| `style` | `named:` references a `visual-styles.md` entry; `inline:` expands a custom one. |
| `voiceover` | `voice_id`, `speed`, `persona`, `pause_convention`. |
| `captions` | `word_grouping`, `position`, `halo`, `contrast`. |
| `audio` | *Advanced.* `vo_lufs`, `music_duck_db`, `music_bpm`. |
| `composition` | `aspect_ratios`, `stage_prefs`, `headroom`, `focal_points_min`, `layers_min`, `anchor_strategy`. |
| `transitions` | `default` plus per-scene `overrides`. |
| `overlays` | `halo_default`, `panel_default`. |
| `generation` | ColorWave AI defaults: `default_mode`, `default_kind`, `identity_refs`. |
| `x-<tool>` | Extension namespace. Free-form. Tools must preserve. |

Detailed types are in `schema.json`.

## Body sections (canonical order)

Sections are conventional, not normative. Any present must appear in this order. Custom sections are allowed and preserved.

1. Overview
2. Anti-Patterns *(lazy defaults to question — usually inherited from foundation)*
3. Pacing & Rhythm
4. Voiceover & Script
5. Typography & Captions
6. Color & Palette
7. Composition & Framing
8. Motion Principles *(project-specific overrides of universal pedagogy)*
9. Audio & Sound Design
10. Transitions
11. Overlays & Halos
12. Generation Style
13. Do's and Don'ts *(project-specific rules)*

`Anti-Patterns` and `Do's and Don'ts` are intentionally separate. The first lists *AI design tells* the agent should self-monitor for (gradient text, centered-and-floating, identical card grids); the second lists *this project's* rules (don't use the cyan accent on body text, don't push pacing past `fast` for the hero).

## Cascade

When an agent resolves the active MOTION.md for a composition, it merges in this order, narrower scopes last:

1. **User** — `~/.colorwave/MOTION.md`
2. **Project** — nearest `MOTION.md` walking up from the composition file
3. **Composition** — `<composition-dir>/MOTION.md`, or front matter inside the composition itself

For each level loaded, if `extends:` is set, that file loads first and merges *under* the level. The cascade stops above any level that sets `inherits: false`.

### Merge semantics

- **Objects** — deep merge. Narrower keys override; siblings are preserved.
- **Arrays** — replace by default. Prefix the key with `+` to append: `+anti_patterns: ["..."]` adds to the parent list rather than replacing it.
- **Scalars** — replace.
- **`null`** at a narrower scope clears the field.

## Extensibility

- Unknown top-level keys are preserved.
- Unknown keys inside known groups are preserved.
- Unknown sections are preserved.
- Tool-specific extensions live under `x-<tool>` (e.g. `x-colorwave:`, `x-stitch:`).

## Discovery

Agents look for these paths in order:

- `<composition-dir>/MOTION.md`
- Front matter inside the composition's HTML, in a `<script type="application/yaml" id="motion">` block
- `<project-root>/MOTION.md`
- `~/.colorwave/MOTION.md`

A project root is identified by a `colorwave.toml` file at or above the composition. (`package.json` is *not* used as a marker — colorwave projects may live inside larger npm/pnpm workspaces.)

## Validation

`schema.json` is permissive (`additionalProperties: true`). A file is invalid only if `version` or `name` is missing, or if a known field has the wrong type. Validators MUST warn on unknown fields rather than error. Lint may also warn on **drift** — a `style.named` value contradicted by overrides (e.g., `style.named: swiss_pulse` with `motion.eases.primary: sine.inOut`, which is a Velvet Standard ease).

## Versioning

`version: 1` is alpha. Breaking changes will bump the major version. Files without `version` are assumed v1.
