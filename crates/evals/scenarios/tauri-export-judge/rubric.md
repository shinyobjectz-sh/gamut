# Rubric — tauri-export-judge (generic)

You are reviewing a video file exported from the colorwave Tauri
app's production renderer (WebCodecs + webm-muxer). The composition
content is open-ended — the user picked it. Your job is to verify
the export is a *valid, watchable rendition*, not to grade specific
content.

For content-specific quality checks, duplicate this scenario and
write a tighter rubric.

## Must (gates `pass`)

- The video is at least 1 second long and at most 5 minutes long.
  (Sanity bounds — outside this band the export is almost certainly
  broken.)
- The video has a stable framerate. No long stretches of frozen or
  duplicated frames unless the composition explicitly holds on a
  still scene.
- The video has visible content for the entire duration. No
  fully-black or fully-blank stretches longer than 1 second unless
  the composition explicitly fades.
- The video plays without visible artefacts: no half-rendered
  frames, no obvious encoder corruption, no torn motion.

## Ideally (raises `score`)

- Audio is present and time-aligned with visuals (if the
  composition includes audio).
- Text content is legible at full resolution: contrast ≥ ~4.5:1,
  font size ≥ 4% of frame height for body text, no clipping.
- Motion is smooth — no jank at scene transitions, no obvious
  frame drops.
- Color reproduction is plausible: no posterisation, no clipped
  highlights / shadows, no green-tint or magenta-tint encoder bugs.

## Failure modes the judge should call out specifically

- The video is a single colour for its entire duration (likely a
  capture failure or empty composition).
- The video is shorter than 1 second (probably a timing /
  duration-detection bug).
- The video is much longer than the composition's expected duration
  (the renderer's seek-and-settle didn't terminate).
- Half-rendered frames at scene boundaries (renderViaWebCodecs
  flushed before the frame finished compositing).
- Audio is present but desynced from video (drift accumulating
  across the duration).

## Output

Per the framing prompt, respond with **only** the JSON verdict:

```
{ "pass": <bool>, "score": <0..1>, "rationale": "<specifics>" }
```

The rationale must cite specific timestamps and observations
(framerate estimates, contrast issues, artefact descriptions). For
generic exports it's fine to grade based on overall stability and
fidelity.
