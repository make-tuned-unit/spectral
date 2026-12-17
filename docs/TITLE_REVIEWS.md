# Using learned title terms with explicit source reviews

**16 December 2026.** Reviewing titles raised mean nDCG@10 from **0.8068
to 0.8375 on SciFact** and from **0.3747 to 0.3851 on NFCorpus** against
the same routed reader with explicit source reviews. A prepared index
can reuse the past questions while keeping the same ranking policy.
See the [current live measurements](REVIEW_READS.md) for the cost of
fetching sources promoted by reviews.

This page covers version 1. For collections with trustworthy training
judgments, [version 2](SCALED_REVIEWS.md) improved both nDCG@10 and
recall@100 by scaling review support before choosing the titles to read.
On unfamiliar sources, the evidence remains weak. The
[two-lookup alternative](ASSOCIATION_SEARCH.md) recovered more relevant
sources at 100 than version 1 on both collections.

[Protocol](internal/TITLE_REVIEW_PROTOCOL.md) ·
[Results](title-reviews.json) · [Rankings and votes](assets/title-reviews.zip) ·
[Timings](title-timing.json) · [Delivery checks](assets/title-timing.zip) ·
[Engine comparison](ENGINE_LIFT.md)

## Where the gain came from

Both policies use [response search](RESPONSE_SEARCH.md) for queries
routed to TF-IDF. That affects four SciFact test questions and three on
NFCorpus. The reviewed baseline therefore differs slightly from
[applying Passage reviews to every query](REVIEWED_SOURCES.md).
The table shows nDCG@10. Active counts questions where the model
suggested terms with sufficient confidence. Changed counts questions
whose first ten results differed from routed reviews.

| Split | Questions | Active | Changed | Response | Two lookups | Routed reviews | Title reviews |
|---|---:|---:|---:|---:|---:|---:|---:|
| scifact-dev | 216 | 11 | 8 | 0.7091 | 0.7127 | 0.7154 | 0.7191 |
| scifact-test | 300 | 166 | 145 | 0.7122 | 0.8105 | 0.8068 | 0.8375 |
| nfcorpus-dev | 324 | 213 | 202 | 0.3203 | 0.3355 | 0.3586 | 0.3731 |
| nfcorpus-test | 323 | 217 | 205 | 0.3386 | 0.3535 | 0.3747 | 0.3851 |

The paired estimates below resample groups of questions with the same
relevant sources, using 10,000 draws. These are descriptive intervals
on familiar collections. The primary comparison was specified before
scoring title reviews on the test questions.

| Test set and comparison | Change in nDCG@10 | Paired 95% interval | Wins / ties / losses |
|---|---:|---:|---:|
| SciFact vs routed reviews | +0.0306 | +0.0150 to +0.0492 | 20 / 278 / 2 |
| NFCorpus vs routed reviews | +0.0103 | +0.0046 to +0.0169 | 72 / 213 / 38 |
| SciFact vs two lookups | +0.0269 | +0.0106 to +0.0450 | 35 / 253 / 12 |
| NFCorpus vs two lookups | +0.0315 | +0.0199 to +0.0434 | 120 / 153 / 50 |

**Recurring sources.** Of the 20 SciFact wins over routed reviews,
19 had a previously relevant source. On the other 104 questions,
title reviews scored 0.7227 against 0.7207 for response search, 0.7126
for two lookups and 0.7200 for routed reviews. The change against
routed reviews was +0.0027 with interval −0.0034 to +0.0128. All 323
NFCorpus questions had at least one previously relevant source. Excluding
repeated question text left gains of +0.0308 on 298 SciFact questions
and +0.0087 on 319 NFCorpus questions.

**Individual contributions.** Removing the title match cost 0.0064 on
SciFact and 0.0004 on NFCorpus. The NFCorpus interval includes zero.
Removing the extra review weight cost 0.0025 and 0.0078 respectively.
The literal profile scored higher on SciFact. Shuffling the title links
leaves the reviewed sources and question similarity signal intact.
On NFCorpus the shuffled result was close to the full model.

A follow-up control doubled the existing review bonus on every Passage
query. The combined rule gained 0.0086 on SciFact and 0.0015 on NFCorpus
over this control. Both intervals include zero. The data support a gain
over the original reviews, with uncertainty about the value of the
additional complexity.

**Published context.** The supervised in-domain comparison in
[Syntriever, Table 1](https://aclanthology.org/2025.naacl-findings.136.pdf#page=7)
reports 0.805 on SciFact and 0.433 on NFCorpus for Syntriever.
Spectral scored higher on SciFact and lower on NFCorpus in these local
runs. Spectral consults explicit training judgments at retrieval time.
The paper fine-tunes a retriever. We did not rerun their system, and
these numbers establish no leaderboard position.

## Inspect a delivery

```rust
use spectral::turn::title_reviews::PreparedReviews;

let prepared = PreparedReviews::new(&index, &reviews)?;
let evidence = brain.prepare_turn(&request)
    .with_prepared_title_reviews(&prepared, &profile, 11)
    .deliver()?;
if let Some(trace) = &evidence.title_review {
    for (hit, rank) in evidence.turn.hits.iter().zip(&trace.ranks) {
        let source = &evidence.ranks[rank.reviewed_rank - 1];
        assert_eq!(source.key, hit.key);
        if rank.vetoed {
            assert_eq!(rank.score, source.passage_score);
        }
    }
}
```

For one-off queries use `with_title_reviews(&index, &reviews, &profile, 11)`.
Both forms record `title-reviews-v1`. The [implementation](../crates/spectral/src/turn/title_reviews.rs)
starts with the first 100 reviewed results on a Passage query. It uses
the original training profile, with a minimum cosine of 0.375. It scores
terms directly against the first line of each retrieved document. A
memory without a newline has no title. A title term counts once.

Let *p* and *r* be the Passage and reviewed scores, *M* the largest *p*
in the pool, *s* the best cosine and *f* the sum of matched vote fractions.
The score is `r + 2s(r − p) + 0.5sMf`. A veto from an explicit rejection
or a rejected or contested situation leaves only *p*. Only delivered hits
can receive feedback. No traces or title words become observations.

Protect the profile, indexes and trace at the clearance of their training
data. Profiles contain readable terms. Refit after permission changes.
Document reviews remain tied to their exact revisions. The prepared index
borrows the original review set and the document index. It consults its
question index only after a live, scoped read validates the snapshot.
It loads the direct prefix and fetches missing promoted sources by key
at the original revision, clearance and clock. It reapplies the current
situation verdicts before selecting sources. A snapshot mismatch or
a requested depth over 100 still calls for a fresh review. Inspect
`evidence.reused_reviews` to see when reuse succeeded.

## Initial measurements with the original prepared reader

The following measurements predate [targeted reads](REVIEW_READS.md).
That reader loaded twice the requested review depth and repeated the
review when a promoted hit lay outside the loaded prefix.

The first timing run rotated the order of four policies for each
question. The second compared fresh and prepared title reviews on a
newly enrolled brain, alternating which ran first. Compare methods
within the same run. Both include planning, retrieval and recording
the delivery. Reading the receipts back for validation and building
the document index happen outside the timer.

| Collection | Method | Median ms | p95 ms |
|---|---|---:|---:|
| scifact | direct | 0.79 | 2.30 |
| scifact | association | 2.30 | 4.27 |
| scifact | reviews | 9.02 | 16.06 |
| scifact | recognition | 9.50 | 16.83 |
| scifact | fresh | 9.10 | 9.88 |
| scifact | prepared | 2.25 | 3.16 |
| nfcorpus | direct | 0.54 | 1.30 |
| nfcorpus | association | 2.06 | 3.85 |
| nfcorpus | reviews | 10.77 | 16.94 |
| nfcorpus | recognition | 11.34 | 16.60 |
| nfcorpus | fresh | 11.35 | 13.60 |
| nfcorpus | prepared | 2.42 | 14.34 |

The paired run includes all fallback queries and the one-time preparation
cost in the prepared total. Reused counts successful uses of the prepared
question index. Faster counts queries on which the prepared call finished
sooner. The comparison checks all returned ranks, review references,
response and title explanations, and emitted source order.

| Collection | Reused | Faster | Build ms | Fresh total s | Prepared total s |
|---|---:|---:|---:|---:|---:|
| scifact | 293 | 295 | 9.52 | 2.718 | 0.683 |
| nfcorpus | 254 | 257 | 9.14 | 3.693 | 1.441 |

On SciFact, median latency fell from 9.10 ms to 2.25 ms. NFCorpus fell
from 11.35 ms to 2.42 ms. On NFCorpus, p95 increased from 13.60 ms to
14.34 ms. Queries that fall back can pay for both attempts. Preparation
helped the typical repeated lookup. The retry cost prompted a follow-up
on the same questions.

The live comparison checks equality for each query before writing
the timing sample. The saved offsets allow a separate
[check](../scripts/title_timing.py) of all 3,738 timed deliveries.

## Full test results

Direct is response search. Association uses two lookups. Reviews is the
routed baseline. Double is the follow-up control. The two removal
conditions each drop just one additional score term. Literal and shuffled
vary the association profile while keeping explicit reviews fixed.
Recognition is the complete title policy.

| Collection | Method | nDCG@10 | Recall@100 | MRR@10 |
|---|---|---:|---:|---:|
| scifact | direct | 0.7122 | 0.9387 | 0.6767 |
| scifact | association | 0.8105 | 0.9697 | 0.7850 |
| scifact | reviews | 0.8068 | 0.9503 | 0.7910 |
| scifact | double | 0.8289 | 0.9503 | 0.8153 |
| scifact | no_title | 0.8311 | 0.9503 | 0.8173 |
| scifact | no_extra_review | 0.8350 | 0.9503 | 0.8199 |
| scifact | literal | 0.8424 | 0.9503 | 0.8302 |
| scifact | shuffled | 0.8311 | 0.9503 | 0.8173 |
| scifact | recognition | 0.8375 | 0.9503 | 0.8224 |
| nfcorpus | direct | 0.3386 | 0.2690 | 0.5487 |
| nfcorpus | association | 0.3535 | 0.3201 | 0.5622 |
| nfcorpus | reviews | 0.3747 | 0.2955 | 0.5850 |
| nfcorpus | double | 0.3836 | 0.2955 | 0.6004 |
| nfcorpus | no_title | 0.3847 | 0.2955 | 0.5991 |
| nfcorpus | no_extra_review | 0.3773 | 0.2955 | 0.5902 |
| nfcorpus | literal | 0.3850 | 0.2955 | 0.6005 |
| nfcorpus | shuffled | 0.3845 | 0.2955 | 0.6006 |
| nfcorpus | recognition | 0.3851 | 0.2955 | 0.5994 |

## Reproduce the results

Run `python3 -B scripts/test_title_reviews.py` to check the saved scores,
confidence intervals and timing samples without the corpus text. The
archive holds offsets, votes, scores and delivered order. No trained
profile or question text is required for the offline check.

For a new replay use the SciFact and NFCorpus archives from the
[association experiment](ASSOCIATION_SEARCH.md#verification) and
[NIST trec_eval 9.0.8](https://github.com/usnistgov/trec_eval/releases/tag/v9.0.8).
The [runner](../scripts/title_run.py) checks the 12 training profiles
against the original digests. It passes only training review offsets,
training question text, fitted profiles, the collection and unlabelled
evaluation questions to the readers. Development and test use separate
profiles. Keep the temporary results private and remove them after review.

```sh
set -e
cargo build --locked --release --no-default-features -p spectral \
  --example association_replay --example title_replay --example response_replay
d="$(mktemp -d)"
for stage in all times compare
do
  python3 -B scripts/title_run.py --stage "$stage" --data bench-output \
    --bin "${CARGO_TARGET_DIR:-target}/release/examples" \
    --previous docs/association-search.json --out "$d/runs"
done
python3 -B scripts/title_score.py --runs "$d/runs" --data bench-output \
  --assets docs/assets --trec-eval /path/to/trec_eval --out "$d/report"
python3 -B scripts/title_timing.py --runs "$d/runs" --assets docs/assets \
  --out "$d/timings"
```

The [scorer](../scripts/title_score.py) reconstructs every vote and
checks 108 full-split means against trec_eval, including the follow-up
control. All 616 Passage test rankings and their component scores matched
the archived review control. The first live replay verified 623 deliveries
and 6,837 stored members. It checked member order, IDs, keys, unreported
outcomes, policy and the absence of automatic feedback. The two timing
runs repeated those checks and compared the delivered prefixes against
the scored rankings.

Local verification used the offline nine-crate workspace with release
optimization level 2, 16 codegen units and LTO disabled. The primary
checkout has cloud-only source files. Timing runs used the local machine
during other work, including compilation and tests. Absolute latency
will depend on the machine and workload.
