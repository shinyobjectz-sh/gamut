# vsl-placement-choice

Pipeline eval for VSL-informed caption and product-overlay placement.

The fixture starts with a 16:9 frame and projects placements into 9:16. Without
VSL subject understanding, the multi-AR projection assumes a centered subject.
With VSL, the same caption and overlay placements use a right-side subject
observation, producing subject-relative vertical placements instead of generic
center-relative ones.

This passes only when both caption and overlay placements move materially after
VSL subject understanding is supplied.
