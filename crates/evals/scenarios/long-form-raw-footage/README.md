# Long-Form Raw Footage

This scenario proves the local Gamut pipeline can process
`~/Movies/eval-long-form.mov` without committing the 5.7 GB source file.

The run stores only source metadata, the source SHA-256, local transcript and
audio analysis artifacts, script-addressable edit decisions, deterministic patch
evidence, objective machine-checkable evidence, a cleaned 16:9 export, a 9:16
social projection, and compact judge artifacts.

Cloud transcription and cloud diarization are not allowed. Gemini may judge the
compact `judge-summary.json` artifact through the normal Vision/Benchmark layer,
but the hard pass/fail gate is deterministic: timecoded transcript presence,
silence/filler evidence, candidate takes, required edit operations, EDL validity,
cutaway addressability, and export health must all pass.
