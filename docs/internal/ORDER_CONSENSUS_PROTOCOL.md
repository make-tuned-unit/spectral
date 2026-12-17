# A bounded review of equally strong sources

16 December 2026. Follow-up to [the five-source review](ORDER_REVIEW_PROTOCOL.md).
The earlier test scores, including their sensitivity to renaming memory
IDs, are known. This is a development decision record for another pass
over the same test population. Neither the split nor the study is blind.

Keep the bank, multiplicities, trained models, word-set gate, probe order,
zero for abstention and paired sentence-component intervals from the
earlier study. Select by fingerprint score before looking at source text.
Take 12 places. Include every source tied at the cutoff, unless that
would exceed 32 total. In that case drop the entire cutoff group. Check
rank 33 to distinguish a complete group from an incomplete one. Average
the logistic votes in sorted order, with equal weight per eligible memory.

On development, we compared widths 1–6, 8, 12, 16, 24 and 32. We tried
fractional weights for ties, uniform weights, raw margins and recognition
score weighting. Equal votes at 12 reached 0.669610 ROC AUC, versus
0.669700 with fractional votes, 0.669155 with 16 equal votes and
0.622540 with five equal votes. Prefer the simple mean at 12, near the
best development result and cheaper than larger windows.

Measure the change in all-enrolled ROC AUC from the live five-source
review. Report the five-place complete-group control, twelve-place
numbered truncation, literal and bag controls at equal depth, abstentions,
overflows, and score changes after renaming. Compare the actual scoped
brain to in-memory replay for opaque and numbered IDs. Require identical
agreement, including abstentions, and identical eligible source sets after
mapping the IDs back. Verify the ordinary verdict, conflict, evidence and
trace order against a separate ordinary scoped query. This is a retrieval
experiment. It cannot change the labeled-pair benchmark result.
