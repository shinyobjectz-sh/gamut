---
version: 1
name: Lumen Q4 launch
description: Hero film + 3 social cutdowns for the Q4 product reveal.
extends: ~/.colorwave/MOTION.md
feel: "Sharp, confident product film. Restraint over motion."
anti_patterns:
  - "gradient text on hero copy"
  - "centered-and-floating layouts (anchor to edges)"
  - "cyan accent on body text"
  - "more than 2 named transitions per cutdown"
palette:
  page:       "#0a0a0c"
  surface:    "#16161a"
  accent:     "#7df9ff"
  accent_fg:  "#0a0a0c"
typography:
  title:        { font: "Söhne",      size: 84, weight: 700, tracking: -0.02 }
  lower_third:  { font: "Söhne Mono", size: 22, weight: 500 }
  caption:      { font: "Söhne",      size: 36, weight: 600 }
pacing:
  default: fast
  cut_cadence_ms: 1200
  rhythm: build_breathe_resolve
motion:
  eases:
    primary: expo.out
    settle:  sine.inOut
    accent:  back.out(1.7)
  durations: { micro: 180, beat: 400, scene: 3200 }
  rules:
    stagger_total_max_ms: 400
    asymmetry: entrances_longer_than_exits
    speed_variance: 4x
style:
  named: swiss_pulse
voiceover:
  voice_id: am_michael
  speed: 1.05
  persona: "confident, dry, never salesy"
captions:
  word_grouping: "2-3"
  position: bottom
  halo: { blur_radius_px: 24, opacity: 0.6, color: [0,0,0], inset: -8 }
  contrast: WCAG_AA
audio:
  vo_lufs: -16
  music_duck_db: -12
  music_bpm: 124
composition:
  aspect_ratios: ["9:16", "16:9", "1:1"]
  stage_prefs:
    subject: { x: center, y: middle }
  headroom: 0.08
  focal_points_min: 2
  layers_min: 3
  anchor_strategy: edges
transitions:
  default: hard_cut
  overrides:
    intro_to_act_one:    dissolve
    act_three_to_outro:  whip_pan
overlays:
  halo_default:  { blur_radius_px: 24, opacity: 0.6, color: [0,0,0], inset: -8 }
  panel_default: { color: [22,22,26], opacity: 0.92, padding_px: 18, corner_radius_px: 12 }
generation:
  default_mode: HTML
  default_kind: TitleCard
  identity_refs:
    - { id: "host", description: "host on-camera, neutral grey backdrop" }
x-colorwave:
  reframe:
    subject_lock: head_and_shoulders
---

# Lumen Q4 launch — motion identity

## Overview
Sharp, confident product film. Fast cuts on a tight beat grid, restrained
palette with a single cyan accent, dry confident VO. Hero film 60s; three
:15 social cutdowns share the same identity but override
`pacing.default: veryfast` at composition level.

## Pacing & Rhythm
1.2s cuts on the beat. Open with a 3-shot build over the first beat,
breathe across the middle, resolve hard on the product mark.

## Voiceover & Script
Lines under 12 words. No exclamations. Pause for at least 150ms after
the brand name on every utterance.

## Color & Palette
Single accent (`#7df9ff`). Reserve it for: highlight word in caption,
focus stroke on UI, the product mark. Never on body text.

## Motion Principles
`expo.out` for entrances. `sine.inOut` for ambient breathing.
`back.out(1.7)` only for the product mark — never on UI.

## Transitions
Hard cuts as default. Two scripted exceptions live in
`transitions.overrides` — do not add more without producer review.

## Do's and Don'ts
- Don't mix Söhne with system fonts mid-composition.
- Don't push pacing past `fast` for the hero — that's reserved for cutdowns.
- Don't use the cyan accent on body text. Ever.
