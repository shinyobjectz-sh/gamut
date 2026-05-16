# `_template` — copy this to start a new scenario

A scenario is one named flow with a single yes/no answer: **"did this
work the way it should?"**

## Naming

Use a short kebab-case id that names the *expectation*, not the
implementation. Good: `caption-above-subject`, `match-cut-on-action`,
`fal-kling-30s-render`. Bad: `test-1`, `compose-draft-build-test`.

## Required files

- **`README.md`** — this file. State (a) what scenario validates,
  (b) why it exists (regression? new feature? coverage gap?),
  (c) what would cause it to start failing legitimately.
- **`inputs.toml`** — corpus refs + scenario-specific args.
- **`expectations.toml`** — L1/L2 assertions.

## Optional files

- **`rubric.md`** — L3 natural-language pass criteria. Add this
  whenever the scenario produces a video / image / frame and you
  want the judge to verify quality, not just shape.
- **`golden/`** — last-known-good outputs. LFS or gitignored.
  Pinned at the commit they were produced; update the pin in the
  same PR that intentionally changes output.

## Workflow

1. Copy `_template/` to `<your-id>/`.
2. Edit `README.md`. State the expectation in one sentence.
3. Fill `inputs.toml`. Reference existing corpus items by id.
4. Fill `expectations.toml`. Start with `artifacts =` for Pipeline,
   add string predicates for what should / shouldn't appear in the
   produced JSON / text artifacts.
5. (L3 only) Write `rubric.md`. Be specific about what passes —
   "caption is fully readable for at least 90% of its on-screen
   duration", not "caption looks good."
6. Run: `doppler run -- cargo run -p colorwave-evals -- run --only <id>`
7. Inspect output under `runs/<timestamp>/<id>/`. Iterate.
8. When happy, commit the scenario folder. If it produced a golden,
   commit that with a message stating what intentional change it
   reflects.

## Layering hint

Pick the lowest layer that proves the expectation:

- Just want to know a command exists and accepts the right shape?
  **Surface.** No `artifacts =`, no `rubric.md`.
- Want to know a multi-step flow lands the right JSON / file?
  **Pipeline.** Add `artifacts = [...]` and string predicates.
- Want to know the rendered output is *good*?
  **Vision.** Add `rubric.md` describing what good looks like.

Higher layers are slower, more expensive (vision judge calls cost
money), and noisier. Don't reach for vision when surface would do.
