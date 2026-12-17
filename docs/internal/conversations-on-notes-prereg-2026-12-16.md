# Conversation search on ordinary notes: decision rule

Written 2026-12-16, before the plain-turn policy existed and before any run.

Question: through plain `Brain::turn`, does `conversations-v2` deliver less
relevant evidence than the default `v1` on notes that are not conversations?

Data: BEIR SciFact (qrels `train`, 809 queries) and NFCorpus (qrels `dev`,
324 queries). Development splits only. The test splits stay unused, so they
can confirm a later decision. Archives checked by the SHA-256 values in
`scripts/beir_replay.py`.

Brain: one fresh brain per collection. Every document saved once, in sorted
ID order, with `Brain::remember(id, title + "\n\n" + text)` and default
options: no episode ID, no time. Turns use `Visibility::Private`, a query
and no observations.

Methods: plain `Brain::turn` with `TurnPolicyVersion::V1`, and with
`TurnPolicyVersion::ConversationsV2` (40 messages, 6,000 bytes).

Primary metric: per query, the share of its relevant documents (grade > 0)
among delivered hits that fit in 6,000 bytes. Walk the hits in delivered
order. A hit costs its UTF-8 length plus one byte. Skip a hit that does not
fit and continue, stopping at 40 hits: the rule conversation search uses
itself. Mean over queries.

Decision: per collection, the paired difference conversations-v2 minus v1,
with a 95% percentile interval from 10,000 paired bootstrap resamples of
queries, seed 20261216.

- If either interval lies entirely below zero, conversations-v2 should not
  become the default for notes.
- Otherwise it remains a candidate, unconfirmed until a run on the unused
  test splits.

Descriptive only: the metric over every delivered hit without the budget,
nDCG@10 over delivered order, hits and bytes delivered, median turn time.

Diagnostic only, if the primary result is negative: the same run with each
note saved under its own episode ID, to see whether one burst of notes being
treated as one conversation is the cause.

This file is the rule as written, apart from its title and the path of
`beir_replay.py`. The result is in
[conversations-on-notes-result-2026-12-16.md](conversations-on-notes-result-2026-12-16.md).
