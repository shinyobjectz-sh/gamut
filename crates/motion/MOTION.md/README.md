# motion.md

A portable, agent-readable design substrate for video — analogous to Google's `DESIGN.md`, but for motion, voice, pacing, and composition instead of UI tokens.

## What it is

A `MOTION.md` file pairs YAML front matter (machine-readable tokens) with a markdown body (rationale and rules a human or agent can read). The agent driving a video editor reads it to make decisions consistent with the project's identity — without re-asking every time.

It does **not** stand alone. It layers on top of two universal foundations that ship with HyperFrames:

- `motion-principles.md` — pedagogy on how to think about motion.
- `visual-styles.md` — a library of named identities (Swiss Pulse, Velvet Standard, etc.).

A `MOTION.md` file is the *diff* between this project and its named foundation. See `SPEC.md` § Foundations.

## Cascade

Three scopes, resolved most-specific-wins:

1. **Composition** — front matter inside a single composition file, or a sibling `MOTION.md`.
2. **Project** — `MOTION.md` at the project root.
3. **User** — `~/.colorwave/MOTION.md`.

A token at a narrower scope replaces the broader one. Objects deep-merge; arrays replace by default (use `+key` to append). Set `inherits: false` to opt out of broader levels.

## Who consumes it

- The ColorWave editor agent reads it on load and refines it as the user makes choices.
- Any other tool can read the front matter — it's plain YAML — without understanding the prose.
- Users hand a `.md` to a teammate to share style.

## Quick start

Inside a ColorWave project, ask the agent: *"draft a MOTION.md for this project."*

The agent will offer two starter modes:

- **Opinionated** — pre-fills sane ColorWave defaults (dark palette, Velvet Standard motion, medium pacing). Edit what doesn't fit.
- **Minimal** — interview, asks 3–5 questions, fills only what you answer.

Either way, the file grows as you work.

## Files

- `SPEC.md` — formal spec (format, section order, cascade, extensibility).
- `schema.json` — JSON Schema for the YAML front matter.
- `NAMED_STYLES_AUDIT.md` — decision record for the eight canonical
  `style.named` foundations.
- `skill/SKILL.md` — agent skill: drafting, refining, resolving the cascade.
- `examples/` — worked examples at user, project, and composition scope, plus a minimal valid file.

## Status

`version: 1` — alpha. Schema is permissive; unknown fields are preserved for forward compatibility. Breaking changes will bump the major version.
