# Recognizing a recurring situation in Spectral

**Historical review.** See [implementation results and current behavior](recognition-implementation-2026-12-15.md) for the follow-up changes. The linked diagnostic now exercises the updated engine.

Review of the December 15 working tree at `a0320e6`, including the pending scoped recognition and encounter changes. [Reproduce the controls](../../crates/spectral-graph/examples/recognition_review.rs). No runtime defaults changed.

**The most promising connection is the order of observations within an episode.** In a controlled replay, six individual observations were all `Familiar`. Two past episodes contained exactly those six observations. The order of the first four identified which episode was repeating, even though the latest exact match always pointed to the newer episode. That distinction changes which prior outcome is worth showing.

Spectrogram can describe a common progression across unrelated subjects. It also matched a garden picnic to a ledger export perfectly. Use it to study analogies. A claim about a specific memory, decision or outcome needs separate evidence.

## Findings in priority order

### 1. A second memory can supply the evidence that names the first

[Scoring](../../crates/spectral-recognition/src/score.rs#L225) takes the highest shingle containment across **all** candidates. The [identity gate](../../crates/spectral-recognition/src/score.rs#L294) uses that global maximum alongside the top candidate's score, coverage and lead. [Encounter](../../crates/spectral-graph/src/brain/encounter.rs#L149) can then select that candidate's history.

In the controlled pair, A stayed first with score 61.060, coverage 0.417 and containment 0.526. Appending three overlapping words to B raised B's containment from 0.526 to 0.684. This alone carried familiarity above 0.60, promoted A from `Familiar` to `Recognized` and returned A's history. B's 32 identifiers filled its landmark slots, isolating the shingle contribution.

**Fix first.** Keep aggregate familiarity for the question “Is anything here familiar?” Require the winning memory's own evidence to clear every absolute identity threshold. Keep the runner-up comparison. Regression test the above pair in both insertion orders and with B hidden.

### 2. A reversed decision can reinforce the decision it reverses

Adding “not” to “We decided to approve the nightly ledger export …” produced `Recognized`, familiarity 1.000 and fingerprint history for the approval. Writing the reversal under a fresh key credited the approval when [recurrence feedback](../../crates/spectral-graph/src/brain/encounter.rs#L56) was enabled. This write-back is [off by default](../../crates/spectral-graph/src/brain.rs#L246).

[Landmark extraction](../../crates/spectral-recognition/src/extract.rs#L36) filters ordinary “no”, “not” and “against”. [Pair hashes](../../crates/spectral-recognition/src/extract.rs#L305) discard pair direction. Short ordered runs and shingles retain some word order, yet the shared text can dominate. The match establishes that this decision came up again. It cannot establish which decision is current.

Keep the relationship visible as a possible revision. Check negation, roles, quantities and linked superseding facts before treating a match as agreement. Withhold automatic credit on conflict or unresolved direction. Track that a decision resurfaced separately from evidence that it was useful.

### 3. A later edit can inherit an earlier episode's continuation

The [same-key update](../../crates/spectral-ingest/src/sqlite_store.rs#L1781) replaces content and hash while preserving the original creation time and episode. [Exact history](../../crates/spectral-ingest/src/sqlite_store/encounter.rs#L90) compares current bytes, then orders follow-ups by the original timestamp. A correction supplied with February 1 and a new episode matched January 1 at 09:05 and returned the January 09:06 event as its successor.

Use distinct occurrence keys for repeated events today. For mutable facts, preserve an observation time and episode per version or abstain from reporting what followed those bytes when their first appearance is unknown. Keep the original row creation time for its existing purpose.

### 4. A pair can look useful before either memory has been retrieved

The [method filter](../../crates/spectral-ingest/src/sqlite_store.rs#L3947) can restrict retrieval events to sources a caller actually used. The rebuild then [adds every pair written in the same session](../../crates/spectral-ingest/src/sqlite_store.rs#L4020), even with that filter. With **zero retrieval events**, a turn-filtered rebuild produced one pair. At a minimum count of one, a fact about building hours was recommended alongside the ledger manager because they were saved together.

Keep separate counts for common origin, exposure and reported use. Compare each with the others before using a link to anticipate a need. The graph also has a shared origin rule. [Its source ID hashes content](../../crates/spectral-graph/src/brain.rs#L1698). Asserting one fact from Monday's memory returned the same triple for Tuesday's identical copy. Deduplicate that evidence by source document while keeping both occurrences for chronology.

### 5. Timing alone can identify an unrelated routine

The [centroid tracker](../../crates/spectral-recognition/src/stream.rs#L428) matched two music cues, “violin” and “sonata”, to payroll without any topic overlap. The matching weekday (0.20) and hour band (0.15) reached the 0.35 threshold and beat the other candidate. A centroid also [holds its selection](../../crates/spectral-recognition/src/stream.rs#L546) if subsequent evidence becomes inconclusive, until transfer or reset.

Require positive distinguishing content or a verified relation. Use time to resolve close candidates. Test when a lock should expire as evidence diverges. The separate [ordered tracker](../../crates/spectral-recognition/src/stream.rs#L280) seeds by the fraction of shared fields despite a comment promising rarity weighting. It has no catalog frequency term there.

### 6. Hidden memories can displace visible Spectrogram results

With the legacy feature enabled, the same public seed initially returned one public match. Adding a private copy of the seed reduced the public top one to zero. No private text appeared. [Cross-wing recall](../../crates/spectral-graph/src/brain.rs#L4137) loads up to 500 rows, ranks and truncates, then checks visibility. The [wing corpus used for novelty](../../crates/spectral-graph/src/brain.rs#L5169) also lacks a caller visibility boundary.

Keep this path experimental. Any successor should scope the catalog, reference corpus, document counts, competitors and continuations **before** scoring or limiting. Adding a hidden episode must leave the entire public response unchanged, including whether a match fires.

## Which connections carry which evidence?

| Connection | What the current code does | What it can establish |
|---|---|---|
| [Content fingerprints](../../crates/spectral-recognition/src/lib.rs#L291) | Up to 32 landmarks, nearby pairs, winnowed five-token runs and [exact bigram containment](../../crates/spectral-recognition/src/minhash.rs#L13). [Plain recognition](../../crates/spectral/src/lib.rs#L544) includes private data. Scoped scoring recomputes document frequencies and competitors. | Lexical re-encounter. The [default gates](../../crates/spectral-recognition/src/score.rs#L94) require 35% feature coverage, score 3, familiarity 0.60 and a 1.5× lead. Familiarity has no probability calibration. |
| [Scoped observations](../../crates/spectral-graph/src/brain/encounter.rs#L98) and [episodes](../../crates/spectral-ingest/src/ingest.rs#L230) | Verify visible versions, then score each observation independently. An exact match takes precedence in encounter history, with count, latest visible occurrence and strictly later visible records. Episode assignment uses an explicit ID or a 30-minute same-wing ingest gap. | What was recorded afterward. Missing index coverage permits exact history while leaving fingerprint recognition unavailable. Replaying historical imports needs explicit episode IDs and event times. |
| [Spectrogram](../../crates/spectral-spectrogram/src/analyzer.rs#L58) | An action type plus entity density, decision polarity, causal depth, emotional valence, temporal specificity and lexical novelty. Feature-gated and disabled for ordinary consumers. | A rough description of how a memory is phrased. The current content recognizer never consults these dimensions. |
| [Constellation fingerprints](../../crates/spectral-ingest/src/fingerprint.rs#L16) and [TACT](../../crates/spectral-tact/src/lib.rs) | Hash the two halls (memory types), wing (topic) and time bucket. [Ingest defaults](../../crates/spectral-ingest/src/ingest.rs#L70) cap pairing at 64 peers. TACT can look up these links when the query supplies hall and wing. | Possible neighbors. Many unrelated pairs have the same categories and timing. |
| [Ordered paths](../../crates/spectral-recognition/src/stream.rs#L223) and [session centroids](../../crates/spectral-recognition/src/stream.rs#L484) | A path tracks candidate positions with decay, skips, insertions, lead and loss rules. A centroid summarizes topic sets and timing across a session. | The order of fine-grained steps can distinguish routines that share a vocabulary. Coarse sessions may share topics while following different paths. Both trackers need a caller to supply a catalog and observations. |
| [Activity](../../crates/spectral-graph/src/brain.rs#L4734), [ambient context](../../crates/spectral-cascade/src/context.rs) and [spreading](../../crates/spectral-graph/src/spreading.rs#L27) | Activity enrolls redacted content without a normal episode ID. `probe_recent` joins text and [calls private recall](../../crates/spectral-graph/src/brain.rs#L4815). Focus and recency adjust ranking. Optional spreading adds same-episode or cross-session neighbors. | What may be relevant now. Joining text loses the boundaries needed to test transitions. |
| [Typed graph](../../crates/spectral-graph/src/brain.rs#L1670) and [history of assertions](../../crates/spectral-graph/src/graph_store.rs#L499) | Source-linked triples preserve who did what to whom. Functional predicates can [supersede earlier values](../../crates/spectral-graph/src/graph_store.rs#L290). Graph recall and time-specific reads are separate from fingerprint scoring. | When populated, these can test role direction, changes of state and whether an old assertion still applies. Absence of a triple leaves the question open. |
| [Document mentions](../../crates/spectral-graph/src/brain.rs#L3059) and [graph neighborhoods](../../crates/spectral-graph/src/brain.rs#L2978) | Ontology aliases resolve mentions to entities. Document ingestion records spans. Graph lookup expands from the entities in a query. | Different words can point to the same entity. An entity can participate in many unrelated events. |
| [Co-retrieval and lift](../../crates/spectral-graph/src/brain.rs#L3625) | Counts mix write sessions and retrieval events. Lift discounts popular partners. [Cascade defaults](../../crates/spectral-graph/src/cascade_layers.rs#L247) leave co-retrieval boosting and spreading off. | Which sources co-occur. Pair counts are symmetric and cannot tell us which came next. |
| [Turn receipts](../../crates/spectral/src/turn.rs#L304) and [feedback](../../crates/spectral/src/turn.rs#L428) | Turns recognize explicit observations separately from the query and defer reinforcement to a retry-safe outcome for used sources. [Ordinary cascade write-back](../../crates/spectral-graph/src/cascade_layers.rs#L486) credits returned hits. | Distinguish exposure, actual use and recurrence. Even a useful historical example can be out of date. |
| [Foundational context](../../crates/spectral-graph/src/brain.rs#L5238), [decay](../../crates/spectral-archivist/src/decay.rs#L22) and [query reranking](../../crates/spectral/src/retrieve.rs#L274) | The context block selects high-signal memories. Maintenance adjusts strength by reinforcement recency. Optional query scoring and suppression of outdated facts operate on retrieved hits. | Priority for display. A heavily reinforced fact can still describe a different situation. |
| [Consolidation and provenance](../../crates/spectral-graph/src/brain.rs#L3403), [duplicate detection](../../crates/spectral-archivist/src/duplicates.rs) and [federation](../../crates/spectral-graph/src/federation.rs#L380) | Co-use clusters can produce summaries with source drill-down. Word overlap flags duplicates. Federation merges ranked results and tracks origin. | Corroboration depends on independent origins. A summary, its source and a synchronized copy can all describe a single observation. |

**Integration check.** The adjacent Permagent checkout has moved beyond the [August audit](consumer-gap-2026-08-19.md). Its feature-gated server hook passes `user_query` to a detached verdict observer after building recall results (`goose-server/src/brain_ops.rs:369`). The turn wrapper supplies query and context (`goose/src/brain_handle.rs:433`). The consent-checked ambient hook logs wing, source, event type and length (`goose/src/recognition_sink.rs:415`). None of those paths runs the ordered tracker. This is a source inspection only. It establishes neither installed feature flags nor production usage.

## What Spectrogram contributes

The [original audit](SPECTROGRAM_AUDIT.md#L62) proposed matching content peaks and checking alignment across an episode. The content recognizer implements the first part. Order across observations lives in a separate tracker. Spectrogram's own [novelty](../../crates/spectral-spectrogram/src/dimensions.rs#L362) now checks how many longer words are absent from a bounded same-wing corpus. A new word can appear in a familiar routine, and familiar words can describe a new event.

[Resonance matching](../../crates/spectral-spectrogram/src/matching.rs#L43) requires the same action and at least three of six numeric values within tolerance. Every matching dimension contributes equally, including two zeros. The three stored peak dimensions do not influence ranking. A different decision about a garden picnic scored 6/6 against moving a ledger export to Tuesday. Deciding **against** moving that export scored 5/6. [Substring rules](../../crates/spectral-spectrogram/src/dimensions.rs#L25) read “now” as negative through “no” and “membership” as a task through “ship”.

The [Tier 0 result](ORACLE_TIER0.md#L155) of 0/500 changed contexts showed that the live retrieval path ignored these features. [R38's controlled comparison](r38-resonance-enriched-result-2026-08-18.md#L21) actually used them. Across 369 questions in two LoCoMo conversations, replacing eight of 48 full-text hits with resonance matches reduced evidence recall by 1.43 or 2.15 percentage points with descriptions held fixed, and 2.50 points without descriptions. The descriptions themselves helped full-text search. Those tests answer a retrieval question. They leave open whether a sequence of actions can identify a familiar progression.

The [public recognition results](../RECOGNITION_RESULTS.md) separately report peak-pair AUC of 0.9946 on lexical re-encounters and 0.4875 on adversarial paraphrases. [R42](r42-discriminative-margin-result-2026-08-19.md) raised exact recognition from 83.8% to 90.6% but introduced 0.1% wrong identities. Keep the stricter margin and test new evidence independently.

## Can order recover the right episode?

Two routines end with the same volume-full alert. A follows inventory → finance → receipts → checksums → backups. B reverses those five steps. A later records removal of old archives. B later records an increased quota. The catalog excludes both outcomes. In the stored history, B is one week newer.

All six individual observations came back `Familiar`. The alert had two exact occurrences. The latest was B, followed by the quota increase. The two centroids tied. The ordered tracker selected A on the fourth cue of A and B on the fourth cue of B. This gives a reason to surface the earlier A sequence during an A replay while retaining B as the latest literal occurrence.

I replayed all 120 permutations of the first five observations, keeping the sixth fixed. Each run started with fresh trackers. For the cross-project controls I used operations and gardening sentences with deliberately aligned actions (observation → discovery → decision → task → reflection → advice). The experimental variant replaced topic landmarks with one Spectrogram action label. It used no numeric dimensions. The final row also changed the live weekday and hour.

| Catalog and replay | Two stored orders correctly selected | Other orders with any lock | Correct next cue on early locks in other orders |
|---|---:|---:|---:|
| Same project, content landmarks | 2/2 at cue 4 | 38/118 | 2/18 |
| Different projects, content landmarks | 0/2 | 0/118 | No early locks |
| Different projects, action labels | 2/2 at cue 4 | 66/118 | 0/14 |
| Different projects, action labels and changed time | 0/2 | 0/118 | No early locks |

A lock is the tracker's selection of a segment and position. The last column compares the first lock's next reference position with the next actual cue, only when both exist and the next actual cue precedes the fixed ending. It is a diagnostic computed by the example. The tracker itself issues no prediction. Many permutations share meaningful partial paths, and the algorithm tolerates noise. These counts measure ambiguity in this fixture. They cannot estimate real-world false alerts or prove that a recorded action solved a problem.

## What I would build next

1. **Protect identity and chronology first.** Add the candidate isolation, reversal, edited-version and hidden-row controls above. Preserve independent facts about exact bytes, lexical similarity and conflicting evidence.
2. **Run ordered recognition silently alongside turns.** Build references from visible, versioned episodes ending before the live session. Feed only consented, independent observations with boundaries. Exclude the system's own recall output, repeated copies and summaries of the same source. Reset when scope changes, a source disappears or a session ends.
3. **Return the evidence for a pattern separately.** Show matched source keys, order, skipped steps, competing histories and divergence. Require a distinctive content anchor or a verified directed relation before naming an episode. Let action labels suggest a possible analogy. Suppress recommendations on ties, stale facts or contradiction. Keep an analogy out of identity scoring and automatic reinforcement.
4. **Test what the connection buys.** Hold out later sessions and whole projects. Reveal one cue at a time, comparing latest exact, independent fingerprints, centroid, ordered landmarks and landmarks with added action or graph evidence. Include time-matched unrelated sessions, role swaps, reversed decisions, duplicate sources, partial paths, edits, deletion and hidden rows. Track wrong named episodes, abstentions, false alerts per hour, steps of advance notice and whether the next visible event was useful. Require improvement over latest exact at the same alert budget before surfacing a prompt.

For the replay above, a useful response would be “This sequence matches the January 1 run through the checksum step. That run later recorded archive cleanup. The more recent run followed a different order and recorded a quota increase.” The user can see both precedents and judge which applies.

## Reproduce

```sh
cargo run -p spectral-graph --example recognition_review --features spectrogram-legacy
```

The example uses temporary stores and synthetic data. Five runs produced identical output. The graph, recognition and Spectrogram suites passed 527 tests with two ignored Linux diagnostics. The registry was unreachable for `fastembed`, so verification used a temporary offline workspace linking the working sources, with uncached optional and benchmark dependencies omitted. The repository manifests and lockfile were unchanged.
