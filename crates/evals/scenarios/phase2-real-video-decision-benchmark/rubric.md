# Rubric - Phase 2 Real Video Decision Benchmark

You are reviewing `real-video-decision-report.json`.

Hard requirements:

- The report samples at least three materialized real-video corpus entries.
- Every selected clip is hash-verified.
- The selected clips include real source metadata such as dimensions, duration,
  path, and tags.
- Each selected clip has Gamut planning decisions for source use, target aspect
  outputs, vertical reframe need, and required VSL checks.
- The decisions are concrete enough for a later render or edit-quality scenario
  to consume.

Score guidance:

- 0.90-1.00: all hard requirements pass with clear per-clip decisions.
- 0.70-0.89: usable but missing some coverage detail.
- 0.55-0.69: corpus is present but decisions are generic or weak.
- Below 0.55: not a meaningful real-video benchmark artifact.
