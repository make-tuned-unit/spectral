# Conversation search on ordinary notes: result

16 December 2026. Rule:
[conversations-on-notes-prereg-2026-12-16.md](conversations-on-notes-prereg-2026-12-16.md),
written before the run. Development splits only. This is not a held-out
result.

BEIR documents were saved as notes, with no episode IDs and no times, and
asked through a plain `Brain::turn`. The default policy `v1` was compared
with `conversations-v2` on the share of each query's relevant documents
delivered within 6,000 bytes.

| Collection | Queries | v1 | conversations-v2 | Difference | 95% interval | Wins / losses / ties |
|---|---:|---:|---:|---:|---:|---:|
| SciFact (`train`) | 809 | 67.44% | 65.64% | −1.80 | −4.20 to +0.60 | 48 / 66 / 695 |
| NFCorpus (`dev`) | 324 | 7.52% | 8.58% | +1.06 | −0.09 to +2.32 | 66 / 34 / 224 |

**Decision under the rule.** Neither interval lies entirely below zero, so
conversations-v2 remains a candidate for the default on notes. It is not
confirmed. The diagnostic run with one episode per note was reserved for a
negative result and was not run. The test splits remain unused.

Described only, not part of the decision:

| | SciFact v1 | SciFact v2 | NFCorpus v1 | NFCorpus v2 |
|---|---:|---:|---:|---:|
| Share found in every delivered hit | 88.55% | 65.64% | 19.25% | 8.58% |
| nDCG@10 over delivered order | 0.5838 | 0.5809 | 0.2823 | 0.2118 |
| Median hits delivered | 40 | 5 | 40 | 5 |
| Median bytes delivered | 61,084 | 5,925 | 60,870 | 5,952 |
| Median turn, ms | 9.0 | 0.8 | 1.9 | 0.5 |

The default turn delivers 40 notes whatever their length, about ten times the
bytes here, and finds more in total because of that. Conversation search stops
at 6,000 bytes, so it delivered about five of these abstracts, and nDCG@10
counts at most those five positions. The first conversation turn built the
brain's index: 774 ms for 5,183 notes and 658 ms for 3,633. Later turns made
no saves in between, so their refreshes did almost nothing.

What this does not show: abstracts are long, uniform and saved at once, so
every note in a wing shared one episode. Notes saved over days, shorter notes
and notes mixed with conversations were not tested, and neither was answer
quality.

## Reproduction

The BEIR archives are the ones `scripts/beir_replay.py` verifies.

```bash
python3 scripts/notes_turns.py prepare --data path/to/zips --out notes
cargo run --release -p spectral --example notes_turns -- notes/scifact.json > runs/scifact.jsonl
cargo run --release -p spectral --example notes_turns -- notes/nfcorpus.json > runs/nfcorpus.jsonl
python3 scripts/notes_turns.py score --out notes --runs runs
```

Two runs of the reader delivered the same notes for every query. Turn times
vary.
