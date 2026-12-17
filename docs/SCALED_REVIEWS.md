# Scaling review support before choosing titles

**16 December 2026.** On the BEIR test splits, version 2 found six
additional relevant sources on SciFact. On NFCorpus it found 820 and
displaced 133, a net gain of 687 question–source pairs. Both collections
improved on recall@100 and nDCG@10. The gains came from sources with
a positive training judgment. Use this opt-in policy when a collection
has reliable, reusable reviews. For a collection without training
judgments, see [searching with recurring cues](RECURRING_CUES.md).
We also [tested both readers together](REVIEWED_CUES.md) when the
title profile abstained. The recall changes were uncertain.

[Decision record](internal/TITLE_REVIEW_V2_PROTOCOL.md) ·
[Full results](scaled-reviews.json) ·
[Rankings, review offsets and delivery checks](assets/scaled-reviews.zip) ·
[Engine comparison](ENGINE_LIFT.md)

## What changed

An earlier reviewer might recognize the source of an answer even when
today's question uses different words. In [version 1](TITLE_REVIEWS.md),
a weak word match could hold that source below the 100 candidates
eligible for title matching. Version 2 compares the strength of the
review with the **best direct match** before deciding which titles to
read. It still requires a positive direct match, a current source version
and the right clearance. No second vocabulary search is needed.

The table compares mean scores for each split. Active counts Passage
questions with a sufficiently strong title suggestion.

| Split | Questions | Active | v1 nDCG@10 | v1 recall@100 | v2 nDCG@10 | v2 recall@100 |
|---|---:|---:|---:|---:|---:|---:|
| scifact-dev | 216 | 11 | 0.7191 | 0.9583 | 0.7191 | 0.9583 |
| scifact-test | 300 | 166 | 0.8375 | 0.9503 | 0.8551 | 0.9703 |
| nfcorpus-dev | 324 | 213 | 0.3731 | 0.2814 | 0.3877 | 0.3547 |
| nfcorpus-test | 323 | 217 | 0.3851 | 0.2955 | 0.3979 | 0.3650 |

The primary comparison was recall@100 against v1. The intervals below
resample groups of queries with identical positive source sets, using
10,000 paired draws. The test collections were familiar from earlier
experiments. These are descriptive intervals for this comparison.

| Test set | Metric | Change | Paired 95% interval | Wins / ties / losses |
|---|---|---:|---:|---:|
| SciFact | recall@100 | +0.0200 | +0.0065 to +0.0374 | 6 / 294 / 0 |
| NFCorpus | recall@100 | +0.0695 | +0.0543 to +0.0859 | 127 / 182 / 14 |
| SciFact | nDCG@10 | +0.0176 | +0.0052 to +0.0327 | 9 / 291 / 0 |
| NFCorpus | nDCG@10 | +0.0128 | +0.0058 to +0.0201 | 79 / 205 / 39 |

## Where the gains stop

**Unfamiliar sources.** On 104 SciFact questions with no previously
relevant source, every recall and nDCG score tied v1. Across all
questions, 123 relevant SciFact question–source pairs involved a source
absent from the training positives. Both versions found 99 of those
pairs in the first 10 and 115 in the first 100. On NFCorpus every
question shared some relevant source with training. Of 13 pairs involving
unfamiliar sources, v1 found five at 10 and seven at 100. Version 2
found four and six. This small subset provides no evidence of better
retrieval on unfamiliar material.

**Repeated questions.** Excluding repeated question text left 298
SciFact and 319 NFCorpus questions. The recall gains were +0.0168
and +0.0667. The nDCG gains were +0.0144 and +0.0116. A new question
can still refer to a familiar source.

**New candidates.** On SciFact, all six newly retrieved relevant
sources entered the first ten. On NFCorpus, 43 relevant sources entered
the first ten from outside the old 100, across 22 questions. On 50
NFCorpus questions the new pool lost at least one relevant source.
Some questions gained and lost different sources. Net recall declined
on 14 questions.

**Published context.** [Syntriever, Table 1](https://aclanthology.org/2025.naacl-findings.136.pdf#page=7)
reports supervised nDCG@10 of 0.805 on SciFact and 0.433 on NFCorpus.
Spectral's local score was higher on SciFact and lower on NFCorpus.
Syntriever fine-tunes on synthetic data. Spectral consults explicit
training judgments at retrieval time. We did not rerun Syntriever or
submit to a leaderboard.

## Which components helped?

The direct method uses [response search](RESPONSE_SEARCH.md). Association
uses [two lookups](ASSOCIATION_SEARCH.md). Reviews adds ordinary explicit
reviews to the routed reader. The fixed control uses the new scale
within the old 100. The no_title control uses the new shortlist with
the same confidence gate and omits the final title vote.

| Test set | Method | nDCG@10 | Recall@100 | MRR@10 |
|---|---|---:|---:|---:|
| scifact | direct | 0.7122 | 0.9387 | 0.6767 |
| scifact | association | 0.8105 | 0.9697 | 0.7850 |
| scifact | reviews | 0.8068 | 0.9503 | 0.7910 |
| scifact | v1 | 0.8375 | 0.9503 | 0.8224 |
| scifact | fixed | 0.8389 | 0.9503 | 0.8241 |
| scifact | no_title | 0.8498 | 0.9703 | 0.8361 |
| scifact | v2 | 0.8551 | 0.9703 | 0.8391 |
| nfcorpus | direct | 0.3386 | 0.2690 | 0.5487 |
| nfcorpus | association | 0.3535 | 0.3201 | 0.5622 |
| nfcorpus | reviews | 0.3747 | 0.2955 | 0.5850 |
| nfcorpus | v1 | 0.3851 | 0.2955 | 0.5994 |
| nfcorpus | fixed | 0.3919 | 0.2955 | 0.6020 |
| nfcorpus | no_title | 0.3987 | 0.3650 | 0.5997 |
| nfcorpus | v2 | 0.3979 | 0.3650 | 0.6024 |

Compared with the fixed control, admitting deeper sources increased
nDCG@10 by 0.0162 on SciFact and 0.0060 on NFCorpus. The final title
vote contributed +0.0052 on SciFact, with interval +0.0007 to +0.0110.
On NFCorpus its contribution was −0.0008, with interval −0.0029 to
+0.0012. The difference in recall against two lookups was also uncertain
on SciFact. On NFCorpus it was +0.0450, with interval +0.0234 to +0.0666.

## Use and inspect the reader

```rust
use spectral::turn::title_reviews::PreparedReviews;

let prepared = PreparedReviews::new(&index, &reviews)?;
let evidence = brain.prepare_turn(&request)
    .with_prepared_title_reviews_v2(&prepared, &profile, 10)
    .deliver()?;
if let Some(trace) = &evidence.title_review {
    for (hit, adjustment) in evidence.turn.hits.iter().zip(&trace.ranks) {
        let source = &evidence.ranks[adjustment.reviewed_rank - 1];
        assert_eq!(hit.key, source.key);
        assert_eq!(adjustment.score, source.score + adjustment.title_bonus);
    }
}
```

For a single turn use `with_title_reviews_v2(&index, &reviews, &profile, 10)`.
Both calls record `title-reviews-v2`. The default turn and the v1
selectors are unchanged. Use `with_history()` with the appropriate
observations to apply prior situation verdicts.

For a confident suggestion with similarity s, let p be a source's
Passage score, M the strongest direct score and b the sum of squared
similarities from at most two supporting review questions. The
[reviewed order](../crates/spectral-ingest/src/sqlite_store/encounter/dialogue.rs)
uses `p × (1 + b) + 2 × s × M × b`, breaking ties by source key.
The [title reader](../crates/spectral/src/turn/title_reviews.rs)
adds `0.5 × s × M × f` to the first 100, where f is the fraction
of votes matched by distinct suggested terms. Ties retain reviewed
order. A rejection or adverse situation vetoes both bonuses. The
original Passage score remains visible.

The trace records the review weight in `SourceRank.score`. The
post-selection `review_bonus` is zero under v2. For longer deliveries
the remaining sources keep their reviewed positions. A weak suggestion
leaves ordinary reviews in effect. Multi-statement TF-IDF requests keep
response search. The live reader rechecks permissions, the turn clock
and index validity. A stale snapshot requires a fresh search.

## Verification

The reader enrolled each collection in SQLite, reopened it and
alternated the order of fresh and prepared requests at depth 100.
It checked **1,246 deliveries and 122,572 stored members**, including
rank, identity, policy and unreported outcome. Both paths agreed on
the review, title and response evidence. The prepared path reused
the review index for 616 Passage questions. Seven used response search.

| Test set | Reused | Members checked | Fresh median ms | Fresh p95 ms | Prepared median ms | Prepared p95 ms |
|---|---:|---:|---:|---:|---:|---:|
| scifact | 296 | 60000 | 15.53 | 25.23 | 4.38 | 11.18 |
| nfcorpus | 320 | 62572 | 18.37 | 30.84 | 3.75 | 9.37 |

The timer covers one request through delivery. The one-time index
build and independent ledger checks are outside the timer. The
offline nine-crate build used release optimization level 2, 16 codegen
units and LTO disabled. Compilation and other work ran concurrently.
The [earlier v1 timings](REVIEW_READS.md) used depth 11. These samples
cannot establish a latency change between versions.

The [scorer](../scripts/scaled_reviews.py) verified each support
reference against the corresponding training source set, checked
the old direct and reviewed prefixes, rebuilt both scores and compared
every delivered offset. It cross-checked 84 full-split means with NIST
trec_eval 9.0.8. The archive includes offsets, scores, similarities,
matched term positions and receipt samples. The offline check
recomputes the report using the saved controls. Rechecking the
training links and the SQLite evidence requires a live replay.

Use `python3 -B scripts/test_scaled_reviews.py` for the offline check.
For a new run, use the archives and training splits from the
[association experiment](ASSOCIATION_SEARCH.md#verification). The
[runner](../scripts/title_run.py) verifies the existing recognition
profile digests. Only training reviews, profiles, unlabelled questions
and documents go to the readers. Keep the temporary data private.

```sh
set -e
cargo build --locked --release --no-default-features -p spectral \
  --example association_replay --example title_replay --example response_replay
d="$(mktemp -d)"
python3 -B scripts/title_run.py --stage scaled --data bench-output \
  --bin "${CARGO_TARGET_DIR:-target}/release/examples" \
  --previous docs/association-search.json --out "$d/runs"
python3 -B scripts/scaled_reviews.py --runs "$d/runs" --data bench-output \
  --assets docs/assets --trec-eval /path/to/trec_eval --out "$d/report"
```
