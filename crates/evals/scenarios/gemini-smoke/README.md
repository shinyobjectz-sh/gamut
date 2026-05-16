# gemini-smoke — Phase 2 wire-format smoke test

Smallest possible scenario that proves the Gemini judge wiring works
end to end: pipeline produces a placeholder JSON, judge sends it to
Gemini with a trivial rubric, returns a verdict.

This is **not** a real eval. It exists only to prove the HTTP wire
format, base64 encoding, JSON-mode response parsing, and cache file
plumbing. Phase 3 lands the first real scenario.

Pass criteria: Gemini returns a valid `{pass, score, rationale}` JSON
object. The rubric is intentionally permissive so any non-empty
artifact passes.

When this scenario starts failing legitimately:

- Gemini API contract changes (response shape, auth, model name).
- Phase 3 lands and the placeholder.json artifact path goes away.
  At that point delete this scenario; the real ones supersede it.
