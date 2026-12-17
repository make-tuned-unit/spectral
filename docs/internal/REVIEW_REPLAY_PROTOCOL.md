# Can earlier judgments improve a new source choice?

Local protocol, 15 December 2026, recorded before running the review reader
on either collection. The earlier [Passage experiment](../BEIR.md) has already
exposed the test results and rankings. This follow-up is exploratory. There
is no claim of a fresh holdout, actual user success or zero-shot retrieval.

Use the two local BEIR archives with a training split, SciFact and NFCorpus.
Use all 809 and 2,590 training questions respectively. Their 919 and 110,575
positive judgments stand in for explicit reviews of source relevance.
An unjudged source supplies no evidence. The data have no reports of
rejection or of actions taken. No interaction ledger is created. Use no
development judgments. ArguAna has no training split here.

## Decisions fixed for this comparison

1. Rank the full document corpus with Passage. Bind reviews to source keys
   and exact title and body bytes. Filter before estimating question
   vocabulary. Collapse questions with identical lowercase alphanumeric
   token sequences. No opaque ID enters the text.
2. Compare the current question to the training questions by Porter TF-IDF
   cosine, including unfamiliar terms in the query norm. Require at least
   0.25 similarity. Only direct positive Passage matches are eligible.
   Multiply the Passage score by one plus the sum of the two largest squared
   similarities from distinct questions that support the source. A qualifying
   rejection suppresses that bonus. Resolve ties by ascending source key.
3. Compare against Passage alone, the same bonus with only the single closest
   supporting question per source, and the two-question formula with the
   training question texts permuted by Python Random(210408663) in sorted
   training ID order. Keep each training source set together. This preserves
   document popularity. One permutation is a diagnostic, not a null distribution.
4. Use all 300 and 323 test questions. Keep each test query and all its
   judgments in the denominator. Exclude any result whose ID equals the
   query ID and retain the first 100. Show normalized train/test question
   overlap and also score the subset with no such repeat. Report how often
   any relevant test document was judged relevant in training. These are
   diagnostics only. They must never control ranking.
5. The primary comparison is reviewed minus Passage nDCG@10 per collection.
   Report wins, ties and losses, descriptive paired 95% intervals grouped by
   identical positive document sets (10,000 draws, seed 210408663), MRR@10
   and recall@100. Report all controls and losses. Use the earlier evaluator's
   raw relevance gains. Verify exported runs with trec_eval. Check each
   displayed supporting source against the training split and confirm the
   unmodified Passage rankings reproduce the previous run exactly.

## SHA-256 before scoring

```text
5dda594ffc1a01b280413a88182ae9be2523adcc7443430d0bc60ef466b82b8d  crates/spectral-ingest/src/document.rs
89bcc5c547304e3db96f63dd1721e658194055abd76569e88d1a1675c442f70f  crates/spectral-ingest/src/document/reviews.rs
342357d0fa57ec6ceae5036def1c42610f46f6920ab87bf8be0373fd97cd2cd1  crates/spectral-ingest/src/sqlite_store.rs
24dcf5826655f2bf5e33b84ecd8c4e3e3195d09ee168ba573997f91cfa58a81c  crates/spectral/src/lib.rs
022400ce4c290b9461e1ffe1e592ea3336210c235c107c5701d7e12d7e2ccd79  crates/spectral/examples/review_replay.rs
cace53849cb4585b22c35d142d2851d9ca4b8d7feb3db8c7a1697c505c7fbaf5  crates/spectral/tests/reviewed_documents.rs
0286c63ce32598709772b3d2f1c5d106a99f64ced3a28fa4e8785b74691f240c  scripts/review_replay.py
5665cd185fe6548681602eadd4c4fa733cd5d523aa259d9ca55d0bed6ed3cf34  scripts/beir_replay.py
6a6f49b0cdc5197c549a85b18d86a233521b336864cd6aeb864651c535807c1c  scripts/check_beir_trec.py
```

## Follow-up after scoring

After seeing the results, we grouped test questions by the presence of any
training-positive source in their own positive set. We also measured the
maximum word-set Jaccard overlap between each test question and any training
question. Lowercase and split on non-alphanumeric characters without stemming.
Report both sides of the 0.5 split. These diagnostics use the original ranks
and play no part in generating them.

The review result gained a final rank and the API gained a comparison that
keeps displaced hits. For bounded searches we select the top k before sorting.
The scorer still requests the full results. All 12 saved rank and trace files
and the score report reproduced byte for byte on the updated implementation.
Two NFCorpus hits fell beyond the 101 saved positions. The offline explorer
labels their review evidence unavailable. The live comparison retains both.

### Updated or added files

```text
b81b94c81641fc434a702a1d746995d5c47440c0940d6c64536b2745a4db8971  crates/spectral-ingest/src/document/reviews.rs
26b7284148f48e6a9ea9c356fc9a334adf6ad4c80e538b8e0c6cea09e36eddb2  crates/spectral/tests/reviewed_documents.rs
656d0f6de3d62adff4d973dfcafc3dc52eab2994cca3274e0beccde8220a8b77  crates/spectral/examples/reviewed_documents.rs
8928f2d8a629553b7526a2984b0d24210fa1e882521c8856e6386ede73d922fe  scripts/review_audit.py
2a13f237cca4c5c9ffbce6c7f9c775ecc408d85f5ef6b6bbec40ca27eec2dce8  scripts/review_audit.html
41d18db5263a5975211eef6f0755bdef4c507928448593b452a32f4d4fe576b0  scripts/test_review_replay.py
```
