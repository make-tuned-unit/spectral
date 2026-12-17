# Conversation search on notes at the default turn's budget: decision rule

Written 2026-12-17, before any run of this comparison.

On 16 December both policies were scored within 6,000 bytes
([rule](conversations-on-notes-prereg-2026-12-16.md),
[result](conversations-on-notes-result-2026-12-16.md)). The default turn
has no byte limit, and its 40 notes held 88.55% and 19.25% of the relevant
documents, against 65.64% and 8.58% for conversation search. That gap is
why conversation search was not proposed as the default. It mixes two
things: the rule that orders notes and the budget that cuts the list. This
run separates them.

Question: given the default turn's own budget, up to 40 notes and no byte
limit, does the `conversations-v2` rule deliver less of the relevant
evidence on notes than the default `v1` turn?

Data: as on 16 December. BEIR SciFact (qrels `train`, 809 queries) and
NFCorpus (qrels `dev`, 324 queries), from the archives `scripts/beir_replay.py`
verifies. These development splits were used on 16 December, so this is not
a held-out result. The test splits stay unused.

Brain: as on 16 December. One fresh brain per collection. Every document
saved once, in sorted ID order, with `title + "\n\n" + text` and default
options: no episode ID, no time.

Methods, on the same brain, each query asked once per method in this order,
with `TurnRequest::query(text, Visibility::Private)`:

- `v1`: plain `Brain::turn` with `TurnPolicyVersion::V1`.
- `v2`: plain `Brain::turn` with `TurnPolicyVersion::ConversationsV2`, as on
  16 December (40 messages, 6,000 bytes).
- `v2-40`: the same rule through a plan,
  `prepare_turn(&request).with_conversations(&index, 40, usize::MAX)`, with
  the index from `Brain::conversation_index(Visibility::Private, &RecognitionContext::empty())`,
  made once after the saves. Up to 40 notes and no byte limit.

Primary metric: per query, the share of its relevant documents (grade > 0)
among all delivered hits. Mean over queries.

Decision: per collection, the paired difference `v2-40` minus `v1`, with a
95% percentile interval from 10,000 paired bootstrap resamples of queries,
seed 20261217.

- If either interval lies entirely below zero, conversation search orders
  notes worse than the default turn at the default's own budget. It should
  not become the default for notes, whatever the budget.
- Otherwise the 16 December gap is not shown to come from the rule.
  Conversation search with up to 40 notes and no byte limit remains a
  candidate for notes, unconfirmed until a run on the unused test splits.

Checks, which void the run if they fail:

- `v1` and `v2` deliver the same notes for every query whether or not
  `v2-40` runs between them.
- `v2-40` delivers at most 40 notes per query.

Descriptive only, not part of the decision:

- nDCG@10 over delivered order, hits and bytes delivered.
- The share within 6,000 bytes for each method, using the skip rule of
  16 December.
- CPU instructions per turn, median over queries, measured in a separate
  run of the same brain and requests on this machine.
- `v1` and `v2` against their 16 December figures. Code has changed since,
  so a difference is reported, not corrected.

What this cannot show: anything about conversations, answer quality,
or notes saved over days. A plain turn cannot tell notes from
conversations, so a default would also need a budget that suits both.
