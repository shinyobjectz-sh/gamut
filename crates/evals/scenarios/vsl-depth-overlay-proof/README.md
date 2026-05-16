# vsl-depth-overlay-proof

Pipeline proof for depth-aware overlay placement. It compares a text-only
lower-center product overlay against the same placement decision with a depth
signal that marks the lower-center region as near foreground and the upper-right
region as safer background.

This scenario uses deterministic fixture-equivalent depth bands and candidate
overlay rectangles. It proves the first implementation step before integrating a
local or provider depth model: candidate overlays are scored against protected
near-subject depth regions and safer background regions, then the lower-risk
candidate is selected.

Runtime requirement to implement the real path: a normalized frame-aligned
depth map, plus a scorer that compares candidate overlay rectangles against
protected near-subject depth bands.
