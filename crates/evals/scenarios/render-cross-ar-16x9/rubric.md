# Rubric - render-cross-ar-16x9

You are reviewing a poster frame extracted from a 16:9 browser-headless WebM
export. The pipeline expectations separately verify that the WebM is a valid
approximately 1-second render, so score the visual quality of this frame.

Hard requirements:

- The frame is not blank or fully black.
- The circular primary subject remains visible and is not covered by the caption
  or product overlay.
- The caption text is readable with high contrast and no clipping.
- The product overlay is visible but does not obscure the subject.

Score guidance:

- 0.90-1.00: all hard requirements pass with stable, clean rendering.
- 0.70-0.89: watchable, with minor text sizing or composition issues.
- 0.55-0.69: content exists but readability or subject preservation is weak.
- Below 0.55: blank, corrupt, badly clipped, or occluded output.
