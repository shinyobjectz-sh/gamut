# Gamut

Gamut is ColorWave's unified video intelligence package. It is the one
surface for CW XML parsing/validation/compilation, composition analysis,
draft planning, motion guidance, VSL understanding, generation policy, and
evals.

Development is governed by outcome-first empirical evaluation: changes should
prove they improve the edit outcome through tests, scenarios, artifacts, or
benchmarks. See:

- `docs/gamut-eval-doctrine.md`
- `docs/gamut-roadmap.md`

The nested crates under `crates/` are implementation boundaries, not
product packages:

- `compose/` deterministic digest, placement, review, and test logic
- `cw-xml/` canonical XML authoring language, diagnostics, frame timeline, and
  backend-neutral Colorwave timeline compiler
- `draft/` draft planning, wireframes, provider policy, and receipts
- `motion/` MOTION.md parsing, cascade resolution, and agent defaults
- `vsl/` native video understanding and ML extraction runtime
- `evals/` Gamut scenario runner and artifact/judge harness

App, MCP, and eval code should depend on `gamut` unless they are testing
one of those lower-level boundaries directly.
