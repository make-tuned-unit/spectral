# Scaling review support before selecting titles

16 December 2026. Freeze before scoring this policy on either test set.
Both test collections and their results for previous methods are familiar.
Keep the [earlier splits, profiles, routes and judgments](TITLE_REVIEW_PROTOCOL.md).
Use only the original recognition profile for the primary comparison.

## Reason and development

When an earlier question has strong supporting evidence but the source
itself barely matches today's words, scaling every bonus by the local
Passage score can leave it far below the title shortlist. Compare
source support at the scale of the best Passage match. Preserve the
need for a direct match, current visibility, exact source version, live
situation check and a confident suggestion. A title alone cannot
introduce an unrelated document.

Development probes varied the scale of review support, powers of cosine,
minimum similarity, maximum depth and combining question similarity with
the existing profile confidence. Probes reused the old title votes where
available, so they could not estimate title matches on new candidates.
Increasing every bonus unconditionally hurt the SciFact development
questions with unfamiliar sources. Keep the existing confidence gate and
coefficients. Recompute title votes after selecting candidates for all
reported splits.

## Decision

On an active Passage query let M be the largest score over **all**
direct matches. For each match let p be its direct score and r its
ordinary guarded review score. Let b be the sum of squared similarities
from the same at most two supporting questions. For a rejected or
contested source use b = 0, r = p and no title bonus.

1. Before truncation, rank by r + 2 s M b, where s is the profile's
   best question similarity. Break ties by key. Keep the original
   requirement of at least one voted term and s at least 0.375.
2. For the first 100 only add 0.5 s M f, where f is the fraction of
   title votes matched. Break ties in the preceding order.
3. Inactive queries retain the original route. For requests above 100,
   retain the order from step 1 beyond the first 100.

Compare with title reviews v1 on each collection using paired change in
recall@100 as the primary outcome. Report nDCG@10 and MRR@10, losses
as well as gains, repeated questions, queries with no previously relevant
source, and sources beyond the old top 100. Compare with direct search,
the two-lookup method and routed reviews. Isolate the effect of selecting
deeper candidates by applying the new formula only to the old shortlist.
Remove the final title vote separately. Keep the same grouped 10,000-draw
intervals. Publish mixed or negative results and leave v1 available.
Verify the rankings against live SQLite delivery and NIST trec_eval.
