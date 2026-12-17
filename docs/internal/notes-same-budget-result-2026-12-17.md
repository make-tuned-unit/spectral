# Conversation search on notes at the default turn's budget: result

17 December 2026. Rule:
[notes-same-budget-prereg-2026-12-17.md](notes-same-budget-prereg-2026-12-17.md),
written before the run. Development splits, already used on 16 December.
This is not a held-out result.

The question was whether the 16 December gap came from the rule that orders
notes or from the 6,000-byte budget. Here conversation search had the default
turn's own budget: up to 40 notes and no byte limit (`v2-40`).

| Collection | Queries | v1 | v2-40 | Difference | 95% interval | Wins / losses / ties |
|---|---:|---:|---:|---:|---:|---:|
| SciFact (`train`) | 809 | 88.55% | 88.17% | −0.38 | −1.71 to +0.91 | 19 / 22 / 768 |
| NFCorpus (`dev`) | 324 | 19.25% | 22.41% | +3.16 | +2.08 to +4.42 | 114 / 25 / 185 |

**Decision under the rule.** Neither interval lies entirely below zero, so
the 16 December gap is not shown to come from the rule. Conversation search
with up to 40 notes and no byte limit remains a candidate for notes. It is
unconfirmed until a run on the unused test splits. On NFCorpus the whole
interval is above zero, which the rule does not count as a decision.

Both checks passed. `v1` and `v2` delivered the same notes for all 809 and
324 queries whether or not `v2-40` ran between them, and `v2-40` never
delivered more than 40 notes.

Described only, not part of the decision:

| | SciFact v1 | SciFact v2 | SciFact v2-40 | NFCorpus v1 | NFCorpus v2 | NFCorpus v2-40 |
|---|---:|---:|---:|---:|---:|---:|
| Share found in every delivered hit | 88.55% | 65.64% | 88.17% | 19.25% | 8.58% | 22.41% |
| Share found within 6,000 bytes | 67.44% | 65.64% | 65.64% | 7.52% | 8.58% | 8.57% |
| nDCG@10 over delivered order | 0.5838 | 0.5809 | 0.6312 | 0.2823 | 0.2118 | 0.3006 |
| Median hits delivered | 40 | 5 | 40 | 40 | 5 | 40 |
| Median bytes delivered | 61,084 | 5,925 | 61,395 | 60,870 | 5,952 | 63,377 |
| Median turn, ms | 13.5 | 1.3 | 2.0 | 3.0 | 0.8 | 1.2 |
| Median turn, million instructions | 102.4 | 9.8 | 18.1 | 25.3 | 6.4 | 14.0 |

`v1` and `v2` gave exactly the figures of 16 December, so the changes made
since then did not move them. Turn times were measured on a busy machine;
the instruction counts come from a separate run of the same brain and
requests. In that run, building the conversation index once took 6,397
and 4,716 million instructions. The reader was run again after the change
that stopped both indexes sorting every token, again after the changes
that keep one tokenizer per thread and sort only the leading candidates, and
again after the change to a cheaper hash for word fragments: each time, all
three methods delivered the same notes for every query.

What this does not show: anything about conversations, answer quality, or
notes saved over days. A plain turn cannot tell notes from conversations, so
a default would need one budget for both. Conversation search was confirmed
on conversations at 6,000 bytes, and the default turn has never been compared
with it on conversations at 40 messages.

## Reproduction

```bash
python3 scripts/notes_turns.py prepare --data path/to/zips --out notes
cargo run --release -p spectral --example notes_turns -- notes/scifact.json same-budget > runs/scifact.jsonl
cargo run --release -p spectral --example notes_turns -- notes/nfcorpus.json same-budget > runs/nfcorpus.jsonl
python3 scripts/notes_turns.py score --out notes --runs runs --same-budget
```
