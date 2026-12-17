# Combining current cues with prior judgments

16 December 2026. Frozen before testing this combination on either
BEIR test split. Both collections and the standalone performance of the
two component readers are known. This is a follow-up on familiar data.

## Development choice

We tried both the direct and reviewed lists as the source of recurring
terms, secondary weights from 0.125 to 0.75, protecting two or ten
positions, searching every time and searching only in the absence of
confident title evidence. An initial replay used the stored orders.
A second probe restricted the additional candidates to positive matches
for the original query. Searching when the title profile was already
confident reduced NFCorpus development recall relative to expanding
only when it abstained. Use the reviewed list, the existing two protected
positions and the existing weight of 0.5. This traded a little NFCorpus
development recall for better SciFact nDCG and the same fusion rule as
the standalone reader.

## Rule

Keep [version 2](TITLE_REVIEW_V2_PROTOCOL.md) for all queries that
activate the title profile. Keep response search on TF-IDF queries.
For all remaining Passage queries, apply ordinary explicit reviews.
For requests above two hits, use the first 100 reviewed results as
the input to [recurring cues](RECURRING_CUES_PROTOCOL.md). Search at
the same scope and clock for the strongest 16 qualifying terms.
Allow a result of this second lookup to contribute only if it also
matched the original question and passed its review and situation
checks. A rejected or contested source keeps its direct match but
cannot vote or receive secondary credit. Remove ineligible secondary
hits before assigning secondary positions.

Compare the final reader against scaled title reviews on the same
splits with the same fitted profiles and explicit judgments. The primary
outcome is change in recall@100 for each collection. Also report nDCG@10,
MRR@10, gains and losses, no previous positive source, and comparisons
with direct response search, recurring cues alone and always using
recurring terms after the reviewed ranking. Use the same 10,000 paired
draws grouped by positive source set, full-depth live receipts and
NIST trec_eval. Check active and inactive decisions independently.
Changes on the test sets will not determine a new threshold.
