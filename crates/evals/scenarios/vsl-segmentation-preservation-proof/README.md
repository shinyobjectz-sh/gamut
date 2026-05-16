# vsl-segmentation-preservation-proof

Pipeline proof for segmentation-aware subject preservation. It compares a
center-biased crop against a segmentation-informed crop that preserves a larger
share of the primary subject mask.

This scenario uses deterministic fixture-equivalent subject masks and candidate
crop windows. It proves the first implementation step before integrating local
segmentation or provider masks: candidate crops are scored by visible mask area
and the crop preserving the most primary-subject area is selected.

Runtime requirement to implement the real path: a primary-subject mask or
polygon aligned to source frames, plus crop scoring that optimizes for mask
coverage before applying aesthetic tie-breaks.
