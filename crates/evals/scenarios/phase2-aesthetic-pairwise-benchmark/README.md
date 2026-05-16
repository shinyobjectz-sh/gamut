# phase2-aesthetic-pairwise-benchmark

Judged Phase 2 benchmark for comparative aesthetic quality. It consumes
`corpus/phase2/aesthetic-pairs/manifest.json`, materializes A/B candidate
decision artifacts for each pair, renders a visual contact sheet, and reports
whether the Gamut candidate is expected to beat the baseline candidate.

This is the first pairwise benchmark layer. It is intentionally deterministic:
the rendered contact sheet lets the judge evaluate hierarchy, readability,
occlusion, and subject protection without relying on JSON claims alone.
