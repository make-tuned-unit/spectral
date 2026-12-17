# How well does Spectral find the right document?

[Explore all 2,029 queries](assets/beir.html) · [Download rankings](assets/beir-ranks.zip) · [Test scores](beir-results.json) · [Development scores](beir-development.json) · [Frozen protocol and correction log](internal/BEIR_PROTOCOL.md)

**15 December 2026.** Spectral Passage beat BM25 on all three [BEIR](https://github.com/beir-cellar/beir) collections tested. It also beat TF-IDF on SciFact and NFCorpus. TF-IDF won ArguAna by enough to take the three-collection average.

The experiment measures an opt-in document index available through `Brain::document_index`. It does not evaluate the default recall path, long-term learning, conversational answers or the full BEIR suite.

In a separate [query routing follow-up](ENGINE_LIFT.md), the query text
alone selected Passage or TF-IDF. The three-collection mean rose to
0.5304. We designed the rule after seeing these results. The original
rankings, frozen protocol and scores below remain unchanged.

## Same-corpus comparison

A [separate follow-up](REVIEWED_SOURCES.md) uses the SciFact and NFCorpus
training judgments as source reviews. It measures how much explicit prior
evidence changes these same Passage results.

Every method searched all documents with the same titles, bodies, Porter tokenizer and tie-breaking rule. Higher **nDCG@10** rewards rankings that bring relevant documents nearer the top. Each query counts once within its collection. Each collection counts once in the mean.

| Test collection | Documents | Queries | BM25 | TF-IDF | Spectral Passage |
|---|---:|---:|---:|---:|---:|
| SciFact | 5,183 | 300 | 0.6888 | 0.6618 | **0.7114** |
| NFCorpus | 3,633 | 323 | 0.3224 | 0.3206 | **0.3385** |
| ArguAna | 8,674 | 1,406 | 0.3931 | **0.5416** | 0.4467 |
| Equal-weight mean | | | 0.4681 | **0.5080** | 0.4989 |

The largest weakness was finding a counterargument given a long argument. On ArguAna, Passage lost to TF-IDF on 584 queries, won 181 and tied 641. The [offline explorer](assets/beir.html) opens on losses. Download it and open it locally to inspect the position of the first relevant document and the number found in the first 100.

### Paired nDCG@10 differences

The numbers below subtract the named baseline from Passage. Each 95% interval comes from 10,000 paired bootstrap samples, keeping queries with identical sets of relevant documents together. These are separate descriptive intervals with no adjustment for multiple comparisons.

| Collection | Difference vs BM25 | 95% interval | Difference vs TF-IDF | 95% interval |
|---|---:|---:|---:|---:|
| SciFact | +0.0226 | +0.0065 to +0.0390 | +0.0496 | +0.0243 to +0.0748 |
| NFCorpus | +0.0161 | +0.0067 to +0.0264 | +0.0179 | +0.0079 to +0.0287 |
| ArguAna | +0.0536 | +0.0447 to +0.0625 | −0.0949 | −0.1066 to −0.0829 |

### Secondary measures

Recall@100 measures the fraction of relevant documents retrieved. MRR@10 uses the reciprocal of the first relevant rank and gives zero when there is no relevant document in the top ten.

| Collection | Method | Recall@100 | MRR@10 |
|---|---|---:|---:|
| SciFact | BM25 | 0.9313 | 0.6523 |
| | TF-IDF | 0.9232 | 0.6174 |
| | Passage | **0.9387** | **0.6744** |
| NFCorpus | BM25 | 0.2491 | 0.5232 |
| | TF-IDF | 0.2487 | 0.5282 |
| | Passage | **0.2692** | **0.5462** |
| ArguAna | BM25 | 0.8905 | 0.3132 |
| | TF-IDF | **0.9751** | **0.4512** |
| | Passage | 0.9516 | 0.3575 |

## Published reference scores

These historical nDCG@10 scores come from the cited papers. They are separate experiments with different pipelines and training data. We used SciFact training labels and NFCorpus development labels to select the ranking formula. The paper comparisons cannot establish a zero-shot win or a leaderboard position.

| Published system | SciFact | NFCorpus | ArguAna | Source |
|---|---:|---:|---:|---|
| BM25 | 0.665 | 0.325 | 0.315 | [BEIR, table 2](https://arxiv.org/pdf/2104.08663#page=7) |
| ColBERT | 0.671 | 0.305 | 0.233 | [BEIR, table 2](https://arxiv.org/pdf/2104.08663#page=7) |
| BM25 + cross-encoder | 0.688 | 0.350 | 0.311 | [BEIR, table 2](https://arxiv.org/pdf/2104.08663#page=7) |
| E5-small | 0.656 | 0.339 | 0.467 | [E5, table 2](https://arxiv.org/pdf/2212.03533#page=6) |
| E5-base | 0.731 | 0.366 | 0.514 | [E5, table 2](https://arxiv.org/pdf/2212.03533#page=6) |
| E5-large | 0.726 | 0.361 | 0.494 | [E5, table 2](https://arxiv.org/pdf/2212.03533#page=6) |

Spectral's SciFact result exceeded the published BEIR cross-encoder score. E5-base scored higher on all three collections. A matched rerun with current neural retrievers would give a stronger comparison.

## What ran

- The [index](../crates/spectral-ingest/src/document.rs) combines whole-document word BM25, within-word four-character fragments, title coverage and the strongest sentence. No model call, embeddings or network access is needed for ranking. The two controls are positive-IDF BM25 and cosine similarity with log term frequencies and smoothed IDF.
- The [reader](../crates/spectral/examples/document_replay.rs) receives title and body pairs plus query text. It never receives IDs, answers, judgments, metadata or split names. The [evaluator](../scripts/beir_replay.py) resolves offsets, removes self-matches and scores all queries, including empty results. The five absent ArguAna targets count as misses for all methods. The [correction log](internal/BEIR_PROTOCOL.md#loader-correction-during-the-first-run) documents this validation issue.
- These three small English collections were chosen for availability before scoring. ArguAna was excluded from development. Its results now count as known. Tuning to these three test results would need a fresh evaluation to justify a new generalization claim.
- Two complete runs yielded byte-identical rankings and reports. [NIST trec_eval](https://github.com/usnistgov/trec_eval/releases/tag/v9.0.8) reproduced all 27 aggregate metrics to its four-decimal output precision using the exported TREC files. This checks the scoring independently, without external certification.
- The run used a local Apple Silicon build with one Cargo job, release optimization level 2, 16 codegen units and LTO disabled. Crates.io DNS failed. We used a temporary workspace with the same source files and cached dependencies, excluding the two external benchmark crates, Criterion and optional fastembed dependencies. The repository manifests were unchanged. The review ZIP includes a separate minimal Cargo manifest and lockfile matching the versions tested.

## Reproduce or challenge the scores

Use Python 3.10+ and the original BEIR zip files. The [BEIR dataset table](https://github.com/beir-cellar/beir#-available-datasets) lists the downloads and MD5s. The evaluator additionally checks SHA-256. Respect each dataset's terms. No dataset text is bundled.

```sh
mkdir -p beir-data
for collection in scifact nfcorpus arguana
do
  curl -fL "https://public.ukp.informatik.tu-darmstadt.de/thakur/BEIR/datasets/$collection.zip" \
    -o "beir-data/$collection.zip"
done
```

**Check the saved rankings without Rust.** The archive contains the original offsets. Ordered document and query IDs come from the verified datasets. The command also produces nine six-column TREC runs with descending ordinal scores.

```sh
python3 -m zipfile -e docs/assets/beir-ranks.zip beir-saved
python3 scripts/beir_replay.py --data beir-data --rescore --runs beir-saved \
  --trec --output beir-saved/results.json
diff -u docs/beir-results.json beir-saved/results.json
python3 scripts/check_beir_trec.py --data beir-data --runs beir-saved \
  --report docs/beir-results.json --trec-eval /path/to/trec_eval
```

**Rebuild and rerun.** These commands use the ordinary repository manifests with registry access. The reader needs no model downloads.

```sh
cargo test --locked -p spectral --no-default-features --test document_index
python3 -B scripts/test_beir_replay.py
cargo build --release --locked -p spectral --no-default-features --example document_replay
python3 scripts/beir_replay.py --data beir-data --runs beir-fresh --trec \
  --reader target/release/examples/document_replay --output beir-fresh/results.json
diff -u docs/beir-results.json beir-fresh/results.json
```

Add `--development` to the replay command with a separate output file to score the development splits. Rebuild the offline report from the bundled ranks using `python3 scripts/beir_report.py --data beir-data`.

## Use the document index

```rust
use spectral::{Brain, DocumentRanking, Visibility};

let brain = Brain::open("./my-brain")?;
let index = brain.document_index(Visibility::Team)?;
for hit in index.search("launch decision", 10, DocumentRanking::Passage)? {
    println!("{} {}", hit.key, hit.score);
}
```

Build once for repeated searches. Multiline memories use the first line as the title. Single-line memories have no separate title. Memory keys never influence relevance. The in-memory snapshot is limited to currently valid memories at the requested visibility. Keep the index within that clearance and discard it after edits, expiry or permission changes. Search does not update feedback or check the database for subsequent changes.

For a standalone corpus use `DocumentIndex::build` with unique `(key, title, body)` triples. The benchmark uses this constructor so it does not need to ingest or learn from past queries.
