# Combining explicit reviews with recurring cues

**16 December 2026.** Keep [scaled reviews](SCALED_REVIEWS.md) available
as the simpler reader. Using recurring terms when the title profile
abstained recovered three net relevant sources on SciFact. On NFCorpus
the new reader recovered 15 net relevant question–source pairs, yet
average recall fell slightly. Both changes in recall are uncertain.
The combined policy is opt-in. The default search policy is unchanged.

[Decision record](internal/REVIEWED_CUES_PROTOCOL.md) ·
[Results and affected query IDs](reviewed-cues.json) ·
[Rankings, evidence and timings](assets/reviewed-cues.zip) ·
[Engine comparison](ENGINE_LIFT.md)

## How the two readers interact

Call `with_reviewed_cues(&index, &reviews, &model, k)` or
`with_prepared_reviewed_cues(&prepared, &model, k)` on the turn plan.
Use the same authorized model, review set and source scope as for
version 2. Long statements keep the TF-IDF response route. On Passage
queries a confident title profile activates version 2, including its
review support before the cutoff and title reranking. The reader
skips the extra search on that path.

When the profile abstains, explicit reviews still set the initial
order. For more than two requested results, the reader looks for
[recurring cues](RECURRING_CUES.md) in the first 100 reviewed sources.
It searches for up to 16 qualifying terms at the same clearance and
clock. A source must also match the original question. A rejection or
adverse situation outcome blocks both voting and secondary credit.
A direct hit stays eligible. Use `with_history()` and the relevant
observations to include prior outcomes.

Remove ineligible hits before assigning positions in the second list.
With zero-based positions, the two contributions are `6 / (6 + i)` and
`3 / (6 + j)`. Keep the first two reviewed positions fixed. Add scores
for shared keys, giving precedence to the earlier reviewed order on
ties. A promoted match beyond the initial cutoff retains its original
rank evidence. Treat the trace as sensitive at the source clearance.
Only delivered hits enter the `reviewed-cues-v1` receipt.

## Evaluation

We selected the rule on development data before scoring the combined
reader on test. The component scores and both collections were already
known. These are follow-up experiments with in-domain training
judgments. They do not establish a zero-shot or leaderboard result.

Title and cue counts are mutually exclusive activation counts. The
remaining questions used response search or had no qualifying cues.
The two metrics in each pair are nDCG@10 and recall@100.

| Split | Queries | Title | Cues | v2 nDCG | v2 recall | Joint nDCG | Joint recall |
|---|---:|---:|---:|---:|---:|---:|---:|
| scifact-dev | 216 | 11 | 203 | 0.7191 | 0.9583 | 0.7255 | 0.9630 |
| scifact-test | 300 | 166 | 130 | 0.8551 | 0.9703 | 0.8552 | 0.9803 |
| nfcorpus-dev | 324 | 213 | 105 | 0.3877 | 0.3547 | 0.3888 | 0.3682 |
| nfcorpus-test | 323 | 217 | 102 | 0.3979 | 0.3650 | 0.3987 | 0.3640 |

The primary measure is recall@100 against version 2. The 95% intervals
use 10,000 paired draws grouped by identical positive source sets.
The remaining comparisons are exploratory.

| Test set | Metric | Change | 95% interval | Wins | Ties | Losses |
|---|---|---:|---:|---:|---:|---:|
| SciFact | recall@100 | +0.01000 | −0.00337 to +0.02524 | 4 | 295 | 1 |
| NFCorpus | recall@100 | −0.00109 | −0.00869 to +0.00426 | 13 | 299 | 11 |
| SciFact | nDCG@10 | +0.00012 | −0.00422 to +0.00545 | 10 | 282 | 8 |
| NFCorpus | nDCG@10 | +0.00084 | +0.00005 to +0.00180 | 13 | 302 | 8 |

SciFact queries 1199, 1226, 1281 and 132 gained a relevant hit.
Query 502 lost its only relevant source. On the 104 queries where
no positive source had a previous positive judgment, recall rose by
0.0192 with an interval from −0.0187 to +0.0594. Across all questions
the reader found 117 of 123 unfamiliar pairs, up from 115.

NFCorpus gained 37 relevant pairs and lost 22. Each question carries
equal weight. Losing the only positive for PLAIN-1028 cost more recall
than gaining four of twelve positives for PLAIN-1940. All questions
had at least one previously relevant source. Both readers found six
of thirteen unfamiliar pairs. On neither collection did a newly
recovered relevant source reach the top ten.

## Controls

`direct` and `recurring` use no fitted reviews. The latter runs the
standalone cue reader. `v2` uses scaled reviews. `always` adds the same
filtered expansion to every Passage ranking including confident title
matches. `joint` is the live combined policy. Expanding every time
scored higher on NFCorpus test recall, reversing the development
comparison. We kept the original decision rule.

| Test set | Reader | nDCG@10 | Recall@100 | MRR@10 |
|---|---|---:|---:|---:|
| scifact | direct | 0.7122 | 0.9387 | 0.6767 |
| scifact | recurring | 0.7121 | 0.9453 | 0.6766 |
| scifact | v2 | 0.8551 | 0.9703 | 0.8391 |
| scifact | always | 0.8548 | 0.9803 | 0.8393 |
| scifact | joint | 0.8552 | 0.9803 | 0.8391 |
| nfcorpus | direct | 0.3386 | 0.2690 | 0.5487 |
| nfcorpus | recurring | 0.3421 | 0.3025 | 0.5482 |
| nfcorpus | v2 | 0.3979 | 0.3650 | 0.6024 |
| nfcorpus | always | 0.3982 | 0.3702 | 0.6005 |
| nfcorpus | joint | 0.3987 | 0.3640 | 0.6021 |

## Live verification

A [later replay](CUE_COST.md) tests selective reads and reuse of
recognition keys with this policy. The original measurements below
include the cost of fetching the full secondary list.

The SQLite replay cycled through all six orderings of three readers
per query at depth 100. All 1,869 deliveries and 183,858 saved members
matched, including identity, position, policy and unreported outcome.
The two combined readers returned identical traces. All 616 Passage
queries reused the prepared review index when supplied. The test
checks for automatic feedback and requires original rank evidence for
every delivered Passage hit.

| Test set | Reader | Median ms | p95 ms |
|---|---|---:|---:|
| SciFact | Prepared v2 | 3.202 | 9.301 |
| SciFact | Fresh joint | 13.200 | 21.175 |
| SciFact | Prepared joint | 5.293 | 11.781 |
| NFCorpus | Prepared v2 | 3.911 | 12.126 |
| NFCorpus | Fresh joint | 17.279 | 28.422 |
| NFCorpus | Prepared joint | 4.991 | 12.744 |

Preparation took 13.87 ms on SciFact and 12.91 ms on NFCorpus once
per collection. Timing covers delivery and excludes the subsequent
ledger check. We used the offline nine-crate workspace at release
optimization level 2 with 16 codegen units and LTO disabled. Other
work ran concurrently. These are single-run timings.

## Reproduction

Run `python3 -B scripts/test_reviewed_cues.py` to rebuild the saved
tables. The [checker](../scripts/reviewed_cues.py) verifies the prior
controls, vote arithmetic, available original ranks and scores,
eligibility filtering, activation, fusion and live deliveries.
Rechecking terms against text and proving every match outside the
saved prefixes requires the full replay. NIST trec_eval 9.0.8 checked
60 metric means across four splits and five readers.

For a fresh run, use the pinned [collection archives](ASSOCIATION_SEARCH.md#verification)
and the earlier control archives in `docs/assets`. Timing samples and
archive hashes will vary across live runs.

```sh
set -e
cargo build --locked --release --no-default-features -p spectral \
  --example association_replay --example title_replay --example response_replay
d="$(mktemp -d)"
python3 -B scripts/title_run.py --stage cues --data bench-output \
  --bin "${CARGO_TARGET_DIR:-target}/release/examples" \
  --previous docs/association-search.json --out "$d/runs"
python3 -B scripts/reviewed_cues.py --runs "$d/runs" --data bench-output \
  --assets docs/assets --trec-eval /path/to/trec_eval --out "$d/report"
```
