# BEIR document retrieval protocol, version 1

Frozen locally on 2026-12-15 before scoring the three held-out splits. This is a development log. There is no external preregistration.

## Scope and selection

Evaluate the opt-in `DocumentIndex` exposed by Spectral. The unit is a titled document. No language model, embeddings, query expansion service, learned relevance judgments or cross-query state. No default recall, dialogue retrieval or answer generation is evaluated.

We chose three small, available English [BEIR collections](https://github.com/beir-cellar/beir#beir-datasets) whose archives matched the project's published MD5 checksums. This is a subset, selected before seeing test scores. Report every collection and the unweighted mean over collections.

| Collection | MD5 | Development queries | Test queries |
|---|---|---:|---:|
| SciFact | `5f7d1de60b170fc8027bb7898e2efca1` | 809 train | 300 |
| NFCorpus | `a89dba18a62ef92f7d323ec890a0d38d` | 324 dev | 323 |
| ArguAna | `8ad3e3c2a5867cdced806d6503f29b99` | none | 1,406 |

Development compared stemming, word prefixes, word pairs, character fragments, length normalization, rarity, title and best-sentence weighting. Early exploratory runs used approximate candidate pools and binary relevance. Final development scoring used full indexes and graded relevance. Passage vs BM25 nDCG@10 was 0.7205140 vs 0.7033349 on SciFact train and 0.3214147 vs 0.2919362 on NFCorpus dev. ArguAna is a transfer test. No test-specific weights or query routing.

## Locked procedure

1. Use all documents, title and body. Sort IDs lexicographically for stable ties. The Rust process receives only pairs of text fields and query strings, in a fresh process for each dataset. Only the evaluator sees judgments and identifiers.
2. Rank by positive-IDF BM25 (k1 1.2, b 0.75, distinct terms), log-TF smoothed-IDF cosine, and Spectral Passage. All use SQLite Porter Unicode word tokens. Passage uses query frequency saturation, 0.3 times BM25 weighted by the square root of IDF, 0.2 times within-word character 4-gram BM25 and 0.5 times each of title and strongest sentence weighted coverage. Titles can be the strongest sentence. No candidate pruning before scoring.
3. Return up to 101 hits. Remove a self ID per [BEIR evaluation](https://github.com/beir-cellar/beir/blob/main/beir/retrieval/evaluation.py), keep 100, count empty rankings as zero. The primary metric is mean nDCG@10 across all judged queries, with raw relevance gains and log base 2 discount per [trec_eval](https://github.com/usnistgov/trec_eval/blob/v9.0.8/m_ndcg_cut.c). Secondary metrics are mean recall@100 and MRR@10. Grades above zero count as relevant.
4. Compare Passage to each matched baseline. Bootstrap paired query differences, resampling groups with identical positive document sets together, weighting each query equally. Report percentile intervals at 95% with 10,000 draws and seed 210408663. These are descriptive, per-comparison intervals without multiplicity correction. No inference against historical published aggregate scores.
5. Preserve the ranks for external checking. Repeat for determinism only. A change to the scoring rule after opening these tests must be disclosed as test-informed and evaluated separately.

## Implementation fingerprints

SHA-256 at freeze, from repository root.

```text
5a8864b45d1fe656774795f3d725ec1a208ce85a3dfad52f18ade895333440df  crates/spectral-ingest/src/document.rs
8024991f362a63f57806acaa71f19db7feb7cbe25067ea6277abb06c4bf6b946  crates/spectral/examples/document_replay.rs
038efa8e15c4bb4264f8b250d24d3fdc2e3c67cc6627686f7a691fedf903231d  scripts/beir_replay.py
```

## Loader correction during the first run

The first run scored SciFact and NFCorpus and then stopped in the ArguAna input validator, before ranking that collection. Five of the 1,406 ArguAna judgments refer to absent documents in the checksum-verified archive. The loader now requires exactly five such references there and zero in the other two archives. It retains every judgment and query. These five queries necessarily score zero for all methods. No changes to the Rust reader, ranking, metrics or split selection. Both earlier rankings are checked for byte equality after rerunning.

Updated evaluator SHA-256

```text
5665cd185fe6548681602eadd4c4fa733cd5d523aa259d9ca55d0bed6ed3cf34  scripts/beir_replay.py
```
