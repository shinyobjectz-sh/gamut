# Rubric - Phase 2 Real Video Generalization

Judge the gate report. Pass only if the report shows the real-video corpus is
present, varied, hash-pinned, and large enough to support a benchmark claim.
Manifest entries may point at an existing local artifact cache instead of
duplicating large videos, but the report must show the referenced clips are
materialized and hash-verified for the eval runner.

Score guidance:

- 0.90-1.00: corpus exists with metadata and enough variety for real benchmarking.
- 0.70-0.89: corpus exists but has coverage or metadata gaps.
- 0.55-0.69: partial setup only.
- Below 0.55: no usable real-video corpus.
