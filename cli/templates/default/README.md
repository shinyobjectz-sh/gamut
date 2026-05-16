# __NAME__

A gamut composition. Open `gamut.html` in any modern browser, or run `gamut preview gamut.html` for a dev server with reloads.

## Structure

- `gamut.html` — the composition: `<gm-doc>` with the timeline, tracks, and inline `<gm-scene>` content.
- `styles.css` — visual identity (palette, typography). You own this — the runtime reads no design tokens.
- `assets/` — drop video, audio, image, and transcript files here. Reference them with `<gm-asset id="..." kind="..." src="./assets/...">`.
- `scenes/` — external scene HTML files referenced via `<gm-scene src="scenes/...html" ...>`. Use this when a scene gets large; inline scenes inside `<gm-scene>...</gm-scene>` are equally valid.

## Iterate

- `gamut inspect gamut.html` — resolved timeline summary.
- `gamut lint gamut.html` — structural checks (missing fields, dangling refs, schedule overflow).
- `gamut preview gamut.html` — live preview.

Every animation lives in scene HTML. The XML carries schedule + composition only.
