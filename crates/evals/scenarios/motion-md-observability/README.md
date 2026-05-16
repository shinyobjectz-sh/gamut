# motion-md-observability

This headless scenario validates that the eval pipeline can ingest a real
`MOTION.md` fixture, build a draft from corpus inputs, and emit an observability
artifact describing how the draft handled motion, transitions, captions,
overlays, and design guidance.

It exists because the Tauri/WebCodecs path is not always available in agent
containers, but we still need real data about what the draft pipeline is doing
before pixels are rendered.

A legitimate failure means either the motion fixture no longer parses, the draft
pipeline stopped landing observability artifacts, or the observability schema was
changed without updating the expectations.
