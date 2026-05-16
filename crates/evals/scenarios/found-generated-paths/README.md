# found-generated-paths

Pipeline eval for the two footage paths the agent must keep aligned.

The found-footage path builds a draft from a concrete clip asset. The
generated-footage path builds a draft from an empty asset map plus an explicit
scene count, which exercises the generated placeholder path used before a
provider such as FAL renders bytes.

Focused single-path coverage lives in `found-footage-path` and
`generated-footage-path`; this scenario keeps the mixed-path summary
that proves both decisions stay aligned in one run.

The artifact records whether root `.env` supplied `FAL_API_KEY` so live
generated-provider tests can opt in without hardcoding secrets.
