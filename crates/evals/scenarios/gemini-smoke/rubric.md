# Rubric — gemini-smoke

This is a wire-format smoke test, not a real eval. The rubric is
intentionally permissive.

## Must (gates `pass`)

- The artifact is non-empty.
- The artifact is parseable as JSON.

## Ideally (raises `score`)

- The artifact contains a `status` field whose value is a string.
- The artifact contains a `scenario` field naming the scenario.
