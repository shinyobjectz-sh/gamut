---
name: motion-md
description: Draft, refine, and resolve MOTION.md files — the video design substrate for ColorWave projects. Use when the user asks to "create a motion.md", "set up the project's video style", "what's our voice/palette/pacing", or when the user describes a motion/voice/style preference that should outlive the current conversation. Also use when the editor agent needs to load motion configuration before generating compositions.
---

# motion-md skill

A `MOTION.md` file is the substrate ColorWave's agent uses to make consistent video decisions across a project. This skill teaches you to:

1. Draft a new `MOTION.md` from scratch (opinionated or minimal mode).
2. Refine an existing one as the user makes choices.
3. Resolve the cascade (user → project → composition) on load.

See `../SPEC.md` for the file format and `../schema.json` for the front-matter schema.

## Foundations (read first)

`MOTION.md` is **not** the whole design system — it's a project-specific diff. The substrate also includes:

- **`motion-principles.md`** (in the HyperFrames skill) — universal pedagogy. Easing as emotion, speed as weight, build/breathe/resolve, asymmetry, anchoring, layer minimums. Always loaded by the agent. Don't migrate this content into MOTION.md.
- **`visual-styles.md`** (in the HyperFrames skill) — eight named identities (Swiss Pulse, Velvet Standard, Deconstructed, Maximalist Type, Data Drift, Soft Signal, Folk Frequency, Shadow Cut). Each ships a full thumbnail. A project usually picks one as its foundation via `style.named:` and overrides only what differs.

When you draft a MOTION.md, your job is to capture **what makes this project not-just-the-foundation** — the surprises, the local rules, the project anti-patterns.

## When to draft

Trigger drafting if any of these are true:

- The user explicitly asks ("create a motion.md", "set up the style").
- The project has no `MOTION.md` and the user is starting their first composition.
- The user describes a style, voice, or pacing preference in conversation that is not captured anywhere.

Never draft silently. Always confirm scope (user / project / composition) and starter mode (opinionated / minimal) with one short question.

## Starter modes

### Opinionated (fast path)

Pre-fill a *minimal* set of ColorWave defaults — enough for the agent to start working, not so much that you commit the user to choices they didn't make. Audio levels, exact ms durations, and per-scene transition overrides are absent on purpose.

```yaml
version: 1
name: <project-name>
feel: "<single sentence — what should the viewer feel?>"
style:
  named: velvet_standard       # references visual-styles.md
palette:
  page:    "#131316"
  fg:      "#fafafa"
  accent:  "#d4d4d8"
pacing:
  default: medium
voiceover:
  voice_id: af_bella
  persona:  "<3-5 word tone>"
composition:
  aspect_ratios: ["9:16", "16:9", "1:1"]
  focal_points_min: 2
  layers_min: 3
  anchor_strategy: edges
anti_patterns:
  - "gradient text on hero copy"
  - "cyan-on-dark or purple-to-blue gradients"
  - "centered-and-floating layouts (anchor to edges instead)"
  - "identical card grids"
  - "every entrance from y:30, opacity:0"
  - "starting first animation at t=0 (offset 0.1–0.3s)"
```

After writing, add a one-paragraph Overview body section, list `feel` verbatim, and stop. Tell the user what you assumed and offer to revise any group. Do not auto-fill `audio`, `motion.durations`, `transitions.overrides`, or `generation` unless the user asks.

### Minimal (interview)

Ask 3–5 questions, fill only what the user answers. Skip defaults — leave fields out, since unknown-field preservation means they can be added later.

Question script (in order; stop early if the user gives strong direction):

1. *"What should the viewer FEEL? (one line)"* → `feel`
2. *"Pick a foundation: swiss_pulse, velvet_standard, deconstructed, maximalist_type, data_drift, soft_signal, folk_frequency, shadow_cut — or describe a custom feel."* → `style.named` (or `style.inline`)
3. *"Pacing — slow, medium, fast, or very fast?"* → `pacing.default`
4. *"Voice — gender, language, persona in three words?"* → `voiceover.voice_id` + `voiceover.persona`
5. *"Three things you do NOT want this video to do?"* → `anti_patterns`

Map answers to fields. Leave the rest absent. Save and tell the user it's a stub they can grow.

## Refinement

When the user makes a choice the agent should remember (a font that worked, a transition they keep approving, a tone they reject), update the relevant field in the most-specific `MOTION.md` that exists, or propose creating one if none does.

Refinement rules:

- Always show the diff before writing.
- If the value is ColorWave-specific and not in the spec, put it under `x-colorwave:`.
- If the user contradicts a value at a broader scope, write the override at a narrower scope rather than mutating the broader file.
- If a refinement contradicts `style.named` (e.g., user picked `swiss_pulse` but keeps approving `sine.inOut`), surface the **drift**: ask whether the foundation changed, or whether this is a deliberate exception.

## Cascade resolution (read path)

Load and merge in this order, narrower last:

1. `~/.colorwave/MOTION.md` (user)
2. Walk up from the composition directory to the first `MOTION.md` (project)
3. `<composition-dir>/MOTION.md`, or front-matter inside the composition

For each level loaded, if `extends:` is set, load that file first and merge it under the level. Stop the cascade above any level that sets `inherits: false`.

Merge: deep-merge objects; replace arrays unless the key is prefixed `+` (then append); `null` clears.

## Authoring rules

Use vocabulary from the ColorWave codebase verbatim:

> Composition, Scene, Clip, Track, Transition, Block, Overlay, Caption, Voiceover, Stage, Halo, Digest, Wireframe, Timeline, Tween, Motion Intent.

Named identities (from `visual-styles.md`): `swiss_pulse`, `velvet_standard`, `deconstructed`, `maximalist_type`, `data_drift`, `soft_signal`, `folk_frequency`, `shadow_cut`, `custom`.

Named transitions: `hard_cut`, `cut_on_action`, `match_cut`, `dissolve`, `j_cut`, `l_cut`, `hold`, `whip_pan`.

Pacing presets map to cut cadence: `slow=4000`, `medium=2000`, `fast=1000`, `veryfast=500` ms.

Caption non-negotiables (do not let the user override these — they're correctness, not style):

- One caption group visible at a time.
- Hard `tl.set` exit kill at group end.
- WCAG AA contrast.

## Sharing

`MOTION.md` is plain markdown — users share by handing the file. To share a user-level config without exposing personal data, copy `~/.colorwave/MOTION.md` to a project, trim, and commit.
