# Rubric - Long-Form Raw Footage

You are reviewing `judge-summary.json` for a real 44m48s raw recording eval.

Hard requirements:

- Source duration is within one second of 2687.925 seconds.
- The transcript artifact has segment-level or word-level timestamps.
- Silence/air-gap analysis contains scored intervals and likely filler regions.
- The edit script has monotonic source timecodes, source-bounded non-overlapping
  keep ranges, and clear reasons for removals.
- Script patching applies at least three procedural edits and proves downstream
  timecodes/render plan changed deterministically.
- Both 16:9 and 9:16 exports exist, are nonzero, and pass ffprobe.

Score guidance:

- 0.90-1.00: strong narrative understanding, meaningful dead-air/filler cleanup,
  credible repeated-take rationale, and healthy exports.
- 0.70-0.89: technically complete with acceptable but heuristic take selection.
- 0.55-0.69: artifacts exist but edit intelligence is thin or hard to audit.
- Below 0.55: missing local analysis, invalid EDL, failed exports, or cloud
  transcription/diarization implied.
