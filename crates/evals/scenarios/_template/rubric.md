# Rubric — copy and edit for L3 scenarios

This is a starter rubric. Delete this file from your scenario if
you don't want a vision judge to run.

A good rubric:

- States **exactly** what passes and what fails. The judge is
  asked yes/no, not "is this good." Vague rubrics produce vague
  verdicts.
- References **what to look at**: which seconds of the video, which
  region of the frame, which subject, which transition.
- Has a small number of "must" items (gate `pass`) and any number
  of "ideally" items (only affect `score`).
- Is testable from the artifact alone — does not require knowing
  the user's brief, brand kit, or intent unless those are also fed
  to the judge as part of the prompt.

## Example: caption-above-subject rubric

### Must (every one of these must hold for `pass: true`)

- A caption is visible at every frame between 0:00 and 0:08.
- The caption is positioned in the upper third of the frame, never
  overlapping the subject's face.
- The caption is fully readable: contrast of at least ~4.5:1
  against its background, and font size at least 4% of frame
  height.
- The caption text matches the audio narration. Substantive
  paraphrase (>2 word substitutions) is a fail; minor punctuation
  drift is fine.

### Ideally (raises `score`; does not gate `pass`)

- The caption fades in over the first 200ms instead of popping in.
- The caption tracks the subject if the subject moves, rather than
  staying fixed.
- The caption respects the brand kit's colors (the brand kit is
  baked into the rendered output; the judge can verify by reading
  hex from the rendered pixels).

### Failure modes the judge should call out specifically

- Caption obscures the subject's eyes/mouth.
- Caption clips off-screen.
- Caption text is unreadable at any frame (motion blur, poor
  contrast, too small).
- Caption text differs from audio in a way that changes meaning.
