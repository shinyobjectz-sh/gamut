# vsl-review-measurement

Pipeline eval for VSL-informed review and measurement.

The fixture compares a digest-only review against the same review after VSL
primary-subject confidence and bbox area have been folded into the digest used
by an agent-authored subject-prominence check.

This passes only when the digest-only review fails and the VSL-informed review
passes with the VSL subject observation recorded in the artifact.
