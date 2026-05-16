# vsl-reframe-choice

Pipeline eval for VSL-informed crop/reframe decisions. It compares the
stage-map-only crop planner against the same planner with VSL primary-subject
understanding supplied as a typed reframe subject.

The fixture models an ambiguous 16:9 frame where stage data alone keeps a 9:16
crop centered. VSL identifies the real subject on the right side, so the
VSL-aware crop shifts right and preserves the subject.

This passes only when the VSL-aware path changes the crop and records the VSL
subject observation that drove the decision.
