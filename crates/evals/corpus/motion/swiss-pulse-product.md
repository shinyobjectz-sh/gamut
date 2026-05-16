---
version: 1
name: Swiss Pulse Product Launch
description: Headless eval fixture for checking MOTION.md cascade fields in draft observability.
feel: crisp, energetic, editorial
style:
  named: swiss_pulse
palette:
  page: "#0F172A"
  fg: "#FFFFFF"
  accent: "#22D3EE"
typography:
  title:
    family: Inter
    weight: "800"
  caption:
    family: Inter
    weight: "600"
pacing:
  default: medium
  cut_cadence_ms: 1400
motion:
  eases:
    primary: expo.out
  durations:
    title_in_ms: 420
    caption_in_ms: 240
captions:
  word_grouping: phrase
  position: lower_third
  halo:
    opacity: 0.74
composition:
  aspect_ratios: ["16x9", "9x16"]
  anchor_strategy: asymmetric
transitions:
  default: match_cut
overlays:
  halo_default: subtle
---

Use crisp Swiss editorial motion, short title hits, and phrase-level lower-third captions.
