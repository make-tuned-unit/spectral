# Where does Spectral help?

**16 December 2026.** On 1,010 reserved ArguAna queries, ranking replies
by where they first addressed the query raised nDCG@10 from 0.5353 to
0.5934. [Scaling explicit review support](SCALED_REVIEWS.md) before
matching title terms reached 0.8551 on SciFact and 0.3979 on NFCorpus.
The gain over the previous version came from sources that were relevant
to earlier questions.
[Recurring cues](RECURRING_CUES.md) needed no training judgments and
raised NFCorpus recall@100 from 26.90% to 30.25%. Evidence for better
top-ten rankings remains uncertain.
Choosing among six delivered messages improved exact answers on
FriendsQA and first-source hits on LoCoMo. That selector gained one first
hit on QMSum. A separate model trained on meeting passages improved
QMSum turn coverage on both validation and test. Calendar hints improve exact
answers with matching citations for one local reader. The graph, recognition and
episode witnesses let an agent inspect a decision, but we still lack
evidence that presenting them together improves final answers.

## What each comparison supports

| Component | Measured effect | Limit |
|---|---|---|
| [Passage search](BEIR.md) | Beat BM25 on three BEIR collections. | Lost to TF-IDF by 0.0949 nDCG@10 on ArguAna. |
| [Finding a reply](RESPONSE_SEARCH.md) | On reserved ArguAna topics, response search beat the previous router by 0.0581 nDCG@10 and literal matching by 0.0148. The full collection scored 0.6053. | We used 396 of the 1,406 queries for development. Just seven queries in the other two collections activated the rule. |
| [Searching with recurring cues](RECURRING_CUES.md) | Without training judgments, NFCorpus gained 212 net relevant question–source pairs at 100. Protecting the first two hits helped nDCG@10 on both collections. | Extra latency. SciFact recall and both nDCG changes against direct search were uncertain. Literal expansion was competitive. |
| [Combining reviews with recurring cues](REVIEWED_CUES.md) | Against scaled reviews, SciFact recall@100 rose from 0.9703 to 0.9803. The reader found two additional unfamiliar pairs. | NFCorpus dropped from 0.3650 to 0.3640. Both recall intervals include zero. Both prepared readers took longer with the extra search. |
| [Reusing recognition keys](CUE_COST.md) | Standalone median delivery fell from 4.79 to 3.55 ms on SciFact and 4.55 to 3.17 ms on NFCorpus. The rankings stayed identical. | Preparing keys takes time and memory. Combined search improved at the median and slowed at p95 on both collections. |
| [Explicit source reviews](REVIEWED_SOURCES.md) | SciFact rose from 0.7114 to 0.8095 and NFCorpus from 0.3385 to 0.3754 nDCG@10. | Needs prior judgments. Every SciFact win included a source already judged relevant. |
| [Learning search terms from titles](ASSOCIATION_SEARCH.md) | Adding a second lookup to response search raised nDCG@10 from 0.7122 to 0.8105 on SciFact and from 0.3386 to 0.3535 on NFCorpus. | Requires training judgments. On 104 SciFact queries with no previously relevant source, the mean fell by 0.0081. The advantage over literal expansion is uncertain. |
| [Combining reviews and title matches](TITLE_REVIEWS.md) | Versus routed reviews, nDCG@10 rose from 0.8068 to 0.8375 on SciFact and from 0.3747 to 0.3851 on NFCorpus. | No clear gain on unfamiliar sources or over doubling the review bonus. Literal keys scored 0.8424 on SciFact. Two separate lookups recovered more relevant documents at 100. |
| [Fetching promoted sources](REVIEW_READS.md) | All 616 eligible queries reused the prepared index. NFCorpus p95 fell from 18.28 ms to 3.74 ms. All 623 result lists matched fresh reviews. | SciFact p95 fell from 6.75 ms to 4.18 ms, but its fresh reader also ran faster. Other workloads ran concurrently. |
| [Scaling review support before the cutoff](SCALED_REVIEWS.md) | Against title reviews v1, recall@100 rose from 0.9503 to 0.9703 on SciFact and from 0.2955 to 0.3650 on NFCorpus. nDCG@10 rose by 0.0176 and 0.0128. | No gain on the 104 SciFact questions without a previously relevant source. One fewer unfamiliar source was found on NFCorpus. |
| [Who said it, in conversation search](CONVERSATION_SEARCH.md#second-held-out-test-who-said-it) | On 27 held-out ConvoMem users and BEAM, it found 82.65% and 37.65% of the evidence, against 79.83% and 33.31% for the first rule and 70.95% and 22.28% for Dialogue. With a local model it reached 86.83% and 40.28%, ahead of every embedding method within 40 messages and 6,000 bytes. | On BEAM it tied with BM25 and embeddings over the user's messages, 38.47%. That method was ahead on preferences in both sets, and on ConvoMem's changing facts and BEAM's knowledge updates. With the local model, it tied with that method at BEAM's two other budgets. |
| [Conversation search](CONVERSATION_SEARCH.md) | On held-out REALTALK and ConvoMem, evidence recall rose from 45.14% to 53.44% and from 71.13% to 77.61% against Dialogue, without a model. | No measured difference from BM25 with embeddings on either set. It lost on preference questions, 61.3% to 73.1%. |
| [Nearby conversation](EVIDENCE.md) | LoCoMo citation recall rose from 62.66% to 70.12%. QMSum recall rose from 9.00% to 12.03%. | BM25 with neighbors nearly tied Spectral on LoCoMo. QMSum missed all evidence on 23 questions, up from 17. |
| [Meeting passages](MEETING_PASSAGES.md) | At 40 messages, QMSum coverage rose from 10.17% to 11.25% on validation and from 12.03% to 13.25% on test. Recognition keys recovered 112 and 86 more turns than literal tokens. | Uses more messages and fewer bytes on average. The gain is uncertain at Dialogue's actual usage. BM25 anchors remain competitive. |
| [Prioritizing replies](REPLY_RANKING.md) | At six messages, LoCoMo citation recall rose from 43.34% to 54.78%. MiniCPM cited an annotated message on 182 temporal questions, up from 163. | Exact answers with a matching citation moved from 38 to 39. BM25 with the same reply selector reached 55.72% recall. The selector adds time to each turn. |
| [Distinctive words in a conversation](SCENE_RETRIEVAL.md) | On 1,201 reserved FriendsQA questions, LocalIdf put an answer first 647 times, ahead of Combined at 601 and BM25 at 567. | BM25 with LocalIdf reached 643. The effect depends on the selector. LoCoMo recall fell 4.55 points against Combined. This measures retrieval only. |
| [Extracting an answer from one message](SCENE_ANSWERS.md) | Emory's evaluator scored 201 exact answers with LocalIdf, 196 with Combined and 182 with BM25. Adding LocalIdf to BM25 reached 203. | The difference from Combined is inconclusive. Just three more exact answers came from 135 extra LocalIdf requests for word positions. |
| [Learning quotation boundaries](LEARNED_SPANS.md) | With the same first messages and actor replies, exact answers rose from 201 to 263. Changing existing quotations alone reached 245. | The broader rule quoted 26 more unlisted messages. Literal alignment tied recognition at 263. The test questions were familiar. |
| [Selecting a delivered citation](CITATION_CHOICE.md) | Keeping the extractor fixed, exact answers rose from 282 to 321. Using a cutoff kept 305 with 290 unlisted quotes. On LoCoMo, LocalIdf evidence hits rose from 542 to 655 across ten conversations. | Source selection transferred poorly to QMSum. The cutoff lost 13 hits there. The contribution of recognition keys alone remains uncertain. |
| [Recognition](RECOGNITION_RESULTS.md) | ROC AUC reached 0.9946 on lexical re-encounters. | MinHash reached 0.9988 there. Spectral scored 0.4875 on PAWS adversarial paraphrases. |
| [Reviewing word order](ORDER_REVIEW.md) | On PAWS-Wiki, the trained model got 6,982 of 8,000 pairs right (87.28%). Landmark positions added 78 correct decisions over literal word order. | Needs supervised training and a specified source. |
| [Reviewing competing sources](ORDER_CONSENSUS.md) | With all 8,000 sources enrolled, ROC AUC rose from 0.4875 for familiarity to 0.6128 with five sources and 0.6747 with a wider review. Literal order at the same depth scored 0.6679. Renaming IDs changed 352 scores before and zero after. | Most of the lift came from reviewing more candidates. Completing ties improved consistency. Review never establishes identity. |
| [Recognition at a past decision](RECOGNITION_CLOCK.md) | All 5,882 recognition results matched a separate brain with only earlier sessions. Indexed history lookup took 13.21 µs vs 670.07 µs with 25,000 unrelated records. | The replay tests isolation. The timing uses synthetic data. Neither measures paraphrase accuracy. |
| [Ordered episodes](EPISODES.md) | Can cite exceptions, loops and unfinished runs. | On shared predictions, tied the last-cue baseline on Helpdesk and lost 0.51 percentage points on BPI. |
| [Graph and situation history](AGENT_TURN.md) | Tests verify visibility, time, vetoes on disputed sources, traceable exceptions and feedback after restart. | No independent estimate of their effect on answer accuracy. |
| [Calendar hints](CALENDAR_ANSWERS.md) | With the same six dated messages, exact answers with a matching citation rose from 13 to 42 of 320 temporal LoCoMo questions. | One local reader on a previously examined corpus. The hints added 7.25 prompt tokens on average. |
| [Retrieval and cited answers](RETRIEVAL_ANSWERS.md) | With hints in all four conditions, Dialogue scored 38 of 320, BM25 with neighbors 36, Balanced 42 and plain BM25 37. | Dialogue vs BM25 with neighbors had a paired interval of −2.99 to +3.97 percentage points. No clear advantage. |
| [Checking a copied message date](PERIOD_ANSWERS.md) | On Balanced, accepting the period suggestions raised exact answers with matching citations from 71 to 79 for Gemma and 42 to 51 for MiniCPM. | Gemma gained in three of ten conversations. Its paired interval starts at zero. Two changed replies cited an unlisted source. |
| [Linking dates to events](EVENT_DATES.md) | Gemma kept 79 with five fewer suggestions. Extending the check to relative days raised MiniCPM Balanced from 51 to 63. | Calendar arithmetic alone reached 65. The event check withheld two correct suggestions. Results reuse the same 320 questions. |
| [Selecting a time by citation](SOURCE_TIMES.md) | MiniCPM Combined rose from 63 to 71 with additional source checks and to 77 with selection and review together. | Thirteen of the 14 gains came from the four conversations used for development. Selection was a follow-up on the same questions. |
| [Agent answers](MEASURED_RECORD.md) | In the earlier 280-question LoCoMo experiment, containment went from 11.79% to 13.57%. | The effect was inconclusive (paired p = 0.3833). That experiment predates this combined turn. |

These are separate experiments with different tasks and controls. Adding
their gains would overstate what happens in one turn.

The [session comparison](RECOGNITION_CLOCK.md#session-recognition-on-16-december-2026)
found lower medians in 20 of 24 synthetic cases and 23 of 24 on a repeat. With
4,096 records and 16 observations per request, rotating sessions took
3.47 ms at the median, down from 5.67 ms. The repeat took 3.61 ms, down
from 6.63 ms. One case with no active records slowed down both times.
All 5,882 LoCoMo recognition results still matched the separate
earlier-session brain.

The [dialogue selector](DIALOGUE_BUDGET.md) now stops when its context
budget fills. Selecting six messages from grouped episodes took 18.58 µs
at the median, down from 99.21 µs. A repeat measured 17.08 µs, down
from 84.71 µs. All 1,682 scored LoCoMo and QMSum retrieval rows stayed
identical. These timings exclude ranking and inference.

The [meeting passage comparison](MEETING_PASSAGES.md#faster-passage-delivery)
includes search, ranking and numbered delivery. Median time fell from
3.87 to 2.64 ms on QMSum validation and from 3.47 to 2.44 ms on test.
Both versions selected identical sources and anchor links in all 962
pairs. The larger measured saving came from streaming recognition keys
into the ranker. The model and packing rules stayed fixed.

## Query routing on BEIR

[Protocol](internal/DOCUMENT_ROUTING_PROTOCOL.md) · [Scores and paired intervals](routing-results.json) · [All routed rankings](assets/routing-ranks.zip) · [Reader](../crates/spectral/examples/routed_documents.rs)

This follow-up used the **previously inspected** BEIR test sets. The
original [fixed-method comparison](BEIR.md) remains the reference.
The new policy chooses a scorer before retrieval. If the query contains
two or more multi-word statements, it uses whole-document TF-IDF cosine.
Otherwise it uses Passage, which rewards a strong local match. The reader
receives text alone and runs one scorer. No source reviews enter this test.

| Collection | Queries | Passage chosen | TF-IDF chosen | BM25 | TF-IDF | Passage | Routed |
|---|---:|---:|---:|---:|---:|---:|---:|
| SciFact | 300 | 296 | 4 | 0.6888 | 0.6618 | 0.7114 | 0.7115 |
| NFCorpus | 323 | 320 | 3 | 0.3224 | 0.3206 | 0.3385 | 0.3382 |
| ArguAna | 1,406 | 0 | 1,406 | 0.3931 | 0.5416 | 0.4467 | 0.5416 |
| **Equal-weight mean nDCG@10** | **2,029** | **616** | **1,413** | **0.4681** | **0.5080** | **0.4989** | **0.5304** |

The routed mean exceeded the best fixed mean by **0.0224**. The rule
almost perfectly separated the collections. It made exactly the TF-IDF
choices on ArguAna and changed only seven rankings relative to Passage
on the other two collections. A new collection mixing short questions
and long statements would be a stronger test of generalization.

| Against Passage | Wins | Ties | Losses | Mean change | Paired 95% interval |
|---|---:|---:|---:|---:|---:|
| SciFact | 2 | 296 | 2 | +0.0001 | −0.0016 to +0.0018 |
| NFCorpus | 1 | 320 | 2 | −0.0003 | −0.0012 to +0.0003 |
| ArguAna | 584 | 641 | 181 | +0.0949 | +0.0829 to +0.1066 |

Intervals describe variation within each existing collection. They do
not account for the choice of rule after seeing the original scores. The
scorer keeps requests with missing references in the denominator and
compares every raw offset with the declared original ranking before
removing self matches. The [full report](routing-results.json) includes
recall@100, MRR@10 and comparisons against all three fixed scorers.

### Use it in an agent

```rust
let index = brain.document_index(request.visibility)?;
let evidence = brain.prepare_turn(&request)
    .with_routed_documents(&index, 10)
    .with_graph()
    .deliver()?;
println!("{:?}", evidence.routed_ranking);
```

This explicit selection records `routed-documents-v1` on the receipt.
The default turn is unchanged. Choose [reviewed search](AGENT_TURN.md)
when using relevance judgments. Graph facts, history and dialogue remain
separate evidence. The BEIR scores above measure the document ranker alone.

### Reproduce the result

Download the three verified archives into `beir-data` using the
[original instructions](BEIR.md). From the repository root, use Python 3.10+
and fresh output directories.

```sh
python3 -m zipfile -e docs/assets/beir-ranks.zip beir-saved
python3 -m zipfile -e docs/assets/routing-ranks.zip routed-saved
python3 -B scripts/routing_replay.py --data beir-data --baseline beir-saved \
  --runs routed-saved --output routed-saved/results.json
diff -u docs/routing-results.json routed-saved/results.json
```

Rebuild the reader for a new run. The scorer verifies the SHA-256 of each
baseline file against the original report.

```sh
cargo build --release --locked --no-default-features -p spectral --example routed_documents
python3 -B scripts/routing_replay.py --data beir-data --baseline beir-saved \
  --reader target/release/examples/routed_documents --runs routed-fresh \
  --output routed-fresh/results.json
diff -u docs/routing-results.json routed-fresh/results.json
```

## What does a complete turn cost?

[All three runs](turn-stage-results.json) · [Fixture and checks](../crates/spectral/examples/agent_turn.rs) · [Agent guide](AGENT_TURN.md)

The earlier build already reused document postings. It still compared
every document and materialized the entire episode history on each turn.
The current build can validate the same open database and time interval
before reading just the shortlisted rows. It also selects episodes containing
the final observation, then checks each complete episode for conflicting,
missing, future or live-session evidence.

In a temporary brain with **1,000 extra records**, the median of the three
paired reductions in median latency was **76.1% with index reuse** and
**9.5% when rebuilding each turn**. The first number applies to repeated
questions with a stable, eligible index. Each pair below shows milliseconds
per turn as median / p95. Index construction is shown separately.

| Run | Earlier with reuse | Current with reuse | Earlier index build | Current index build |
|---|---:|---:|---:|---:|
| 1 | 7.295 / 10.876 | 2.100 / 3.472 | 17.346 | 12.974 |
| 2 | 6.365 / 8.588 | 1.524 / 2.889 | 6.763 | 16.567 |
| 3 | 7.323 / 10.102 | 1.125 / 2.360 | 7.903 | 10.614 |

Preparing the index cost more in two runs. In the second run, the extra
setup time exceeded the savings on the first turn. Changes to source
versions, permissions or time eligibility can force a full comparison.
These figures do not predict latency on a constantly changing brain.

### One option at a time

The following trials all used the current build and the same reusable
index. Each turn delivered one source. The review explicitly favored the
staging checklist. The historical rejection concerned the other source.
The example checks the returned evidence and verifies that inspection
created no retrieval events. Each column reports the median of the
three run statistics in milliseconds.

| Configuration | Median | p95 | What the agent received |
|---|---:|---:|---|
| Direct Passage | 0.458 | 1.141 | General manual |
| Direct with observations | 0.619 | 1.262 | Same manual and two recognition results |
| Reviewed with observations | 0.776 | 1.692 | Staging checklist in first place |
| Reviewed plus history | 1.386 | 2.708 | Also two prior source reports, three episodes and the exception |
| Reviewed plus graph | 0.807 | 1.911 | Also one linked fact |
| Reviewed plus dialogue | 0.879 | 1.858 | Also a maintenance notice |
| All of these options | 1.601 | 2.626 | Checklist plus all four types of evidence |

History added the most time among these options. The values measure whole
turns, so differences include interactions and timing noise. The fixture
tests availability of evidence and attribution. It cannot tell us whether
the agent would have answered better.

### Timing method

We built the prior and current sources locally on an Apple M4 with Rust
1.97.1. Each process ran the small example and then added 1,000 inventory
records in groups of five. The two builds ran in alternating order, followed
by the current stage comparison. Each phase rotates variant order, discards
eight warm-up rounds and measures 100 turns per variant. The two tables use
separate trials. The host was shared and the numbers vary between runs.
Only the current implementation ships with this working tree.

The registry was unavailable. The local build used cached dependencies
in a nine-crate workspace without the two external benchmark crates,
Criterion or optional FastEmbed. All changed Rust sources matched the
working tree byte for byte. To measure the current version on a machine
with the regular workspace dependencies, run the following commands.

```sh
export CARGO_PROFILE_RELEASE_OPT_LEVEL=2
export CARGO_PROFILE_RELEASE_LTO=false
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
cargo run --release --locked --no-default-features -p spectral --example agent_turn -- --timing 1000 100
cargo run --release --locked --no-default-features -p spectral --example agent_turn -- --stages 1000 100
```
