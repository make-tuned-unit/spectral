# Retrieving a reply to a long statement

16 December 2026. Local decision record before evaluating the new ranking
on the remaining ArguAna groups or on the two transfer collections.
Earlier results for Passage, TF-IDF, BM25 and query routing on these
test sets were known. ArguAna has no official development split.

Use the three official BEIR archives from the earlier
[document experiment](BEIR_PROTOCOL.md). Group ArguAna queries by the
ID prefix before the final hyphen. Use groups whose SHA-256 digest
starts with a byte below 64 for development, giving 396 queries in
53 groups. Evaluate on the remaining 1,010 queries in 136 groups.
Also show all 1,406 queries, explicitly including development. Preserve
all five judgments for absent documents. IDs and labels stay with the
evaluator. Give the reader only titles, bodies and query text.

**Primary comparison.** Paired change in nDCG@10 from the existing
query router on the 1,010 remaining queries. Report 95% paired bootstrap
intervals using 10,000 group resamples with replacement, weighting each
query equally. Also measure recall@100 and MRR@10. Remove self matches
after ranking and before truncating to 100 as in the original protocol.
Report SciFact and NFCorpus test results without retuning. For these two
collections group identical sets of positive documents together.

**Selection.** Development explored local and global rarity, early
occurrences, proximity, matched coverage, query and document repetition,
shorter bodies, rank decay and mixing with the original cosine score.
The router scored 0.5577. A simple rank-based score using the existing
recognition content keys reached 0.6355. Freeze this rule.

* Preserve the router for a single statement. For TF-IDF routes only,
  rerank the first 32 matches and leave the tail unchanged.
* Use zero-based ranks and first positions. Multiply 24/(24 + rank)
  by 1 + 64/(64 + document content-key count).
* Add six times a weighted overlap. Give each shared key its query
  weight 1 + ln(count) once, discounted by 64/(64 + first position)
  on each side. Divide the sum by the product of the two L2 norms of
  log-frequency vectors. Use body text only at this stage.
* Check length alone, the same rule with lowercase alphanumeric tokens,
  and recognition keys without position discounts at both weights
  two and six. Also report the three original direct scorers. Repeat
  with the document order determined by a hash of title and body.
  Dispersion across controls is descriptive. No leaderboard claim.
