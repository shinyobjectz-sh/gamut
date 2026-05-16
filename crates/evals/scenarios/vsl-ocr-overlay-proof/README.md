# vsl-ocr-overlay-proof

Pipeline proof for OCR-aware overlay avoidance. It compares a generic
lower-third caption placement against an OCR-informed placement that avoids
covering meaningful source-frame text.

This scenario uses deterministic fixture-equivalent OCR boxes and candidate
overlay rectangles. It proves the first implementation step before integrating
local OCR or a provider text-detection signal: candidate overlays are scored
against protected text boxes and the lowest-overlap candidate is selected.

Runtime requirement to implement the real path: recognized text with confidence
and normalized bounding rectangles, plus a placement penalty for caption or
overlay rectangles that intersect protected OCR boxes.
