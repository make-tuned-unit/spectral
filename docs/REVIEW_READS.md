# Fetching sources promoted by reviews

**16 December 2026.** The prepared reader now reuses the review index on
all 616 eligible Passage questions in the two BEIR test sets. Seven
multi-statement queries keep their TF-IDF response route. The rankings,
explanations and delivered sources matched a fresh review for all 623
questions. The [retrieval scores](TITLE_REVIEWS.md) are unchanged.

[Before and after samples](assets/review-reads.zip) ·
[Timing report](review-reads.json) ·
[Full engine comparison](ENGINE_LIFT.md)

## The retry cost

A review can move a distant source into a small delivery. The earlier
reader loaded twice the required number of Passage hits. When even one
promoted source was missing it rebuilt the index of review questions
and ran the whole search again.

On NFCorpus this happened on **66 of 323 questions**. Together these
questions were missing 212 sources from the doubled pool. The median
for those 66 prepared requests fell from 15.23 ms to 2.38 ms after the
change. Across all NFCorpus questions the 95th percentile fell from
18.28 ms to 3.74 ms in the repeat experiment.

| Collection | Reader | Reused / eligible | Fresh median ms | Fresh p95 ms | Prepared median ms | Prepared p95 ms |
|---|---|---:|---:|---:|---:|---:|
| scifact | before | 293 / 296 | 13.09 | 21.17 | 3.20 | 6.75 |
| scifact | after | 296 / 296 | 9.97 | 15.13 | 2.07 | 4.18 |
| nfcorpus | before | 254 / 320 | 12.68 | 21.35 | 2.50 | 18.28 |
| nfcorpus | after | 320 / 320 | 13.02 | 17.65 | 2.01 | 3.74 |

Each row is a separate live run. Fresh rebuilds the review index on
each eligible turn. Prepared builds it once and includes any retries in
the timings. The first two timing columns provide a control for machine
load during each run. The prepared totals below include the one-time
build. Faster counts eligible questions on which the new prepared turn
finished sooner than the previous prepared turn.

| Collection | Before total s | After total s | Faster | Previous retries |
|---|---:|---:|---:|---:|
| scifact | 1.120 | 0.680 | 263 / 296 | 3 |
| nfcorpus | 1.717 | 0.683 | 239 / 320 | 66 |

On SciFact only three questions triggered a retry in the earlier reader.
Prepared p95 fell from 6.75 ms to 4.18 ms, but the fresh reader's p95 also
fell from 21.17 ms to 15.13 ms. This run confirms the three retries were
eliminated. It cannot isolate how much of the overall speedup came from
the change.

## How the read works

1. Use the ordinary scoped Passage read to validate the document snapshot
   and fetch the direct list. The depth is the requested limit, raised to
   100 when the title adjustment is active.
2. Reuse the prepared questions only if the snapshot matches. Recompute
   review support and vetoes from the current situation before the cutoff.
3. Collect keys for promoted sources outside the direct list. Fetch just
   these in one SQLite read transaction, using the original visibility,
   observation time, validity interval and turn revision. Match each key
   back to the reviewed order. A missing row or a changed revision fails
   the turn before any delivery.
4. Apply the existing title adjustment and pass the final list into
   dialogue, recognition and receipt handling. No extra observations or
   feedback are generated.

The narrower direct read means more queries can need a small second
read. On NFCorpus, 208 queries needed 1,737 additional rows in total,
at most 40 on one query. On SciFact, the maximum was two. Counts are
reconstructed from Passage positions and the frozen title activation
decisions. A mismatched snapshot or a requested depth over 100 still
uses the ordinary review path. No caller changes are required for
`with_prepared_title_reviews`.

## Verification and limits

The [reader](../crates/spectral/examples/response_replay.rs) enrolls the
corpus, reopens the SQLite brain and alternates which turn runs first for
each query. The clock covers preparation of a single turn through delivery.
The comparison between fresh and prepared evidence, including review
references, title matches, response ranks and route, happens after the
timer. Each run also reads back the durable receipt and verifies rank,
identity, policy and unreported outcome.

The [checker](../scripts/review_reads.py) validates the prepared reuse
flag against the prior Passage ranks and verifies every delivered offset
against the independently scored order. The four runs checked 2,492
deliveries containing 27,348 members. The samples contain timings,
question identifiers, reuse flags and document offsets. The Rust run
checks the full evidence in memory. Rechecking the archived samples
alone cannot repeat that in-memory comparison.

Both builds used the same offline nine-crate workspace, release
optimization level 2, 16 codegen units and LTO disabled. NFCorpus ran
before then after. SciFact ran after then before. Other development
work, including compilation and testing, ran concurrently. Timing
differences on this machine are descriptive. The earlier
[historical timings](TITLE_REVIEWS.md#initial-measurements-with-the-original-prepared-reader)
came from a separate run.

Verify the saved measurements without question or source text with
`python3 -B scripts/test_review_reads.py`. For a live run, use the pinned
corpora and build from [the title review instructions](TITLE_REVIEWS.md#reproduce-the-results).
The command below compares the new run with the archived baseline.
To provide another baseline, supply `--before` with its run directory.

```sh
set -e
d="$(mktemp -d)"
python3 -B scripts/title_run.py --stage compare --data bench-output \
  --bin "${CARGO_TARGET_DIR:-target}/release/examples" \
  --previous docs/association-search.json --out "$d/after"
python3 -B scripts/review_reads.py --assets docs/assets --after "$d/after" \
  --out "$d/report"
```
