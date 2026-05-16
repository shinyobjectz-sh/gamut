# CW XML Multi-Aspect Creative QA

Runs the same CW XML composition through the browser-headless renderer for each
aspect declared in the `.cwtest.toml` sidecar, then rolls the per-aspect CW XML
assertion reports into one matrix.

The matrix is intended for agent feedback loops: hard failures block the eval,
warning-level aesthetic issues stay visible with suggested fixes so the next CW
XML draft can adjust layout, contrast, safe area, or composition intent per
aspect.

It also writes `aspect-viewer.html`, a static local preview surface with
left/right aspect navigation and an info drawer for per-aspect render metadata,
Gamut frame digests, analysis evidence, and suggested fixes.
