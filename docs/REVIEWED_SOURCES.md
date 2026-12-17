# When does remembering a source help?

[Explore the 623 questions](assets/review.html) · [Rankings and traces](assets/review-ranks.zip) · [Scores](review-results.json) · [Familiarity audit](review-audit.json) · [Protocol](internal/REVIEW_REPLAY_PROTOCOL.md)

**15 December 2026.** Spectral ranked relevant documents higher on average
when it could consult earlier questions with explicit relevance judgments.
On SciFact, **every win involved a source that had already been judged
relevant to a training question**. Remembering earlier reviews helped with
reuse. These runs provide no evidence of an advantage when every relevant
source is new.

The [local example](../crates/spectral/examples/reviewed_documents.rs)
shows the behavior with two export manuals. A review moves the staging
notes from second to first. A conflicting review removes that advantage.
The user can inspect both earlier judgments and see which source fell out
of the top position.

```sh
cargo run -p spectral --example reviewed_documents
```

For a live brain, [review a delivered source](AGENT_TURN.md) with
`Brain::review_turn`. A later turn can inspect the review alongside
reports from earlier sessions. Rejection or disagreement in the same
situation blocks a review bonus. The benchmark above measures the review
index alone.

## What the experiment measured

We used the two [BEIR collections](https://github.com/beir-cellar/beir#-available-datasets)
in the local evaluation with training judgments. Each training question and
its positive source IDs supplied a review. Both methods searched the same
full corpus. Only the review methods received the training judgments. No
test judgments went to the reader. We had already seen the test scores in
the [earlier evaluation](BEIR.md), so this is an exploratory follow-up.

| Collection | Training questions | Positive links | Test questions | Passage | Shuffled reviews | Closest review per source | Up to two |
|---|---:|---:|---:|---:|---:|---:|---:|
| SciFact | 809 | 919 | 300 | 0.7114 | 0.7139 | 0.8063 | **0.8095** |
| NFCorpus | 2,590 | 110,575 | 323 | 0.3385 | 0.3333 | 0.3679 | **0.3754** |

The scores are mean nDCG@10. This measure rewards placing documents with
higher relevance grades near the top. The shuffled control keeps each
source set intact and permutes the training questions. Its results suggest
that matching a question to the right reviews matters. The closest review
alone accounts for most of the gain on both collections.

| Up to two reviews compared with… | Wins | Ties | Losses | Mean change | Paired 95% interval |
|---|---:|---:|---:|---:|---:|
| SciFact · Passage | 66 | 231 | 3 | +0.0981 | +0.0734 to +0.1245 |
| SciFact · closest review | 7 | 292 | 1 | +0.0032 | −0.0015 to +0.0085 |
| NFCorpus · Passage | 108 | 189 | 26 | +0.0369 | +0.0273 to +0.0469 |
| NFCorpus · closest review | 68 | 239 | 16 | +0.0075 | +0.0035 to +0.0117 |

Intervals use 10,000 paired bootstrap draws, grouping questions with
identical positive source sets. They are descriptive, with no correction for
multiple comparisons. The SciFact interval for adding a second review spans
zero. One NFCorpus question had no direct match and counts as zero.

| Collection | Recall@100 before → after | MRR@10 before → after |
|---|---:|---:|
| SciFact | 0.9387 → 0.9503 | 0.6744 → 0.7942 |
| NFCorpus | 0.2692 → 0.2960 | 0.5462 → 0.5834 |

### Was the question already familiar?

Removing normalized repeats leaves 298 SciFact questions and 319 NFCorpus
questions. Scores still rose from 0.7128 to 0.8116 and from 0.3380 to
0.3744 respectively.

After scoring, we looked at two more ways the test could favor memory.
The first groups questions by whether any relevant source had a positive
training judgment. The second looks for similar wording. It divides the
number of shared distinct words by the size of the union and takes the
highest overlap with any training question. These slices can overlap.

| Test slice | Questions | Passage | With reviews | Wins / losses |
|---|---:|---:|---:|---:|
| SciFact · a known relevant source | 196 | 0.7065 | 0.8570 | 66 / 1 |
| SciFact · only new relevant sources | 104 | **0.7207** | 0.7200 | 0 / 2 |
| NFCorpus · a known relevant source | 323 | 0.3385 | 0.3754 | 108 / 26 |
| SciFact · word overlap below half | 168 | 0.6940 | 0.7376 | 22 / 2 |
| NFCorpus · word overlap below half | 239 | 0.3292 | 0.3611 | 74 / 15 |

NFCorpus had no questions with entirely new relevant sources. Both archives
provide only positive training judgments here. The rejection rule is covered
by [tests](../crates/spectral/tests/reviewed_documents.rs). The benchmark
cannot establish its effect on real decisions. Relevance also cannot establish
that a source was actually used, that it solved a problem, or which side of a
claim a document supports. No evaluation writes feedback to a user's brain.

## How to use it

1. Build a snapshot with `brain.document_index(visibility)`, and after
   changes bring it up to date with `brain.refresh_document_index`. To
   index your own already-filtered documents, use
   `DocumentIndex::build_scoped` and then `update`. The ordinary `build`
   constructor assumes a public corpus.
2. At review time call `documents.review(id, question, scope, judgments)`
   with a stable ID and explicit `Relevant` or `Rejected` judgments.
   Leave unjudged sources out. The caller owns these in-memory reviews.
3. Create `let reviewed = documents.with_reviews(&reviews)?;`. The snapshot
   filters invisible reviews and checks each source key, title and body before
   using the history. Rebuild it whenever sources, reviews or clearance change.
4. Use `reviewed.search(question, k)?` for up to k results. Use
   `reviewed.compare(question, k)?` to keep both shortlists in one read.
   A result with `rank > k` was displaced. Sorting by `passage_rank`
   recovers the direct order. Inspect `support` and `rejection` for question
   text, IDs and similarity. Handle these results at the same clearance.

A source needs a positive Passage score. For each source, take the two
strongest distinct supporting questions with TF-IDF cosine at least 0.25.
Multiply the direct score by one plus the sum of their squared similarities.
A qualifying rejection keeps the direct score unchanged, even with many
positive reviews. Other sources can still move ahead of it. Retrying an ID
or repeating the same normalized question cannot add another vote.

Reviews bind to exact text. Restoring identical text under the same key can
make an old caller-supplied review eligible again. Discard obsolete reviews
when deleting or replacing a source. This optional snapshot is separate from
the durable [record of actual source use](SITUATION_OUTCOMES.md).

## Reproduce the results

Use Python 3.10+ and the original `scifact.zip` and `nfcorpus.zip` in
`beir-data/`. The loader checks both SHA-256 digests. The archive contains
numeric traces and TREC runs, with no corpus or question text.
Rescore in a fresh directory. The final flag is optional and checks all
24 metric means with [trec_eval 9.0.8](https://github.com/usnistgov/trec_eval/tree/v9.0.8).

```sh
python3 -m zipfile -e docs/assets/review-ranks.zip review-saved
python3 -B scripts/test_review_replay.py
python3 -B scripts/review_replay.py --data beir-data --runs review-saved \
  --trec-eval /path/to/trec_eval
python3 -B scripts/review_audit.py --data beir-data --runs review-saved \
  --html review-saved.html
diff -u docs/review-results.json review-saved/review-results.json
diff -u docs/review-audit.json review-saved/review-audit.json
```

The [scorer](../scripts/review_replay.py) checks training membership,
distinct witnesses, direct rank references within the saved depth, bonus
arithmetic and order. It verified 404 supporting references on SciFact
and 15,460 on NFCorpus across the first 101 reviewed positions per query.
A full rerun recomputes similarities and candidates from source text.

```sh
cargo test --locked -p spectral --test reviewed_documents
cargo build --locked --release --no-default-features -p spectral --example review_replay
python3 -B scripts/review_replay.py --data beir-data --runs review-fresh \
  --reader target/release/examples/review_replay
diff -u docs/review-results.json review-fresh/review-results.json
```

Because the registry was unreachable, the measured runs used an offline
copy of nine workspace crates with cached dependencies. It excluded two
external benchmark crates, Criterion and optional fastembed dependencies.
The changed source files matched the checkout by SHA-256. All Passage runs
matched the prior TREC files byte for byte. The full experiment repeated
with identical results. These are local measurements with training labels,
outside the zero-shot and full-suite leaderboard settings.
