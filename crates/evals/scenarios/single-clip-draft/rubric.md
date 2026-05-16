# Rubric — single-clip-draft (rendered video)

You are reviewing `render.mp4`, a fast-check render of a 3-scene
draft for a 30-second YouTube product highlight reel. The render
is intentionally minimalist — it's the *wireframe* output (geometry
only, no real video assets) plus an eval-only **scene marker**
overlay so scene transitions are visible.

## How to read the marker

Every scene gets a colored badge in the upper-right corner and a
horizontal progress bar along the bottom edge. Both rotate hue
between scenes, and the progress bar grows in width across scenes
1 → 3. Use them to tell scenes apart and to time how long each
scene stays on screen.

## Must (gates `pass`)

- The video duration is between 28 and 32 seconds. (Brief target
  30s; ffmpeg cfr rounding allows ±1.5s drift.)
- Exactly **three** distinct scene marker badges are visible across
  the duration — i.e. the video shows three scenes, not two and
  not four. Use the badge color rotation as the signal.
- The progress bar reaches full width by the end of the video.
  (Confirms scene-03 actually plays out.)
- Scene durations are visibly **uneven** — the middle scene is
  noticeably longer than the first and last. (Confirms the
  role-weighted pacing is engaged. A perfectly equal 10/10/10 split
  is a regression.)
- Frame content within a scene is stable — no flicker, glitches, or
  partial frames.

## Ideally (raises `score`)

- Scene durations follow the role-weighted heuristic precisely:
  intro ≈ 9s, body ≈ 13s, cta ≈ 8s. The cta is the *shortest*
  segment (the ask shouldn't linger). intro is *slightly longer*
  than cta. body is clearly the longest. Tolerances ±1s per scene.
- The progress bar's width at the start of each scene is roughly
  proportional to its weighted offset — scene-01 starts at ~0%,
  scene-02 at ~30%, scene-03 at ~73%. (Confirms scene order is
  correct AND that role-weighted pacing landed.)

## Failure modes the judge should call out specifically

- Video is much shorter than 28s or longer than 32s.
- Only one or two distinct badge colors visible across the full
  duration (scenes are missing or merged).
- All three scenes have the same duration (the laziest possible
  pacing — regression to the pre-fix builder).
- The progress bar doesn't grow monotonically across scenes (scene
  ordering is broken).
- Frame content corrupts mid-scene (rasterisation or ffmpeg pipeline
  failure).

## Output

Per the framing prompt, respond with **only** the JSON verdict:

```
{ "pass": <bool>, "score": <0..1>, "rationale": "<specifics>" }
```

The rationale must cite specific timestamps and observed badge
colors / progress-bar fractions ("at 0:09 the badge color changes
from red to orange and the bar fills to ~33%").
