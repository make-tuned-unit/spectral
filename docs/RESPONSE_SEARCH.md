# Finding a reply to a long statement

**16 December 2026.** On 1,010 ArguAna queries reserved for this
comparison, response search raised **nDCG@10 from 0.5353 to 0.5934**.
The gain was +0.0581 with a paired 95% interval of +0.0431 to +0.0739.
It improved 383 rankings by this measure, tied on 469 and lost on 158.

The task is to retrieve a counterargument from a fixed collection.
A short reply may address the most important point only once. A long
discussion of the same topic may repeat many terms without addressing
the point. The new reader scores where a shared cue appears in both
texts. It can retrieve a contrary statement. Its score establishes
neither agreement nor source reliability.

[Decision record](internal/RESPONSE_SEARCH_PROTOCOL.md) ·
[All scores and intervals](response-search.json) ·
[Rankings and receipt checks](assets/response-search.zip) ·
[Reader](../crates/spectral/src/turn/responses.rs)

## What changed

For a query with multiple statements, Spectral’s existing router starts
with TF-IDF. Response search inspects the first 32 authorized matches.
For each body it counts a distinct recognition key once, gives extra
weight to cues the query repeats and discounts a match when either
first occurrence is late. The initial rank and a bounded preference
for concise bodies also contribute. Titles still influence first-pass
search. A single-statement query keeps the Passage ranking.

Each explanation points back to the original rank and the strongest
shared cue. For example, a long record of a relay inspection can repeat
the query verbatim. A brief diagnostic identifying the same sensor in
its first line can move ahead of it. The [integration test](../crates/spectral/tests/response_search.rs)
checks that only the delivered diagnostic can receive feedback.

```rust
use spectral::{Brain, TurnRequest, Visibility};

fn inspect(brain: &Brain, question: &str) -> anyhow::Result<()> {
    let index = brain.document_index(Visibility::Public)?;
    let request = TurnRequest::query(question, Visibility::Public);
    let result = brain.prepare_turn(&request).with_responses(&index, 5).deliver()?;
    for (hit, rank) in result.turn.hits.iter().zip(&result.response_ranks) {
        println!("{} was {} {:?}", hit.key, rank.original_rank, rank.strongest);
    }
    Ok(())
}
```

Reuse the index at the intended clearance. The turn checks its coverage
at the decision clock and rebuilds stale search results. Set the real
session and clock on the request. The response explanations cover only
the delivered part of the reranked prefix. Positions count from zero
in `spectral::recognition::content_keys` on the query and body. Original
ranks start at one. The policy is recorded as `responses-v1`. Delivery
creates a receipt and leaves outcomes unreported.

## Public benchmark results

Higher nDCG@10 is better. Each row uses exactly the same corpus and
queries across methods. The first three columns reproduce the earlier
[document study](BEIR.md). The routed column is the previous query-only
policy. The last three columns add a length preference, then compare
literal matching with recognition keys at the same depth.

| Split | Queries | BM25 | TF-IDF | Passage | Routed | Length only | Literal | Response |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| development | 396 | 0.3948 | 0.5577 | 0.4573 | 0.5577 | 0.5939 | 0.6067 | 0.6355 |
| remaining | 1,010 | 0.3925 | 0.5353 | 0.4425 | 0.5353 | 0.5705 | 0.5787 | 0.5934 |
| arguana | 1,406 | 0.3931 | 0.5416 | 0.4467 | 0.5416 | 0.5771 | 0.5865 | 0.6053 |
| scifact | 300 | 0.6888 | 0.6618 | 0.7114 | 0.7115 | 0.7121 | 0.7100 | 0.7122 |
| nfcorpus | 323 | 0.3224 | 0.3206 | 0.3385 | 0.3382 | 0.3381 | 0.3379 | 0.3386 |

**What the controls show.** On the remaining 136 ArguAna topic groups,
the new rule gained +0.0229 [0.0123, 0.0336] over the same rank and
length terms alone. Compared with lowercased alphanumeric words it gained
+0.0148 [0.0044, 0.0251]. That comparison changes stopword handling,
stemming, identifier preservation and the resulting position counts
together. Removing the first-position discounts scored 0.5654 at the
same weight or 0.5766 at a lower weight. Both trailed the full rule.
These comparisons overlap and their gains cannot be added.

**Limits on transfer.** Four SciFact and three NFCorpus queries used
TF-IDF. The rest stayed on Passage. Their changes from routing were
+0.0007 [−0.0011, +0.0036] and +0.0004 [0.0000, +0.0011]. Neither
establishes a broad improvement. The equally weighted three-collection
mean moved from 0.5304 to 0.5520, driven by ArguAna. Recall@100 was
unchanged because only a prefix moved. ArguAna MRR@10 reached 0.5197.

**Comparison with published work.** The full ArguAna result of 0.6053
includes the 396 development queries. For context,
[E5 Table 2](https://arxiv.org/pdf/2212.03533#page=6) reports 0.514 for
E5-base and [NV-Embed Table 14](https://arxiv.org/pdf/2405.17428#page=22)
reports 0.7007 for NV-Embed-v2. These are historical results from other
pipelines with different training and evaluation conditions. The local
experiment supports a win over the matched router. It cannot establish
a leaderboard position.

## Verification

The ArguAna archive has only a test split. The earlier aggregate scores
were already known. We selected settings on 53 topic groups and applied
the fixed rule to the other 136. All 1,406 questions remain in the full
score, including five whose judged documents are absent. The evaluator
keeps judgments and IDs outside the ranker, removes self matches after
ranking and checks the remaining 100 results. Intervals use 10,000
paired group resamples. They describe individual comparisons.

Ordering documents by a digest of their title and body changed 27
ArguAna and 13 NFCorpus result lists at depth 100. All aggregate nDCG@10
values stayed the same to seven decimals. Equal first-pass scores can
still change order. The experiment checks answer-source retrieval, not
the quality of a generated answer.

Run the offline checks with Python 3.10 or newer using
`python3 -B scripts/test_response_search.py`. The archive includes query
IDs, numeric judgments, self offsets, three initial rankings, prefix
permutations, results that changed after reordering and the delivered
offsets. It excludes source text. A full replay also requires the
[three original BEIR archives](https://github.com/beir-cellar/beir#beir-available-datasets)
and [NIST trec_eval 9.0.8](https://github.com/usnistgov/trec_eval/releases/tag/v9.0.8).

```sh
set -e
cargo build --release --locked --no-default-features -p spectral --example response_replay
d="$(mktemp -d)"
python3 -B scripts/response_search.py --data bench-output \
    --reader "${CARGO_TARGET_DIR:-target}/release/examples/response_replay" \
    --trec-eval /path/to/trec_eval --out "$d/runs"
```

The [replay](../crates/spectral/examples/response_replay.rs) reads up
to eleven results through a reopened SQLite brain to allow for one
self match. All 2,029 deliveries matched, including all 22,303 stored
members. The replay checks member order, policy and unreported outcomes.
The [scorer](../scripts/response_search.py)
compares the receipts before self removal and checks nDCG@10,
recall@100 and MRR@10 against NIST’s implementation. Local verification
used an offline nine-crate build with release optimization level 2,
16 codegen units and LTO off.
