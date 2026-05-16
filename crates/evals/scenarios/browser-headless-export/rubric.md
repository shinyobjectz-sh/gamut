# Rubric - browser-headless-export

You are reviewing a poster frame extracted from a browser-headless WebM export.
The pipeline expectations separately verify that the WebM exists, passes the
headless render report, and probes as an approximately 1-second video. Your job
is to verify that the extracted frame shows a valid, nonblank rendition.

For content-specific quality checks, duplicate this scenario and write a tighter
rubric.

## Must (gates `pass`)

- The frame is not fully black, fully blank, or a single flat color.
- The composition content is visible and framed inside the image.
- Text or graphic elements are not obviously clipped by the frame bounds.
- There are no obvious encoder/capture artifacts such as torn frames or
  half-rendered content.

## Ideally (raises `score`)

- Text content is legible at full resolution: contrast ≥ ~4.5:1,
  font size ≥ 4% of frame height for body text, no clipping.
- Color reproduction is plausible: no posterisation, no clipped
  highlights / shadows, no green-tint or magenta-tint encoder bugs.

## Failure modes the judge should call out specifically

- The video is a single colour for its entire duration (likely a
  capture failure or empty composition). In this poster-frame review,
  report that as a single-color or blank frame.
- Text or graphics are clipped.
- Half-rendered content appears in the extracted frame.

## Output

Per the framing prompt, respond with **only** the JSON verdict:

```
{ "pass": <bool>, "score": <0..1>, "rationale": "<specifics>" }
```

The rationale must cite specific visual observations from the frame. Do not
reject the artifact for being a still image; the duration/video contract is
validated by `headless-render-report.json`.
