# phase2-real-video-decision-benchmark

Judged Phase 2 benchmark over the real-video generalization corpus. It consumes
`corpus/phase2/real-videos/manifest.json`, verifies materialized clip hashes,
selects representative landscape and portrait clips, and emits per-clip Gamut
planning decisions.

This is the first benchmark step after the corpus-readiness gate. It does not
render full edits yet; it proves Gamut can reason over real clip entries and
produce inspectable planning decisions before deeper render-quality scenarios.
