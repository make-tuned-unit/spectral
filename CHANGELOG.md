# Changelog

All notable changes to Spectral will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Benchmark integrity

- Harmony QA now uses neutral session IDs during indexing and reading, restores
  dataset keys for scoring and separates pre-fix checkpoints. The [QA report](docs/HARMONY_QA.md)
  documents the full LongMemEval-S run and a 100-question LongMemEval-M sample.

### Conversations

- Added [conversation search](docs/CONVERSATION_SEARCH.md), which ranks a
  message by its own words, its neighbors and its conversation. Use
  `TurnPlan::with_conversations` for a turn with a receipt or
  `Brain::recall_conversation` for a lookup. It needs no model. On two
  held-out sets it found 8.3 and 6.5 points more evidence than Dialogue and
  showed no measured difference from BM25 combined with embeddings.
- Conversation search now counts a message for more when it was said by
  whoever the question is about, or in the first person. Receipts say
  `conversations-v2`, and `set_speaker_cue(false)` restores the first rule.
  On two new held-out sets, 27 ConvoMem users and BEAM, it found 82.65% and
  37.65% of the evidence, against 79.83% and 33.31% for the first rule. On
  ConvoMem it beat all five embedding methods. On BEAM it tied with BM25 and
  embeddings over the user's messages only. Callers with an embedding model
  can pass it to `conversation_index_with`. With MiniLM it found 86.83% and
  40.28%, ahead of every method on both sets within 40 messages and 6,000
  bytes. At BEAM's other budgets it tied with the best embedding method.
- `Brain::turn` now searches conversations when the request's policy is
  `TurnPolicyVersion::ConversationsV2` or `ConversationsV1`, with no index
  from the caller. The brain keeps one index for each audience, refreshes it
  at each turn's `now`, and drops it on `forget` and `vacuum`. It delivers up
  to 40 messages and 6,000 bytes. On all 1,439 LoCoMo and 661 REALTALK
  questions it delivered the same messages as `with_conversations` with that
  budget. The default policy is unchanged. On two BEIR collections saved as
  notes it found 65.64% and 8.58% of the relevant documents within 6,000
  bytes, against 67.44% and 7.52% for the default. Neither difference is
  clear, and these were development splits. The default turn has no byte
  limit, and its 40 notes, about 61,000 bytes, held 88.55% and 19.25%. On
  the second collection, nDCG@10 fell from 0.2823 to 0.2118. See
  `docs/internal/conversations-on-notes-result-2026-12-16.md`. Given the
  default turn's own budget of 40 notes and no byte limit, conversation
  search held 88.17% and 22.41%, and nDCG@10 was 0.6312 and 0.3006. That
  leaves it a candidate for notes, unconfirmed until a run on the unused
  test splits. See `docs/internal/notes-same-budget-result-2026-12-17.md`.
  The meaning policies still need `with_conversations` and an index with a
  model.
- Added `ConversationIndex::set_date_cue`, off by default and unproven. A
  message saved on a day or in a month the question names counts for more.
  Each match has a new `date` part. Receipts say `conversations-dates-v2`,
  or the matching `-v1` and meaning labels, and plain turns accept
  `ConversationsDatesV2` and `ConversationsDatesV1`. On LoCoMo's 182
  questions that name a period it found 7.80 points more evidence within 40
  messages and 6,000 bytes, with a weight chosen on those questions. A check
  written beforehand did not confirm it: of 20 such questions on ConvoMem
  and BEAM it changed one, which lost its evidence. Those sets date their
  sessions by position, one day each, so they could barely test it. See
  `docs/internal/conversation-dates-result-2026-12-17.md`.
- Incremental `ConversationIndex` refreshes (`apply_changes` when no rows are
  removed) now update only the affected conversations via a slot-native
  layout instead of rebuilding the corpus layout on every single-message write.
  On the 57,000-message brain, a single-message refresh fell from 89.8 million
  to 1.17 million CPU instructions (76.8× faster) and a save-plus-turn cycle
  (`saveturn`) fell from 160.62 million to 74.63 million instructions (−53.5%,
  2.15× faster); steady-state `turn` without writes measured 45.34 million vs
  42.84 million instructions. All frozen rankings remain bit-identical across
  LoCoMo (1,439/1,439), REALTALK (661/661), SciFact (809/809 on `v1`/`v2`/
  `v2_40`), and NFCorpus (324/324 on `v1`/`v2`/`v2_40`).
- Added `TurnBudget` (`TurnBudget::conversations()`, `TurnBudget::notes()`,
  `TurnBudget::new`) with `Brain::turn_with_budget` and `TurnPlan::with_budget`,
  plus `ConversationIndex::set_isolate_notes` and `TurnPlan::with_isolate_notes`
  so long notes and mixed note/conversation brains can drop the 6,000-byte chat
  cap and keep unlabeled note episodes from bleeding neighbor or whole-episode
  scores into each other while preserving labeled chat propagation.
- Added `Brain::conversation_index_cached`, backed by a persistent, versioned,
  visibility-scoped `memory_vectors` SQLite table keyed by `(memory_id, model_id)`
  and bound to `content_hash`. Unchanged visible messages reload with zero
  `Embedder::embed` calls across restarts, edits invalidate only the modified
  memory, read-only opens read cached vectors without mutating disk, and
  `Brain::forget` purges cached vectors across all models (verified under D1–D4
  deletion guarantees).
- Added opt-in `ConversationIndex::set_event_date_cue` and
  `TurnPlan::with_event_date_cue`, which matches explicit mentioned periods and
  relative date expressions (`yesterday`, `tomorrow`, `last month`, `next month`)
  resolved against observation time separately from `set_date_cue`, recovering
  forward-planned events saved in earlier months.
- Added opt-in non-destructive contradiction and supersession surfacing via
  `detect_hit_conflicts` and `TurnPlan::with_conflict_check`
  (`EvidenceTurn::hit_conflicts`, `HitConflict`, `HitConflictKind`), flagging
  cross-session attribute supersessions and deterministic polarity/direction
  reversals across delivered hits without deleting or hiding any source.
- Added the **Spectral Harmony Engine** (`TurnPolicyVersion::HarmonyV1`,
  `TurnPlan::with_harmony`, `TurnPlan::with_harmony_kept`, `Brain::harmony_search`,
  `Brain::structural_analogies`, `HarmonyConfig`, `HarmonyHits`, `HarmonyMatch`,
  `HarmonyTelemetry`, `HarmonyLayer`, `ConceptBridgeHit`), compiling and uniting
  all three re-architected first-generation layers plus a zero-neural
  morphological/concept bridge as first-class, zero-LLM, zero-embedding-model,
  visibility- and clock-scoped channels alongside Lexical/Dialogue retrieval
  and Outcome Ledger vetoes, with precomputed `CognitiveProfile` slots,
  O(1) cached `obs_days` observation bounds, and cached `speaker_terms` on
  `ConversationIndex` (`0.54–0.57 ms/q` on LoCoMo/REALTALK, `0.93–1.71 ms/q` on
  ConvoMem / BEAM 100K+500K / BEAM 1M / LongMemEval-S, `5.27 ms/q` on
  474-session LongMemEval-M haystacks, `2.82 ms` p50 at 57,000 memories):
  - **Cognitive Spectrography v5** (`spectral_core::cognitive`, re-exported via
    `spectral_spectrogram::{ActionType, CognitiveProfile, QuerySpectralTarget, SpectralAlignment}`,
    now compiled into default Spectral with `BrainBuilder::spectrogram(bool)`):
    precomputed compact 10-dimensional signature (`entity_density`,
    `decision_polarity`, `causal_depth`, `emotional_valence`,
    `temporal_specificity`, `change_signal`, `preference_signal` for explicit
    user preferences and standing instructions, `quantity_signal` for counts,
    durations, clock times, and concrete user activities, `assertiveness`,
    `is_question`), asymmetric epistemic, preference, and quantitative
    query-to-answer resonance (`want_preference`, `want_quantity`,
    `wants_enumeration`, interrogative-only temporal detection), **clock-scoped
    relative temporal-window grounding** (`ConversationIndex::relative_time_window_scores`
    resolving `"in the past two weeks"`, `"a month ago"`, `"last week"`,
    `"recently"` against `context.now` and O(1) `obs_days`), **role- and
    budget-safe Cognitive Q→A Resonance Transfer**, bi-temporal belief-update &
    calendar alignment, and symmetric cross-domain structural analogy on live
    observations via `Brain::structural_analogies`.
  - **Temporal-Landmark Constellation Fingerprinting v4**
    (`ConversationIndex::constellation_probe`, `ConstellationHit`,
    `spectral_tact::make_landmark_constellation_hash`): Shazam-style rare
    content-landmark pairs split across turns within an episode (excluding
    cached speaker labels and pairs already co-occurring on a single turn) with
    irregular-morphology landmark fallback, unified `slot_speaker_alignment`,
    sublinear multi-pair accumulation, and turn-length normalization.
  - **Cognitive-Guided Brain-Local Distributional ACR v4**
    (`ConversationIndex::acr_bridge_probe`, `AcrBridgeHit`,
    `AcrBridgeKind::{CrossSessionBridge, DistributionalPmi, EpisodeMidRange}`):
    cognitive- and speaker-polarity-guided seed selection, quality-gated
    ultra-rare entity unigram AND adjacent content-bigram cross-session bridging
    (`O(|a|+|b|)` sorted-slot intersection), brain-local episodic PMI
    co-occurrence bridging learned strictly from this brain's visible history
    (zero external weights, purged cleanly under D1–D5), unified
    `slot_speaker_alignment` across named and `User`/`Assistant` roles,
    two-turn bridge-to-reply dialogue handoffs, 2-hop visible knowledge-graph
    provenance bridging when an ontology is present, and resonance-gated
    mid-range episode spread.
  - **Zero-Model Irregular Morphology & Directional Concept Lattice**
    (`spectral_core::lexicon`, `ConversationIndex::concept_bridge_probe`):
    bidirectional irregular English morphology (`bought <-> buy`,
    `children <-> kids`) and strictly directional general-concept -> instance
    frames (`pet -> dog/cat/puppy`, baking/citrus, delivery, photography,
    electronics, research, citations/privacy, museums/charity, wardrobe, etc.)
    pre-stemmed once per process via SQLite FTS5 Porter, speaker-polarity gated,
    IDF-weighted, and declarative-only.
  - **Two-Pass Calibrated Fusion, Top-Anchor Episode Synergy & Zero-Model
    Submodular Multi-Facet Coverage:** two-pass top-pool score-floor calibration
    (`rescue_scale`), sublinear multi-layer combination (`best + 0.65 * rest`)
    with Cross-Session Harmonic Triangle Lock (`1.18x` / `1.26x`), high-confidence
    top-anchor episode-level harmonic synergy (`ep_count == 0`), zero-model
    submodular multi-facet coverage reranking (`ConversationIndex::query_facet_coverage`,
    `QueryFacetCoverage`), budget-aware spillover & enumeration episode
    diversity, wall-of-text single-turn budget guard, closed-loop Outcome Ledger
    trust (`Used` lift + `Wrong` active demotion & veto),
    `Brain::persist_landmark_constellations` into `constellation_fingerprints`
    (inheriting `ON DELETE CASCADE` under D1–D5 with O(log N) PK range-seek
    fast-exit), `TurnPlan::with_structural_analogies`, and deterministic
    provenance-bound `Brain::consolidate_episode`.
  - **Standard Benchmark Results (zero LLM, zero embedding model — see [docs/HARMONY_BENCHMARK.md](docs/HARMONY_BENCHMARK.md)):**
    - **`LongMemEval-M` retrieval (frozen Harmony v7.2)**
      (every fifth answerable row, 94 questions, 44,576
      sessions — ~474 sessions / ~1.5M tokens per question, 459,404 turns,
      `5.27 ms/q`): standard session retrieval rose `R@5 = 79.78% → 80.87%`
      (`multi-session +4.92 pp`, `single-session-preference +16.67 pp`,
      `user`/`assistant`/`knowledge-update` all `100%`), `R@10 = 89.07% →
      90.71%` (`all-gold = 84.04% → 87.23%`, `temporal-reasoning +3.23 pp`),
      `R@40t = 92.90% → 93.44%`; exact turn recall at `40msg/6KB` rose `79.68%
      → 83.96%` (`+8` turns / `+4.28 pp`, `8/0`, `p = 7.81e-3`, every
      individual layer zero-broken `6/0, 5/0, 5/0, 6/0`, Turn MRR `0.6176 →
      0.6820`, `+0.0644` super-additive); `6msg/6KB` rose `65.24% → 68.98%`
      (`+7` turns, `10/3`, Turn MRR `+0.0674`); `40msg/200KB` rose `88.24% →
      89.84%` (`3/0`).
    - **BEAM `1M`** (35 one-million-token chats, 625 questions, 5,357 gold
      turns, 74,630 messages — pristine untouched on v6.1 at `22.87%` `+21`
      `p = 0.0504`; frozen v7.2 at `1.10 ms/q`): primary `40msg/6KB` `22.48% →
      22.74%` (`+14`, all 4 layers positive, `ACR +18` `p = 0.030`,
      `instruction_following +4.55 pp`, `temporal_reasoning +3.15 pp`, MRR
      `0.4604`); `6msg/6KB` `Spectrography v5 +25` (`p = 5.87e-3`, `full` MRR
      `+0.0157`); `40msg/24KB` `24.98% → 25.20%` (`+12`, all 4 layers positive).
    - **ConvoMem `--rest`** (27 new personas, 793 questions, 957 gold turns,
      92,952 messages, untouched on v5, frozen v7.2): primary `40msg/6KB` turn
      recall `82.65% → 84.01%` (`+13` turns / `+1.36 pp`, `19/6`, `p = 0.0146`,
      beating published `BM25+MiniLM` `79.94%` by `+4.07 pp` and `MiniLM`
      `77.53%` by `+6.48 pp`, all 4 layers positive, 0 negative categories);
      `6msg/6KB` hit an all-time high `65.31% → 71.58%` (`+60` turns /
      `+6.27 pp`, `66/6`, `p = 7.26e-14`, Session Recall `86.94%`, 5/5
      categories improved); `40msg/24KB` `83.18% → 84.64%` (`+14`, `18/4`,
      `p = 4.34e-3`, `ACR 7/0`).
    - **LongMemEval-S** (470 answerable questions, 890 gold sessions, 886 gold
      turns, 231,595 turns, untouched on v5, frozen v7.2 at `1.10 ms/q`):
      standard session retrieval reached `R@5 = 91.91%`, `R@10 = 95.96%` (`+7`,
      `7/0`, `p = 0.0156`, `all-gold = 93.83%`, `single-session-preference` R@5
      `+3.33 pp` / R@10 `+6.67 pp`), `R@40t = 97.42%` (`all-gold = 96.17%`);
      exact turn recall beat every individual layer across all three budgets:
      `6msg/6KB` `75.28% → 79.23%` (`+35` turns / `+3.95 pp`, `42/7`,
      `p = 3.62e-7`, Turn MRR `0.7417`), `40msg/6KB` `90.97% → 92.10%` (`+10`),
      and `40msg/200KB` `95.03% → 96.28%` (`+11`, `12/1`, `p = 3.42e-3`, Turn
      MRR `0.7470`).
    - **LoCoMo** (`0.54 ms/q`, 1,438 exact aligned questions, 2,132 gold
      turns): `6msg/6KB` `55.96% → 58.86%` (`+62`, `95/33`, `p = 3.81e-8`, all
      4 layers individually significant); `40msg/6KB` `78.99% → 80.11%` (`+24`,
      `38/14`, `p = 1.20e-3`); `40msg/24KB` `80.44%`.
    - **REALTALK** (`0.57 ms/q`, 661 questions): `6msg/6KB` `60.90% → 64.38%`
      (`+40` sessions, `54/14`, `p = 1.11e-6`); `40msg/6KB` `84.36% → 86.01%`
      (`+19`, `23/4`, `p = 3.11e-4`); `40msg/24KB` `87.58%`.
    - **ConvoMem-20** (`0.93 ms/q`, 588 questions): `6msg/6KB` hit `80.00% →
      84.37%` (`+31` sessions, `38/7`, `p = 3.12e-6`, all 4 layers positive);
      `40msg/6KB` `94.37%` (`-2`, `p = 0.69` n.s.).
    - **BEAM `100K` + `500K`** (55 chats, 984 questions, diagnostic, `1.38
      ms/q`): at `40msg/6KB` all 4 individual layers are significant
      (`Spectrogram +26`, `Constellation +26`, `ACR v4 +37` `p = 2.93e-5`
      hitting `38.63%` vs `BM25+MiniLM user-only` `38.47%`, `Concept +32`
      `p = 2.56e-4` hitting `38.50%`, `full +21` reaching `38.21%`);
      `40msg/24KB` `44.09%` (`+14`).
    - **57,000-Memory Scale (`brain50k_b`):** `2.84 ms` p50 (6msg) / `2.82 ms`
      p50 (40msg) / `5.12 ms` p95 unloaded. All existing frozen policies remain
      100% bit-identical and D1–D5 deletion guarantees remain 12/12 green.

### Several agents on one memory

- When a turn or a search finds that a write landed while it gathered its
  answer, it now starts over instead of failing. This covers `turn`,
  `deliver` and `deliver_timed`, and on `Brain`: `recall`, `recall_at`,
  `recall_local`, `recall_local_at`, `recall_graph`,
  `recall_graph_in_context`, `recall_conversation`, `harmony_search`,
  `harmony_search_traced`, `structural_analogies`,
  `persist_landmark_constellations`, `probe`, `probe_recent`,
  `recognize_scoped`, `recognize_situation`, `review_recognition`,
  `review_consensus`, `encounter`, `triples_from_memory`,
  `conversation_index_cached`, `refresh_conversation_index`,
  `workflow_index`, `workflow_index_with`, `routine_tracker` and
  `routine_tracker_with_config`. Before, each of these returned an
  `Error::Schema`, and only some of the texts said to retry. Calls made
  directly on `spectral::graph::brain::Brain` do not start over.
- In a load test with eight agents on 67,918 messages, each asking and saving
  without a pause, all 1,200 turns got their answer. Before, 264 of 298 turns
  failed. The median turn took 65 to 309 ms, depending on its kind, instead
  of 235 ms to 3.5 seconds. With one agent, a turn and its save together take
  as long as before. Where the turn uses recognition, the save takes 3.5 ms
  instead of 2.8 and the turn is faster by at least as much, because the save
  now brings the kept view up to date. A save beside eight agents that search
  conversations takes longer, 25 to 73 ms instead of 7 to 20. Simulated use
  on 8 Intel Xeon processors at 2.2 GHz.
- An overtaken try records no delivery, no retrieval event and no feedback.
  Two things can remain from it: vectors that a cached conversation index
  had already stored, and deliveries and withdrawals of earlier turns that
  were still waiting to be written.
- A write through the same open brain waits before it writes, for up to
  half a second, while a question that was already being asked again is
  still open. A call that writes in several steps waits once. A save waits
  after the caller's own summary or extraction and before it prepares the
  note. `ingest_activity` and `reclassify_wings_in` wait before each note
  they write. Withdrawing a turn and recording a delivery do not wait. So
  one slow question can hold back each of these writes by up to half a
  second.
- Writes that had passed their wait already, and writes by another program,
  are not held back. If such writes keep landing, the caller gets the new
  `Error::Changed` after at least six tries and half a second. Code that
  matches every `Error` needs an arm for it. `TurnTimings::attempts` counts
  the tries of a turn that succeeded, and code that builds a `TurnTimings`
  itself must set it.
- An embedder is asked again for the texts of an overtaken try. Building a
  cached conversation index over 200 notes asked for 200 texts once without
  a save in the middle, twice with one save and four times with three.
  Vectors of a build that finished are reused.
- What an open brain keeps for recall and recognition now follows the clock of
  each question and the saves in between. Once `now` had passed the time of a
  note, forward or back, the next question looked at every note again. For
  recognition two saves in a row did the same. Recall now looks only at the
  notes whose dates the clock passed, as long as these dates are at most a
  sixteenth of the number of notes, or 64. Recognition looks only at the
  notes that the clock leaves out, with the same limit. Answers do not
  change: tests compare them with those of a brain opened anew, after saves,
  corrections, deletions, sessions and clock steps in random order.
- Not changed: a save chooses its episode and its links before it writes
  and does not check them again. Two saves that begin at the same moment
  can each start an episode and miss the link to each other, and a save
  beside a `forget` of a linked note can fail with a foreign-key error.
  Writes that waited for the same question begin together, which makes
  this more likely.
- A save now holds recognition from before the note is written until its
  fingerprints are in, or until enrolling them has failed. Before, a
  question in between failed with "incomplete recognition index". If
  another program is in the middle of a save, a scored question looks for
  the missing fingerprints for about 20 milliseconds before it fails that way.

### Recognition & Adaptive Turns

- Added [fragment location checks](docs/FRAGMENT_LOCATIONS.md#when-one-ending-matters)
  on episode indexes and live turns. A second possible ending proves
  ambiguity. Full replay also reuses comparisons of repeated text and
  rules out impossible word orders before visiting matching runs.

- Added [fragment replay](docs/FRAGMENT_LOCATIONS.md) for shortened
  observations. The optional turn map shows historical positions,
  competing placements and possible conflicts in the original text.
  Exact recognition, delivery and feedback keep their existing rules.

- Added [recognition maps](docs/LIVE_RUNS.md#locate-the-recognized-records).
  A turn can check whether independent fingerprint winners fit one ordered
  placement, locate records shared by every placement and show whether
  each such record was delivered. Ambiguity stays visible.
- A turn with history and a verified routine can reuse the tracker's
  ordered records and indexes. The store still supplies history when
  a single-record episode or a partial run might change the answer.
- Added CJK and unspaced-script overlapping bigram tokenization in
  `spectral-recognition` (`extract.rs`, `minhash.rs`) so unspaced Chinese and
  Japanese text can be recognized without affecting space-separated scripts
  (all 623 frozen recognition cues remain 100% bit-identical).
- Upgraded `spectral_recognition::detect_conflict` (now re-exported) to detect
  conservative opposing antonym flips (`Polarity`) and unequal-length
  cross-pivot argument inversions (`Direction`) without triggering on clause
  fronting.
- Added two-tier structural-template episode and situation matching
  (`normalize_template`, `parameter_diffs`, `EpisodeIndex::compare_patterns`,
  `Brain::situation_outcomes_by_template`, `Brain::unlink_situation_template`,
  `TurnPlan::with_pattern_history`, `EvidenceTurn::similar_outcomes`,
  `EvidenceTurn::pattern_episodes`) so recurring operational sequences differing
  only in timestamps, UUIDs, IPs, hex IDs, numbers, or host indices match while
  keeping exact matches strictly segregated from template matches and exposing
  concrete parameter diffs (`StepVariation`).
- Added scoped, clock-bounded streaming `RoutineTracker` (`Brain::routine_tracker`,
  `Brain::routine_tracker_with_config`, `RoutineEvent`) wrapping
  `spectral_recognition::StreamTracker` over verified visible prior episodes
  without exposing raw episode or session IDs.
- Added opt-in durable ledger-backed adaptive outcome reranking and vetoes via
  `Brain::ledger_outcomes_for_keys` (`LedgerOutcomeSummary`) and
  `TurnPlan::with_ledger_outcomes` (`EvidenceTurn::outcome_adjustments`,
  `OutcomeAdjustment`), applying bounded logarithmic lifts for clean committed
  `Used` evidence and auditable demotion vetoes with dispute flags for `Wrong`/
  `Rejected`/`Contested` evidence across conversations, documents, and cascade
  while leaving unreported exposures and `Ignored` reports neutral and keeping
  all demoted hits delivered.
- Added `EvidenceTurn::render_evidence_pack` to render delivered receipt-
  attributable sources, inline dispute warnings, surfaced conflicts, prior
  outcomes, exact/template episode precedents, associative connections, and
  graph facts into clearly separated sections.
- Settled the `wal_autocheckpoint` quiet-machine benchmark bar on the
  57,000-message brain: raising `memory.db` to 4,000/8,000 or `recognition.db`
  to 4,000 failed the preregistered mean/p99 bar, so both databases keep
  SQLite's default `1000` (see `docs/TURN_TIMING.md`).

### Retrieval

- Fixed the ranking for a reader with a limited view after a note leaves that
  view. Someone who may see at most one note in 24, such as a `Public` reader
  of a mostly private memory or a turn whose clock lies before most notes,
  gets a small index of just those notes, and it was changed in place. FTS5
  goes on counting a note that is deleted from such an index, and every score
  depends on that count. So after a correction to one of these notes, after
  the end of its validity, or after a question from the session it belongs
  to, a brain that stayed open ranked the others differently from one opened
  anew. In a test with 100 public among 4,000 notes, one corrected note
  changed 12 of 150 `recall` answers and 127 of 150 `recall_topk_fts`
  answers, and 4 and 24 of these returned other notes. The small index is now
  built again when a note leaves it, and still grows in place.
- Ordinary search keeps a list of notes for each word it is asked for. A word
  that no note holds now counts towards the limit on these lists, and a long
  word counts by its length. Such words stayed in memory until the next
  deletion: 30,000 questions with a new one each left 5.9 MB behind, and 3,000
  with a word of 8,000 letters another 23.2 MB. The same questions now leave
  3.5 and 2.4 MB.
- Fixed a search that failed with "string or blob too big" once a note held
  one of its words more than 8,388,608 times. It also failed for readers who
  may not see that note. SQLite now scores such a word itself.
- Fixed `Brain::recall` returning too few results, or none, to a `Team`,
  `Org` or `Public` audience when notes it may not see matched better. The
  link and topic tiers filled their limit first and filtered afterwards.
  Every tier now applies the audience in SQL before its limit, as word
  search already did. `MemoryStore` gains `fingerprint_search_scoped` and
  `wing_search_scoped`. `spectral_tact::retrieve_scoped` is new, and
  `retrieve_memories_scoped`, `extractor::search` and
  `Brain::tact_retrieve_with_k_scoped` now take the audience.
- Topic search, which runs when a brain has topic rules or the caller names
  a focus topic, now ranks the topic's notes by whole words with BM25, like
  word search. It used to count substrings, so "art" matched "start", and it
  returned notes that had been merged into a summary. Notes that match
  nothing still follow in order of signal. With LoCoMo and REALTALK filed
  under one topic, it found 10.1 and 12.9 points more of the evidence within
  40 messages. The topic cache is gone. At 4,000 notes, a search after a
  save now costs 33.7 million CPU instructions instead of 114.6 million,
  about what a cached search used to cost.
- `Brain::refresh_document_index` brings a document index up to date after
  saves, edits and deletions. It reads and tokenizes only new and edited
  memories, recognizing unchanged text by its stored hash and unchanged
  times by their stored values. Every score equals a new index's, bit for
  bit, which tests check after random sequences of changes. With 4,000 notes
  a refresh after one save costs 28.3 million CPU instructions, and the next
  turn 6.0 million. A turn given the stale index used to build a whole new
  one, at 1,180 million. It now updates a copy of the stale one, at 223.9
  million, and still reports that it did not reuse the index. The first
  TF-IDF search after a refresh works out the cosine norms, which took 18
  million more. A build costs about the same as before, 1,203 million
  against 1,197 million. `DocumentIndex::update` does the same for documents
  you supply, and `DocumentChanges` reports what changed. A failed update
  leaves the index unsearchable, and the next update starts it again from
  empty. `DocumentIndex` is now `Clone`.
- Looking up names in the ontology is faster. Every lookup lowercased every
  name again, searched them in order for an exact match, and measured the
  edit distance from each word of the text to every name. A brain now keeps
  its names lowercased with an exact-match map, and skips any name whose
  length or letters show it cannot reach a score that would be kept or beat
  the best so far. Results are unchanged, which a test checks against the
  old code. A graph recall whose question names nobody cost 128.8 million
  CPU instructions with 1,000 entities and now costs 1.6 million. With
  5,000 it cost 690.1 million and now costs 6.3 million.
- Fixed `Canonicalizer::with_fuzzy_threshold(0.0)` panicking when a word
  resembled no name at all. Such a word now matches nothing.

### Saving

- `Brain::remember` now saves a note, its links, episode, session,
  declarative density and signature in one transaction instead of four
  (five with a session). A failure now leaves none of them rather than a
  note without its density or signature. `SqliteStore::write_remembered` is
  new.
- Saving into a long session no longer slows down. Each save stored a
  co-retrieval row for every earlier note in the session, so a save into a
  session of 1,000 cost 368.8 million CPU instructions against 13.7 million
  into one of 20. Session pairs are now worked out from `memory_sessions`
  when `related_memories` or `recommend_by_lift` reads them, with the same
  counts. The same save now costs 30.1 million. Reading is cheaper too: for
  a note in that session, `recommend` costs 16.4 million instead of 4,226
  million, and `related_memories` 5.1 million instead of 7.0. In a session
  of 20, `related_memories` costs 0.42 million instead of 0.33. Opening a
  brain written by an earlier version removes its stored session rows once.
  If that brain's last rebuild was limited to some retrieval methods, its
  stored rows held no session pairs, so the removal undercounts them: run
  `rebuild_co_retrieval_index` once after upgrading.
- **Breaking:** a memory saved without an episode ID now joins only an
  episode that all its readers may know about. Until now a public memory
  could take over the ID of a private episode, and a private save could split
  a public conversation or hold it together, which changed what public
  readers were told. A save that fewer readers may see also no longer moves
  the end of an episode. In a brain that mixes visibilities, a public memory
  that follows private ones therefore starts or continues an episode of its
  own. An identical retry no longer creates another episode. `episodes` has a new
  column `audience`, empty for existing rows. `EpisodeJoin` has a
  `visibility`, `EpisodeJoin::applied_to` takes the widest one so far, and
  `MemoryStore::find_recent_episode` takes the visibility of the memory.
- Fixed episode counts when saves alternate between supplied episode IDs.
  A supplied ID was joined only if it was the most recently ended episode;
  otherwise its count went back to 1 and its preview was replaced. Joining
  is now one SQL statement keyed by ID, so concurrent saves also all count.
  `MemoryStore::join_episode` and `ingest::prepare_ingest`, which no longer
  writes, are new.
- A brain no longer stores constellation links for notes that neither the
  caller nor a wing rule filed under a topic. Those notes fall back to
  `general`, and their links were read only when a caller focused on
  `general`. There, on LoCoMo and REALTALK filed this way, recall found 2.39
  [+0.62, +4.09] and 1.87 [+0.60, +3.17] points more evidence within 40
  messages without them. A default brain of 300 notes now holds no links
  instead of 17,120, and its file is 0.56 MB instead of 4.83 MB. A save into
  1,000 notes costs 13.5 million CPU instructions instead of 29.3 million.
  `BrainConfig::fingerprints = Some(true)`, or the new
  `BrainBuilder::fingerprints(true)`, keeps every link. Without it,
  `Brain::fingerprint_neighbors` finds nothing for an unfiled note, and the
  accuracy bench's `SPECTRAL_BFS_HOPS` lever expands over co-retrieval
  alone. The ingest layer's `IngestConfig::fingerprint_unfiled` controls
  this and defaults to `true` there.
- Refreshing a conversation index after one new message costs 47.0 million
  CPU instructions at 4,000 messages instead of 74.3 million, and 7.8 instead
  of 11.9 at 500. It reads text only for rows whose stored hash it does not
  hold, and works out a row's times again only when its time columns change.
  A fresh index costs 4% more.
- A conversation index refresh now reads only the rows that changed, when
  every change since its last refresh came through the same brain and there
  were at most 4,096. After one new message it costs 8.6 million CPU
  instructions on a brain of 5,000 messages instead of 53.3 million, and
  89.8 million instead of 671.9 million on one of about 57,000. After any
  deletion or a `vacuum`, which empty this in-memory log, or after a write
  through another connection, the next refresh reads every row as before. A
  conversation turn right after a save costs 19.4 million instead of 65.7
  million at 5,000 messages, and 124.9 million instead of 559.8 million at
  50,000. A turn with nothing new costs 9.5 and 36.7 million instead of 11.1
  and 44.1: it no longer opens a new tokenizer for each question, and it
  sorts only the leading candidates. Results are unchanged, on all 1,439
  LoCoMo and 661 REALTALK questions and both BEIR collections.
- A kept conversation index now follows the clock of each turn. Whenever
  `now` had passed the time of a message, forward or back, a refresh read
  every row again, and that is the rule when several agents save and ask in
  turn. It now reads only the messages in between and those that changed, as
  long as these are at most an eighth of all, or 64, and the clock is at most
  five minutes behind the latest one that the index has served. On a brain of
  67,918 messages, a turn whose clock goes back over 1 to 29 messages, or
  forward again, takes 6 to 7 ms of CPU time instead of 318 to 375. A turn
  after a save that its clock does not reach takes 7 ms instead of 321 to
  340. A clock further back costs about as much as before. So do the first
  build, a turn after a write by another program, and a refresh in a brain
  opened read-only. After 361 turns the process took 435 MB instead of 530.
  Measured on an Intel Xeon at 2.2 GHz.
- A kept conversation index now sums its vectors for
  `vector_debias_components` in the order of a new index, so the last bits of
  these scores agree. `keys_for_digests` and the landmark pairs come in that
  order too. Default answers depend on none of this.
- Building a conversation index costs half as much: 603 million CPU
  instructions instead of 1,201 million on a brain of about 5,000 messages,
  and 6,434 million instead of 12,985 million on one of about 57,000. A
  document index of the same rows costs about a third less: 1,028 million
  instead of 1,550 million, and 11,870 million instead of 18,278 million.
  SQLite no longer sorts every token by word and row, since they arrive in
  that order, which the index checks. Word fragments use a cheaper hash,
  seeded once per process, and an ASCII word is lowercased without Unicode
  tables.

### Deletion

- `forget` now removes a note and its fingerprints in one step for everyone
  who uses the same open brain. Before, a `repair_derivations` that ran on
  another thread at that moment could store the fingerprints again, although
  the report said that the note was fully forgotten. In a test with 300
  deletions beside repairs, 138 notes had fingerprints again, 91 of them
  after such a report. And a note saved under the same key between the two
  steps lost its own fingerprints, so recognition refused every question that
  covers it until a repair. Another program that has the brain open can still
  get between them. It shows as an orphaned or a missing entry in
  `derivation_health`, and a `repair_derivations` whose limit is above the
  number of notes mends it.
- Fixed `Brain::vacuum` returning `Ok` while forgotten text was still on
  disk. This happened when another connection kept reading for more than
  five seconds. It now finishes the databases it can and returns the new
  `Error::VacuumBlocked` naming the rest. Repeat any erasure that ran beside
  a long-lived reader.

### Recognition across sessions

- `recognition.db` stores a 16-character hexadecimal memory ID as an integer
  key in its pair, gram, signature and band tables, instead of as text. Any
  other ID stays text. On a brain of about 57,000 messages the file is 17%
  smaller after a vacuum, 433.8 MB instead of 523.5 MB. Against text IDs
  right after a vacuum, `recognize` costs 12.9% fewer CPU instructions
  there, `recognize_scoped` 10.7% fewer, a save 6% to 9% fewer and a forget
  1.7% fewer, and a turn costs the same. Recognition results are unchanged:
  on 623 cues through unguarded, scoped and situation recognition at 57,000
  messages, and on all 1,439 LoCoMo and 661 REALTALK questions and both BEIR
  collections. New brains use keys. An older brain keeps text IDs, and each
  operation costs within 2% of what it did, until its first `Brain::vacuum`
  converts it in one transaction. That vacuum cost 106 billion CPU
  instructions against 33 billion for a plain one, and later vacuums cost 27
  billion. If the conversion fails, the file keeps text IDs and the erase
  still runs. Other open handles switch to keys at their next operation.
  Earlier versions cannot open a brain with keys, including any brain this
  version creates.
  See [upgrading an existing brain](docs/operational-considerations.md#upgrading-an-existing-brain).
- Fixed a case where current-session or future copies could change a
  turn's recognition verdict, its confidence or which earlier uses it found.
  [Replayed every LoCoMo observation](docs/RECOGNITION_CLOCK.md) against a
  separate brain containing only earlier sessions.
- Used the existing hash index to narrow episode lookup. Exact text and
  all visible steps still determine the evidence, including unresolved runs.

### Cited answers

- Added `Brain::cited_context` to check numbered sources against the
  delivery ledger and optionally resolve relative dates using each
  statement's own observation time. Looking up a citation records no use.
- Added a [paired LoCoMo replay](docs/CALENDAR_ANSWERS.md). One local reader
  returned 42 exact answers with matching citations using hints, up from
  13 with the same dated messages across 320 temporal questions.

### Document routing and repeated turns

- Added opt-in `DocumentRanking::for_query` and
  `TurnPlan::with_routed_documents`. The [exploratory comparison](docs/ENGINE_LIFT.md)
  covers all 2,029 queries in the original three BEIR collections.
- Unchanged, fully covered document indexes can skip the corpus rescan.
  History turns materialize only episodes containing the final observation.
  The agent example now measures components separately with `--stages`.

### Evidence and feedback in one agent turn

- [Evidence boundaries](docs/EVIDENCE_BOUNDARIES.md) now apply to reused
  document and conversation search, Harmony, dialogue and source outcomes.
  A note linked to the current session cannot vote as a previous source.
  Reports that change during evidence gathering cause a retry.
- Harmony considers the turn ledger before filling message and byte limits.
  `HarmonyMatch::pre_ledger_rank` records the comparison at that budget.
  With vetoes enabled, rejected sources keep direct matches but cannot lend
  lexical weight to neighbors. Showing history adds no duplicate use bonus. Restoring
  edited text cannot restore the original receipt's review.
- Rebuilding co-retrieval pairs checks the scope of retrieval events. Added
  nullable `retrieval_events.scope_rank`. Events without a scope count as
  private on rebuild. Previously built pairs remain until rebuilt.
- Recognition reports `insufficient_features` when fingerprints cannot
  establish novelty. Exact history remains available.
- Concurrent conversation searches use separate locks per visibility.
  Dialogue avoids decoding the same anchor twice. Cascade reranking skips
  unused query terms.

- **Breaking:** a use reported in a narrower scope than a memory's visibility
  no longer raises that memory's score. All its readers share the score, so a
  private use could change what public readers were shown, and in which order.
  The same holds for the feedback of `recall_with` and of a repeated
  observation. The ledger still keeps every report for its own scope. Scores
  raised before this change stay as they are. `MemoryStore::reinforce_batch`
  takes the reader's scope and has no default any more. The graph API
  treats `commit_outcome` as private. Use `commit_outcome_scoped` to
  specify the audience of a report without a receipt.
- The conflict check now orders a corrected memory by the time of its
  correction. It used the time the memory was first saved, so a correction
  could be reported as superseded by an older statement.
- Sources used together now count a report only after the moment it was made,
  as history and the ledger do.
- Added `TurnPlan::deliver_timed` to split one delivery into evidence,
  recognition, receipt and ledger time. Reviewed turns now read one direct
  hit and fetch the selected sources together. The
  [lockstep comparison](docs/TURN_TIMING.md) also found that most slow
  ledger writes coincide with SQLite checkpoints.
- A turn no longer writes to an index of delivered sources by outcome. No
  query used it, yet every delivery and every reported outcome changed it.
  On a compacted copy of a brain of about 57,000 messages, a turn that
  delivers 39 sources and then reports outcomes adds 85 pages to SQLite's
  write-ahead log instead of 92. It checkpoints about 9% less often, writes
  7% fewer bytes and costs 3% fewer CPU instructions. Opening a brain written
  by an earlier version drops the index once, in about 7 ms on that brain.
  Until later writes reuse the 7.5 MB this frees, a turn there writes as many
  bytes and costs as many instructions as before, though it still
  checkpoints 5% less often. A read-only open leaves the index in place. See
  [where a delivery's pages go](docs/TURN_TIMING.md#where-a-deliverys-pages-go).
- Added [`Brain::prepare_turn`](docs/AGENT_TURN.md) to combine recognition,
  reviewed search, episode comparisons, prior outcomes, conversation and
  graph evidence. One receipt names the delivered sources. `review_turn`
  checks a relevance judgment against the stored delivery.
  `with_reviewed_index` can reuse a caller's index after checking the
  scope and all visible source revisions.
- Fixed temporal turns recording a retrieval event before an agent
  reported an outcome. The verification search in `forget` also avoids
  logging a hash of deleted content. Standalone top-k search still records
  its own event.
- Scoped graph traversal now checks the seed, endpoints, edges and document
  links at the requested time. Hidden bridges no longer expose neighbors.
  Repeated assertions at the same visibility preserve the entity's origin.

### Learning from explicit source reviews

- Added `DocumentIndex::review` and `with_reviews` for local relevance
  judgments tied to the reviewed source text. Inspect the original rank,
  up to two supporting questions and any qualifying rejection.
- Added `ReviewedDocuments::compare` to recover sources that fall off the
  shortlist. The [BEIR follow-up](docs/REVIEWED_SOURCES.md) includes the
  training protocol, replayable rankings and an offline explorer.

### Source use by situation

- Added [`turn_in_situation` and `situation_outcomes`](docs/SITUATION_OUTCOMES.md).
  Inspect the current sources that earlier sessions used, rejected or
  explicitly ignored for an exact sequence of observations. A session
  reporting both use and rejection counts once and remains visible.
- Added owner-controlled `unlink_situation`. Existing turns stay unlinked.
  Editing a source breaks its links even if its old text is later restored.

### Comparing repeated episodes

- Added the read-only `Brain::episode_index` and a [working example](crates/spectral/examples/compare_episodes.rs).
  Compare what followed a cue alone with what followed a repeated sequence.
  A conflicting or incomplete episode can supply a precedent without voting.
- Added [public event-log checks](docs/EPISODES.md) for sequence evidence,
  coverage and exceptions. Unique sequence recognition, recall and feedback
  keep their existing behavior.

### Document retrieval and BEIR

- Added `Brain::document_index` for repeated search over visible, currently
  valid memories. It supports Passage, BM25 and TF-IDF rankings without
  changing default recall.
- Added a [BEIR evaluation](docs/BEIR.md) with saved rankings, an offline
  explorer and a scoring check against NIST trec_eval.

### Dialogue retrieval and public evidence

- Added read-only `Brain::recall_dialogue`. It can include the visible turns
  before and after a ranked hit within a turn count and byte budget.
  Existing recall and feedback defaults are unchanged.
- Added an [evidence replay](docs/EVIDENCE.md) and
  [offline report](docs/assets/evidence.html) for LoCoMo and QMSum.
  The replay checks exact source IDs, swapped observations and two BM25
  controls. The report opens on cases where Dialogue lost evidence.

### Ordered recognition and connections

- `CentroidTracker` indexes routines by topic and updates the session
  score only when its evidence or timing changes. The
  [replay](crates/spectral-recognition/examples/centroid_latency.rs)
  measures both rare topics and topics shared by half the catalog.
- Connection lookups can now seek to the latest eligible uses of a
  memory. The first writable open builds the time index. Older read-only
  databases keep their existing schema. Feedback commits reuse prepared
  statements and read the reported turn through its occurrence ID.
  The [benchmark](crates/spectral-graph/examples/connection_latency.rs)
  reports read, delivery and commit times alongside database size.
- Added `Brain::recognize_situation`, `TurnResult.completion` and
  `TurnResult.connections`. An agent can recover one missing historical
  step and trace a shared memory to multiple observed cues. The
  [situation example](crates/spectral/examples/situation.rs) exercises both.
- Co-use lookups follow the memory and turn indexes even on databases
  without SQLite planner statistics. Situation lookups skip feedback
  from the supplied active session.
- Added read-only `recognize_sequence` and ordered evidence on turns. Repeated
  use of the same two visible content versions now appears in `used_together`.
- Feedback now checks each used memory against the version delivered to the
  agent. A delayed report cannot reinforce a replacement under the same key.
- Scoped recognition reuses frequent matches across four visibility levels
  within one cache budget. It preserves visible frequencies, ties and the
  runner-up. A verified single write updates the affected positions. Other
  changes rebuild eligibility. The `scoped_latency` example checks evidence
  in both `--compare` and `--mixed` modes.
- Writable opens index both ends of constellation links for edits and
  deletion. A link with the same hall at both ends now needs only one hall
  index entry. Hash lookups still check the wing. Metadata updates skip
  full-text reindexing.
- SQLite ingestion reads peer IDs, halls and timestamps from the recency
  index, borrows prepared writes and finds the newest episode by index.
  Added a paired `peer_lookup` benchmark and graph verification with
  `scoped_latency --verify-links`.
- `spectral-ingest` now builds without default features for applications
  providing their own store. SQLite-backed replication and federation
  remain enabled in the default configuration.
- Writable opens remove three duplicate hash indexes from `recognition.db`.
  The primary keys serve those searches. The indexes by memory ID remain.
- Candidate identity now requires the winner's own evidence. Changed decisions,
  values and role order can veto an identity claim. Edited content gets its
  own observation time and episode. Method-filtered rebuilds omit session pairs.
- The ambient path tracker requires a fresh match to start, renew or
  transfer a lock. When equally supported paths would exceed the configured
  limit, it drops the tied group. It also bounds temporary candidate storage.
- Shared Spectrogram searches filter by visibility before ranking.
  See the [implementation notes](docs/internal/recognition-implementation-2026-12-15.md)
  for storage and Rust API changes.

### Encounter history and feedback integrity

- Added `Brain::encounter`, a read-only view of fingerprint evidence,
  byte-identical copies and later visible memories in the selected episode.
  It orders records at the precision of their stored timestamps.
  Try `cargo run -p spectral --example encounter`.
- Added `Brain::recognize_scoped`. Turn observations now use the same
  visibility as recall. Existing brains need a [one-time repair](docs/operational-considerations.md#upgrading-an-existing-brain)
  before using scoped fingerprints. Query-only turns and the original
  `recognize` call remain available during the upgrade.
- Replacing a memory now refreshes all its recognition features in a
  sidecar transaction. Health checks detect stale revisions. Verification
  looks for residual feature and retry rows even without an enrollment marker.
- Activity ingestion indexes the redacted text and rejects key collisions
  outside the private activity wing. Activity retention removes fingerprints.
  The insert and update counts now exclude identical replays.
- A feedback retry no longer adds another co-access event. Outcomes,
  reinforcement and the event commit together. Conflicting replays, duplicate
  keys and unknown occurrences return errors.

### Added (hardening pass)
- `RecallOptions` and `RecallProfile` plus `Brain::recall_with`, a canonical
  integrated recall entry point that requires an explicit visibility boundary.
  Added `recall_cascade_scoped` to the umbrella crate; legacy `recall` remains a
  compatibility path.
- Bounded `derivation_health` and idempotent `repair_derivations` APIs for
  interrupted density, signature, recognition, content-hash, and spectrogram
  derivations.
- `RememberOpts::session_id` now persists an idempotent `memory_sessions`
  association. Same-session memories immediately contribute once to the
  co-retrieval index, and index rebuilds preserve those write-time pairs.

### Added (type-scoped predicate cardinality)
- `OntologyPredicate::single_valued_for` scopes functional cardinality to
  specific subject types, so `location` can retire for `person` while
  accumulating for `org`. Predicate names are unique in an ontology (they key
  the extraction prompt and domain/range validation), so this lives inside the
  single entry rather than requiring a duplicate. `single_valued` still means
  "functional across the whole domain", and both default empty.
  Fixes cardinality having been matched on predicate name alone, which would
  have leaked one subject type's cardinality onto another.
  `SupersessionCandidate` now carries `subject_type`.
- `supersession::ADJUDICATION_PROMPT` ships the closed question an adjudicator
  should put to its model, so library and consumer bind to one contract:
  choose among listed values or abstain, never extract from prose.

### Added (staleness adjudication seam)
- `spectral_graph::supersession`: deterministic detection of
  `(subject, predicate)` slots holding several live objects, plus an
  `Adjudicator` trait with a `NoOpAdjudicator` default — the same
  detect-deterministically / judge-pluggably split as
  `spectral_archivist`'s consolidation pass. `apply_adjudications` enforces a
  caller-supplied confidence threshold and returns a `SupersessionReport`.
  Shipped default retires nothing, so there is no behaviour change and no model
  dependency.
- `triple.superseded_by` / `superseded_by_agent` record which assertion caused
  a retirement and which agent decided, and `GraphStore::undo_supersession`
  reverses one event as a swap (reinstating the old value while leaving the new
  one live would break the functional-predicate invariant).
- `GraphStore::retire_conflicting_objects` resolves an adjudicated slot among
  facts already asserted. A verdict naming an object outside its candidate is
  counted `invalid_verdicts` and skipped, so an adjudicator can choose among
  existing facts but never introduce one or empty a slot.
- Intended consumer is Permagent's Librarian on a local 7B; see
  `docs/internal/DISPATCH-permagent-staleness-adjudication-2026-07-26.md`,
  including why the model is asked a closed question about detected conflicts
  rather than to extract triples from prose (extraction is the published
  accuracy bottleneck at ~44% on messy multi-value sentences).

### Added (bi-temporal fact validity)
- Predicates may now be declared `single_valued` in the ontology, turning on
  deterministic supersession: asserting a new object for an existing
  `(subject, predicate)` retires the previous assertion instead of leaving two
  live facts. The decision is made on the entity pair and predicate name alone
  — no embeddings, no similarity threshold, no LLM. Re-asserting an unchanged
  value is idempotent and does not churn the ledger.
- `triple` gains a `valid_to` column (bi-temporal: `asserted_at` is when this
  brain learned the fact, `valid_to` is when the fact stopped being true —
  Snodgrass & Ahn, 1985). Superseded assertions are retired, never deleted.
  `find_triples` returns only currently-valid assertions;
  `find_triples_as_of` answers historical questions; and
  `find_triples_including_superseded` exposes the raw ledger.
  `AssertResult::superseded` reports how many assertions a write retired.
- Fully backward compatible: the migration is an additive `ALTER TABLE`, rows
  written before it have `valid_to IS NULL` and stay visible, and predicates
  default to accumulating, so nothing changes until a predicate opts in.
- Motivated by the field scan: memory staleness ("high-relevance facts become
  confidently wrong over time") is a top open problem, and recent work reports
  RAG at 0.20–0.47 accuracy on evolving knowledge versus 0.95–1.00 for a
  deterministic supersession layer. See
  `docs/internal/field-scan-and-open-levers-2026-07-25.md`.

### Added (read concurrency)
- `SqliteStore` no longer serialises reads behind the write connection. A pool
  of read-only connections (`SqliteStoreConfig::read_pool_size`, default 4,
  `SPECTRAL_READ_POOL_SIZE` to override, 0/1 to disable) spreads hot read paths
  across separate WAL readers while writes keep the single connection, so write
  serialisation and last-write-wins semantics are unchanged. Concurrent recall
  throughput was previously hard-capped at ~483/sec no matter how many threads
  asked; it now reaches **869/sec at 8 threads (+80%)**, and single-threaded
  recall improved too. A size sweep shows the gain plateaus past 4 readers on a
  4-core host. Never applied to in-memory databases, where a second connection
  would be a different database. Retrieval is byte-identical (25-question
  oracle: 0 context-hash, 0 answer-key, 0 token differences), including
  read-after-write.

### Fixed
- Two tests passed a `TempDir` inline (`config(&TempDir::new().unwrap())`),
  which dropped it at the end of the statement and deleted the brain directory
  while the store still held it open. A single connection survived on an open
  fd; multiple WAL connections cannot, since shared-memory coordination needs
  the `-shm` file by path. Bound the directories.

### Changed (read-path performance)
- Wing/hall classification no longer recompiles its regexes on every call.
  `TactConfig` stores rules as pattern strings and `detect_wing`/`detect_hall`
  called `Regex::new` inside the match loop, so every TACT retrieval — i.e.
  every cascade recall — recompiled every rule. Compile-once caches added here
  and for four static patterns (`extract_query_terms`, `extract_fts_words`, and
  two in `spectral-spectrogram::dimensions`, which ran per memory at ingest).
  Classification 0.2828 ms → 0.0059 ms (48x); **cascade recall 5.38 ms → 1.48 ms
  (72% faster)** at 100 memories and 57% faster at 800; `recall_local` 89%
  faster. Retrieval is byte-identical (25-question oracle: 0 context-hash, 0
  answer-key, 0 token differences). No subsystem was removed or bypassed.
- Added `spectral_tact::retrieve_memories`, a sibling of `retrieve` that skips
  building `context_block`. The cascade path consumed only `memories` and
  discarded the formatted block. Measured null on its own; kept as elimination
  of wasted allocation. See `docs/internal/read-path-regex-cache-2026-07-25.md`,
  which also records the levers tested and rejected.

### Changed (write-path performance)
- Constellation fingerprint fan-out is now bounded. `generate_fingerprints`
  previously paired every new memory with *every* qualifying peer in its wing
  via an unbounded read, which made per-write cost grow linearly with corpus
  size (O(N) per write, O(N^2) stored edges) — ~73% of memories classify into
  the `general` wing, so each write paired against nearly the whole corpus.
  New `IngestConfig::max_fingerprint_peers` (default `Some(64)`), settable on
  an open brain via `Brain::set_max_fingerprint_peers`, with
  `SPECTRAL_MAX_FINGERPRINT_PEERS=0` restoring the legacy unbounded behaviour.
  Measured over 800 sequential writes: **63% faster**, per-write growth 12.2x
  → 2.8x, 73% fewer stored edges, and the advantage widens with corpus size.
  Retrieval is unchanged on 42 paired oracle questions across four routing
  shapes (0 contexts changed, 0 answer-key delta, 0 token delta). Peers are
  selected most-recent-first, matching the temporal locality these edges
  encode. See `docs/internal/fingerprint-fanout-cap-2026-07-25.md`, including
  the one path where behaviour does legitimately change.

### Changed (hardening pass)
- `Brain::forget` verification now fails closed and reports
  `VerificationStatus::{VerifiedClear, ResidualFound, VerificationFailed}`.
- Auto-created ontology entities are escaped through TOML serialization and
  persisted with atomic replacement instead of interpolated append strings.
- Neural comparison tooling now requires explicit `neural-bench` or
  `neural-baseline` features, keeping normal all-target verification free of
  ONNX Runtime platform constraints.
- Recognition now reserves identity-bearing `Recognized` verdicts for
  familiarity >= 0.60, and recurrence feedback reinforces only those verdicts.
  This prevents topical/same-template near misses from polluting recall state
  while preserving lower-confidence re-encounters as `Familiar`.
- Ambient reranking now adapts its mismatch penalty to lexical decisiveness:
  ambiguous queries receive stronger contextual disambiguation, while a top
  candidate with uniquely matching query terms retains explicit-query control.

### Changed (feat/porter-default)
- **Porter stemming is now the default FTS tokenizer** (`"porter unicode61"`). Plural/inflected queries bridge to singular content ("doctors" → "doctor") deterministically, at zero runtime cost — no LLM, no embeddings. Validated Tier-0 (zero-evidence questions 8→4, answer-key recall 51.8%→54.7% on LongMemEval-S) and Tier-1 (deterministic porter-only pipeline at parity with LLM-assisted query expansion, 46/60 vs 43/60). Configure via `BrainConfig::fts_tokenizer`, the `BrainBuilder::fts_tokenizer()` builder method, `SqliteStoreConfig::fts_tokenizer`, or the `SPECTRAL_FTS_TOKENIZER` env var; set `"unicode61"` (or empty) to restore unstemmed matching.
- **Automatic FTS tokenizer migration**: opening a brain whose FTS index was built with a different tokenizer triggers a one-time index rebuild (drop + recreate + repopulate; the memories table is untouched). Existing brains pick up porter stemming on next open with no re-ingest.
- **Re-rank pool widening is now a library knob**: `RecallTopKConfig::fetch_mult` (default 3) fetches `k × fetch_mult` FTS candidates as the re-ranking pool and truncates to `k` after re-ranking. Recovers evidence that broad stemmed matching pushes below the fixed bm25 LIMIT (+0.8pp temporal session recall at mult=3, ~+4% context tokens; validated in docs/internal/TIER1_PORTER_WIDEN.md). Previously bench-only via `SPECTRAL_TOPK_FETCH_MULT`; the env var remains as an ablation override in `spectral-bench-accuracy`. Set `fetch_mult: 1` to disable.

### Added (feat/fts-stopwords)
- **Optional FTS stopword filtering** (`SPECTRAL_FTS_STOPWORDS=1`, off by default). The second issue the possessive-recall investigation exposed: query terms like "is"/"what"/"the" match unrelated turns (a turn whose only overlap with the query is "is" enters the candidate pool as noise, and under a tight K can crowd out real matches). The filter uses a **conservative, homograph-safe** function-word set — deliberately excluding ambiguous tokens that are often content in personal memory (`it`/`IT`, `us`/`US`, `can`, `may`, `will`, `march`, `in`, `on`, `at`) — with a fallback that never empties an all-function-word query. Flag-gated (measure on the real bench before defaulting, per the porter/co-retrieval discipline). Verified deterministically: drops the "is"-only noise turn while keeping the answer turn; unit-tested for possessive stripping, stopword drop, empty-query guard, and homograph safety.

### Added (feat/layered-recall-and-ambient-consolidation)
- **Provenance-linked layered recall + ambient consolidation** — a deterministic, LLM-optional "abstraction ↔ ground-truth" layer, inspired by TencentDB-Agent-Memory's L0→L3 pyramid but built to Spectral's cheap/auditable constraints (no mandatory LLM, no embeddings). Three new `Brain` methods (also on the umbrella `spectral::Brain`):
  - `recall_with_provenance(query, config, visibility, max_sources)` → `Vec<LayeredHit>`: ordinary recall surfaces compact/consolidated memories (their now-consolidated sources are hidden), and each hit carries its ground-truth **source memories** resolved from `consolidation_edges`. The actor gets a short context *plus* the exact evidence each summary rests on — deterministic drill-down at no extra LLM cost. Directly targets the multi-session-aggregation failure mode (e.g., the actor re-deriving "these mentions are the same wedding" from scattered raw turns).
  - `consolidation_candidates(min_co_count, scan_limit)` → `Vec<ConsolidationCandidate>`: clusters unconsolidated memories the **ambient co-retrieval signal** (what usage repeatedly pulls together) groups, via union-find over `co_count`. The recognition **recurrence** signal (spectrogram/MinHash re-encounter, surfaced at write time via `RememberResult::recurrence`) is the complementary content-similarity gate. These deterministic signals pick *what recurs*, so any downstream summarizer only ever runs on high-value groups.
  - `consolidate_with(sources, target, tier, summarize)` / `consolidate_extractive(...)`: fold a cluster into one higher-`compaction_tier` memory whose content comes from a **pluggable summarizer closure** — the single optional-LLM seam. `consolidate_extractive` (longest source content) is the `$0` deterministic default; a consumer (Permagent's Librarian) can pass a *sparse* LLM closure gated by the candidate selection above, keeping cost near-zero. Sources are linked via `consolidation_edges` (hidden from ordinary recall, reachable through `recall_with_provenance`).
  - The design keeps Spectral's differentiation intact: the recognition/spectrogram + ambient-feedback engine is the deterministic driver; the LLM (if any) is sparse, gated, and replaceable by a `$0` fallback. End-to-end deterministic loop tested (`brain_tests::layered_consolidation_loop_deterministic_end_to_end`, `consolidate_with_accepts_a_custom_summarizer`). See docs/internal/layered-recall-tencentdb-lessons-2026-07-12.md.

### Added (bench/scale-validation)
- **Recognition validated at scale** (`spectral-bench-real --bin recognition_scale_bench`). The 12-item recognition bench proved the mechanism; this enrolls **300** templated incidents with overlapping domain vocabulary and stresses the real scale risk — false positives from chance overlap. With the shipped defaults (`shingle=2`, `min_similarity=0.15`): **ROC-AUC 0.996, exact re-encounter 1.00, degraded@72% 0.98, near-miss novel 1.00, unrelated novel 1.00** (zero false positives on either negative class). A config sweep **confirms the defaults**: `shingle=3` is strictly worse (AUC 0.996→0.946, degraded recall 0.98→0.78, because heavy degradation breaks 3-grams more than 2-grams) and `min_similarity` is insensitive across [0.15, 0.35]. The bench also documents the recognizer's contract — it is a *lexical* near-duplicate detector: it correctly calls textual near-duplicates familiar and differently-phrased domain-related text novel; distinguishing "same phrasing, different entity" is out of lexical scope by design. **Design cross-checked against the near-duplicate literature** (Broder shingling; Charikar SimHash; MMDS LSH; Koslicki & Zabeti containment-MinHash; SpotSigs): the two highest-value levers it recommends are already met or bettered — recognition scores **exact** shingle-set containment (`minhash::containment`, `lib.rs:205`), which is the unbiased ground truth that the recommended Bloom-filter containment *estimator* only approximates; and candidate generation uses an **exact inverted shingle index**, which the literature notes strictly dominates LSH banding on recall. SimHash is the wrong tool here (symmetric cosine, no containment — it can't score a fragment-in-document match). The one genuinely additive idea (SpotSigs stopword-anchored signatures) targets boilerplate-heavy web documents, a poor fit for short agent-memory items; logged as a future option, not adopted.
- **RRF-k robustness confirmed** (`--bin fts_fusion_experiment`): fused recall@1 is **1.00 across k ∈ [1, 300]** for the porter+unstemmed channel pair, so the field-default k=60 is a sound, non-fragile choice — no tuning burden.
- **Ambient feedback (lift anticipatory recall) validated at scale** (`--bin ambient_scale_bench`). 12 topics × 8 memories + one globally-popular memory, driven to a **1287-pair** co-retrieval graph with a diffuse popularity trap (each seed's raw co_count with the popular memory exceeds its co_count with its own topic siblings). Aggregated over all topic seeds: **precision@5 (same-topic) — lift 1.00 vs raw co_count 0.38**, and lift **never** surfaces the globally-popular memory (co_count's recommendations are 62% wrong-topic, dominated by the cross-topic/popular co-occurrences whose raw counts tie the genuine siblings). Lift maintains perfect topic targeting and fully suppresses the popularity trap at scale — confirming the `recommend`-by-lift design over `related_memories`-by-co_count.

### Added (feat/fts-fusion)
- **Stemmed + unstemmed RRF fusion for FTS recall** (`SPECTRAL_FTS_FUSION=1`, off by default). Porter stemming (the shipped default) is a recall device that trades away precision: it bridges `doctors`→`doctor` (a recall win) but also conflates `university`→`univers`←`universe`, so a short colliding distractor can outrank the answer at a tight `k`. With fusion on, the store maintains a second, **content-only, unstemmed (`unicode61`)** FTS index (`memories_fts_raw`, kept in sync by triggers, purged on delete by the AFTER DELETE trigger — no change to the forget path) and, at query time, fuses the porter-ranked and unstemmed-ranked lists by **Reciprocal Rank Fusion** (Cormack 2009, k=60). The unstemmed channel applies a **conservative regular-plural strip** at query time (`engineers` → `"engineers" OR "engineer"`; single trailing `s` only, skipping `ss`/`us`/`is` and len≤3 words), making it S-stemmer-like: it bridges regular plural↔singular that pure-unstemmed would miss, *without* porter's aggressive over-stemming — so it recovers a rarer inflected answer (`engineer`) that a common-form flood (`engineering`→`engin`) buries under porter, while leaving the collision fixes (`university`, `policy`, …, none of which end in `-s`) untouched. Different *representations* (the Beitzel precondition where fusion actually helps) recover both failure modes; rank-based fusion means **no score normalization** across the two BM25 scales. Fusion is a store-construction property, so `recall_topk_fts` is unchanged — it transparently fuses. **Measured (fusion micro-bench, 18-memory corpus with both inflection and over-stemming cases): recall@1 0.57 (porter) / 0.57 (unstemmed) / 1.00 (fused)** — fused dominates both channels and never underperforms either. Validated end-to-end through the `Brain` (`brain_tests::fts_fusion_recovers_overstem_and_inflection_end_to_end`) and for deletion safety (`forget_purges_fusion_raw_index_no_resurrection` — a forgotten memory cannot resurrect via the unstemmed channel). Opt-in per the measure-before-defaulting discipline (it costs a second FTS index); a read-only replica fuses only if the raw index was already synced into the file. Ceiling measured in `spectral-bench-real --bin fts_fusion_experiment`; the null result for BM25 `key`-column reweighting is in `--bin bm25_weights_experiment`. **Scale validation (`--bin fusion_scale_bench`, 330-memory corpus, neutral-dominant query mix, opaque content-hash keys, full recall pipeline):** ALL-query **recall@1 0.70 → 1.00 (+0.30)**, collision bucket **0.14 → 1.00 (+0.86)**, inflection **0.83 → 1.00 (+0.17, the plural-strip win)**, neutral **1.00 → 1.00** (no regression) — **every answer rank 1 under fusion, zero queries where fusion lost an answer porter retrieved**; the collision win concentrates at tight k (by recall@10 porter catches up), matching the precision-at-tight-k prediction. **Critical operating-point caveat:** at **recall@40 — LongMemEval's actual retrieval K — the porter-vs-fusion delta is +0.00** on this corpus (both 1.00). Fusion's benefit here is tight-k *reordering* (rank 32 → rank 1), not recall *expansion*; when the actor reads all K=40, an answer that porter buries but still keeps within the top-40 is already visible, so fusion changes nothing it sees. Fusion can only move a large-K benchmark when an over-stemming flood pushes the answer OUT of the fetch pool (`k × fetch_mult` = 120) entirely and the unstemmed channel pulls it back — which needs haystacks far larger than this synthetic corpus. On LongMemEval that condition is **unverified**; do not assume fusion lifts the large-K number without the real-corpus run. **Latency cost (the "least expensive" half):** the second FTS query + id-fetch adds **+0.45 ms/query median (~+45% relative, sub-millisecond absolute)** — negligible next to any embedding/LLM reranker (100–1000 ms + $), so fusion stays firmly in the deterministic/cheap regime. (The scale bench also caught two measurement traps, now documented in it: identical flood distractors are collapsed by context-dedup so collisions must use *distinct* documents; and query-derived answer keys leak the query term into the weighted FTS `key` column and mask the effect — real keys are content-hashes, so the bench uses opaque keys.) **Reaches the production integrated path:** fusion lives in the store's `fts_search`, which BOTH `recall_topk_fts` (direct) and `cascade_retrieve`'s FTS supplement route through — so `recall_cascade` (the pipeline Permagent uses) benefits transparently. Verified in `fusion_scale_bench`: the integrated cascade path shows the same lift as the direct path (collision 0.14→1.00, inflection 0.83→1.00, ALL recall@5 0.70→1.00), because short keyword queries underfill TACT (fingerprint/wing matching is weak on bare keywords) and the fused FTS supplement carries the recall. Promotion to default is gated on a real-corpus (LongMemEval-S) confirmation, not yet run on this machine (dataset unavailable here).

### Added (feat/anticipatory-in-recall)
- **In-recall anticipatory augmentation** (`SPECTRAL_ANTICIPATORY_RECALL=1`, off by default). Folds the lift recommender (`Brain::recommend`) directly into `recall_topk_fts` so a consumer gets anticipatory miss-recovery for free — no manual `recall + recommend` composition. After the query-matched results (and after retrieval-event logging, so anticipated memories are **not** logged as retrieved — avoids a recommend→log→recommend feedback runaway), recall seeds from its top hits, pulls their lift-associated memories (`lift ≥ 1.0`, above-baseline association only), and appends up to 3 that the query did not already surface. Anticipated hits are **visibility-filtered** like everything else and carry `hits = 0` so a consumer can distinguish association-surfaced from keyword-matched. Verified end-to-end (`anticipatory_bench` + `brain_tests::anticipatory_recall_augments_query_miss_when_enabled`): a "kubernetes rollout strategy" query that keyword-matches only the deploy memory returns `["kube-deploy"]` OFF and `["kube-deploy", "deploy-outage"]` ON — recall itself recovers the postmortem the query missed, ranked by context-specific lift, not popularity.

### Fixed (feat/recency-consistency)
- **Recency ranking fixed: consistent across native/imported memories, and no longer able to bury a relevant old answer.** Two coupled defects on the default recall path. (1) **Silently inert for imports:** the recency parser accepted only the SQLite `datetime` format, but `RememberOpts.created_at` (historical imports — dated conversation history) is stored as RFC3339 (`ingest.rs`), so the parse failed → `age=0` → no decay. Recency worked for natively-created memories but not imports — inconsistent by origin, and invisible in every prior bench because freshly-created memories are all age≈0. New `parse_created_at` accepts both formats. (2) **Too aggressive:** recency was a **multiplicative** decay (`score *= 0.5^(age/365)`) that could drive an old-but-relevant answer's composite score toward zero and demote it out of top-K — a latent recall regression for exactly LongMemEval's multi-session/temporal answers and Permagent's imported history. It is now a **bounded additive boost** (`score += RECENCY_BOOST_WEIGHT · freshness`, weight 0.1), consistent with the declarative/entity boosts: a gentle tiebreaker that lifts fresh content among near-equal-relevance neighbors but cannot override a real relevance gap. Verified deterministically (`spectral-bench-real --bin recency_probe`): recency is now active for RFC3339 imports (ON rank 6 ≠ OFF rank 1) **and** a 10-year-old relevant answer stays in top-40 (the old multiplier would have annihilated it to ~rank 51). `ranking::recency_uses_context_now_not_utc_now` rewritten for the bounded semantics; full graph + ingest suites green. Found by auditing the one default-path signal the recall-expansion sweep hadn't examined.

### Added (feat/query-aliases)
- **Curated query alias/synonym expansion** (`SPECTRAL_QUERY_ALIASES=/path/to/aliases.json`, unset by default). The deterministic answer to the semantic-bridging gap pure lexical matching cannot close (`CEO`↔`chief executive`, `k8s`↔`kubernetes`): `fts_query_words` expands each query term matching an alias key with that alias's terms (multi-word expansions re-tokenized into individual FTS terms). Spectral supplies the **mechanism**; the consumer supplies the **controlled vocabulary** — which the near-duplicate literature endorses as the *one* safe synonym approach (a curated domain table, never a general thesaurus, which harms precision). The table is loaded once and cached (`OnceLock`); an unset/unreadable var yields an empty table (a strict no-op — proven by `query_aliases_empty_by_default`). Additive recall expansion; the re-ranker handles precision. Unit-tested for case-insensitive keys, multi-word tokenization, and empty-table no-op; end-to-end validated in `spectral-bench-real --bin recall_expansion_bench` (`chief executive raise` retrieves a `CEO …` memory sharing no other token). This closes the deterministic recall-expansion frontier: the remaining gaps are write-side identifier tokenization (camelCase — deferred, needs a standalone split index, chat-irrelevant) and true paraphrase (unreachable without embeddings).

### Added (feat/number-word-bridging)
- **Number-word bridging** (`SPECTRAL_NUMBER_NORMALIZE=1`, off by default). Query `3 puppies` and content `three golden retrievers` share no matchable token, so the answer is absent from the pool — a recall gap in LongMemEval's counting/number category. With the flag on, `fts_query_words` ensures both surface forms of a number are MATCH terms (`3` ⇄ `three`). It scans the **raw** query so a single digit (dropped by the `len > 1` filter before it could bridge) still counts. The map is a **closed, unambiguous** set — cardinals 2–12 only; `one`/`zero` and homographs like `second`/`quarter`/`half` are deliberately excluded (the same discipline as the stopword set), because number words are *universal English*, not a domain vocabulary — the one semantic bridge safe to add where a general synonym table (which the near-dup literature flags as precision-harming) would not be. Additive recall expansion; the re-ranker handles precision. Verified deterministically (`tokenization_probe`: OFF misses `3 puppies`→`three…`, ON retrieves it); unit-tested for both directions and homograph exclusion. Opt-in pending real-corpus measurement.

### Fixed (feat/query-separator-tokenization)
- **Query separators are now SPLIT, not deleted — fixes a whole class of "answer never in the pool" recall failures.** `fts_query_words` filtered out non-word characters, which *merged* adjacent tokens into a string that matches nothing the way FTS5 tokenized the stored content: `alice@acme.io` → `aliceacmeio`, `and/or` → `andor`, `api.acme.dev` → `apiacmedev`. The answer memory never entered the candidate pool at all (not a ranking problem — a **recall** problem, the only kind that moves recall@K, LongMemEval's operating point). The sanitizer now **splits** on every character unicode61 treats as a separator (everything except alphanumerics and intra-token `-`/`_`/apostrophe), tokenizing the query the same way the content was tokenized. This subsumes the earlier possessive special-case (`Marcus's` → `Marcus`) and is a genuine recall **expansion** (moves answers from absent → present), unlike rerank-level reordering. Found via a systematic tokenization sweep (`spectral-bench-real --bin tokenization_probe`) that also flagged a remaining, higher-cost class — **camelCase content** (`taskRunner` isn't found by `task runner`) needing write-side identifier splitting — logged as a future lever (less relevant to chat-style corpora). Full graph + ingest suites green; new unit test `splits_on_separators_instead_of_merging`.

### Fixed (feat/possessive-recall)
- **Possessive-entity queries no longer silently drop the answer memory.** `recall_topk_fts` sanitized query terms by keeping word characters, so a possessive like `Marcus's` became `Marcuss` (apostrophe dropped, trailing `s` kept) — which porter-stems differently than the entity `Marcus` in stored content and never matched, dropping the answer-bearing memory from the candidate pool entirely (not a ranking issue — it never entered the pool). Any `X's title / Sarah's job / the company's policy` question was affected. New shared `fts_query_words` helper strips a trailing possessive `'s`/`’s` before tokenizing, used by both FTS sanitization sites. Root-caused via deterministic repro (miss → hit) and validated end-to-end: a question that returned "I don't know" now retrieves the fact and answers correctly. (TACT's regex path already split on the apostrophe and was unaffected.)

### Added (feat/ambient-feedback)
- **Ambient recurrence feedback (write-time importance signal).** When new content re-encounters an existing memory — detected by the recognition engine (not exact hash; catches restatements that reuse the salient specifics) — the prior memory is reinforced. Importance emerges from *recurrence* (content-driven), the opposite of the retrieval-popularity signal that failed as co-retrieval. `RememberResult.recurrence` surfaces the matched prior + familiarity so a consumer can consolidate the near-duplicate (fewer memories → cheaper). Enabled via `SPECTRAL_RECURRENCE_FEEDBACK=1` (off by default, measure-first). Verified deterministic ($0, no LLM): OFF = no effect; ON = re-encounter detected (familiarity 0.96) and prior strengthened, once-mentioned facts untouched (`recurrence_bench`).
- **Anticipatory recall via lift (`Brain::recommend`).** A recommender over the user's *own* memories: given a seed, surface memories ranked by **lift** (`co_count · total / (occ(seed)·occ(this))`) — context-specific association — instead of raw co-retrieval count. Lift is the association measure recommender systems use to avoid pushing globally-popular items to everyone; it is the deterministic, zero-LLM **fix for the popularity bias that sank raw co-retrieval**. Unit-proven: on a scenario where a globally-popular memory co-occurs with everything, raw `co_count` ranks it top for every seed while lift correctly ranks the seed-*specific* memory first. New `MemoryStore::recommend_by_lift`, `RelatedMemory.lift`. Demonstrated end-to-end (`anticipatory_bench`) through the real recall→retrieval_events→rebuild→recommend loop: a query that FTS-misses an associated memory (shares no query terms) still surfaces it via `recommend(top hit)` — "what you need before you ask" — with the popular blob suppressed.

### Changed (feat/rrf-fusion)
- **Federated merge now uses Reciprocal Rank Fusion (RRF)** — the field-standard rank-fusion method (Cormack et al. 2009), replacing the custom rank-normalization + corroboration boost. RRF subsumes both guarantees in one widely-accepted primitive: it ranks on within-child *position* (immune to self-asserted score inflation → collapses poisoning floods) and sums contributions across *distinct* members (genuine cross-member corroboration outranks a lone assertion). Contributions are deduped per origin, so a member cannot self-corroborate by flooding identical copies. `MergePolicy` is now `{ fusion: FusionMethod, per_child_cap }` with `FusionMethod::{Rrf { k }, RawScore}` (default `Rrf { k: 60 }`); signed provenance and the per-child cap remain the differentiated layer on top.

### Added (feat/descriptions-in-actor-context)
- **Librarian descriptions can now be surfaced to the actor** (`SPECTRAL_ACTOR_DESCRIPTIONS=1`, off by default). Until now a memory's `description` (written by Permagent's Librarian) was a retrieval-only signal (FTS column, item #8, +2.5pp) invisible to the actor — the context formatter rendered `content` only. With the flag on, each turn in the actor context gains a labeled `[librarian: …]` gloss. Clean on/off ablation: apply the same descriptions in both arms (constant FTS effect), toggle only whether the actor sees them, to isolate the SYNTHESIS effect on the categories FTS enrichment alone could not move (multi-session / temporal). New `desc_context` bin measures the mechanism + token cost locally. **Measured (10-question difficulty-engineered micro-eval, Sonnet 4.6, both arms): +0pp accuracy (9/10 → 9/10), +7% context tokens / +11% cost — a negative result.** Failure analysis: descriptions in the actor context are redundant when the memory is retrieved (content already states the fact) and useless when it isn't (the one failure was a retrieval miss with no gloss in context); descriptions earn their keep at *retrieval* time, not synthesis time. Disposition: **flag stays OFF by default**; keep descriptions retrieval-side. See docs/internal/descriptions-in-actor-context-2026-07-11.md.

### Added (feat/minhash-recognition)
- **Shingle-set (MinHash) recognition channel** — a widely-accepted lexical near-duplicate technique added alongside the peak-pair and winnowed-gram channels, integrated to lift recognition on its strong regime (re-encounter detection) while keeping the differentiated auditable verdict/evidence layer. New `spectral_recognition::minhash` (token k-shingles, **containment** scoring `|probe ∩ doc| / |probe|` — the fragment-appropriate similarity, plus MinHash signature/LSH banding for scale). `RecognitionConfig::minhash` (`weight = 0.0` disables); the engine enrolls each memory's shingle set into an inverted shingle index and fuses containment into the score, evidence (`minhash: containment 0.87`), and the familiarity scalar. `RecognitionStore` gained `index_minhash` / `lookup_minhash` (SQLite + in-memory), and `forget_memory` now purges the MinHash tables too. Measured lift (`recognition_bench`): on a hard corpus with lexical near-miss negatives and heavily-degraded (72%) positives, familiar-vs-near-miss **ROC-AUC 0.880 → 0.990 (+0.109)** and **degraded re-encounters recovered 9/12 → 12/12**.

### Added (feat/benchmarks)
- **Federation poisoning-resistance benchmark** (`spectral-bench-real --bin poison_bench`) reporting Attack Success Rate (ASR), the accepted metric from the 2026 memory-poisoning literature (MPBench, AgentPoison). On an 8-question shared-project-brain with two honest members and one attacker flooding 6× max-signal poisons per question, ASR drops from **87.5% (undefended raw-score merge) to 0.0% (shipped RRF default)** — an 87.5pp reduction. (This benchmark surfaced and fixed the RRF self-corroboration bug during development.)
- **Recognition re-encounter benchmark** (`spectral-bench-real --bin recognition_bench`) reporting familiar-vs-novel ROC-AUC on the recognition primitive's actual job (re-encounter detection, exact + degraded). On a clean ops corpus: AUC 1.000, all 40%-degraded re-encounters still Familiar, all novels correctly flagged Novel — deterministic, embedding-free, evidence-bearing. (Honest scope: small in-domain corpus; the at-scale lexical AUC ~0.94 and the MinHash comparison are in RECOGNITION_BASELINE.md; semantic paraphrase is not claimed.)

### Added (feat/signed-contributions)
- **Signed memory provenance (federation roadmap §3.1).** Every memory written through `Brain::remember*` is now signed with the brain's Ed25519 identity: the row carries `source_brain_id` (the authoring `BrainId`) and a `signature` over `(source_brain_id, content_hash, created_at, visibility)`. New `spectral_core::identity`: `memory_signing_payload` (domain-separated, length-prefixed canonical bytes), `BrainIdentity::sign_memory`, and `verify_memory_signature`. `MemoryHit` and `Memory` gained `source_brain_id` + `signature` (schema migration adds the columns, NULL on legacy rows); `MemoryStore::set_signature` stamps them post-write over the stored values. `Brain::verify_hit(hit, pubkey)` (and the umbrella wrapper) authenticate a hit — `true` only if it is signed, the key matches its `source_brain_id`, and the signature covers its content, timestamp, and visibility; tampering with content or escalating visibility fails verification, and a foreign key cannot impersonate the origin. `Brain::verifying_key()` exposes a brain's public key for peers. This is the trust anchor for multi-contributor project brains — attribution and anti-poisoning for a determined (signed) insider, complementing the coordinator-side merge trust below.

### Added (feat/federation-trust-and-forget)
- **`Brain::forget(key)` — verified hard delete / right-to-be-forgotten.** Unlike `consolidate_into` (soft hide from two read paths), this purges every SQLite substrate a memory touches (row, FTS shadow, constellation fingerprints, spectrogram, annotations, consolidation edges, co-retrieval pairs, retrieval-event references) **and** the recognition sidecar's pair/gram index (a `forget_memory` was added to `RecognitionStore` — no unenroll existed before), then re-probes recall and recognition and returns a `ForgetReport` with per-substrate counts and `fully_forgotten()`. New `MemoryStore::delete_memory_by_key` returns a `ForgetReceipt`; `RecognitionEngine::forget` / `RecognitionStore::forget_memory` added.
- **Trust-aware federation merge (poisoning defense).** `FederationCoordinator::fan_out_recall_with_policy` + a `MergePolicy` control how member scores are combined. Defaults are safe: **rank-normalization** (each child's raw `signal_score` is replaced by a within-child rank ramp, so a member cannot dominate the global merge by self-asserting max scores — it collapses a max-signal flood from a wall-at-the-top to a decaying ramp) and **corroboration boost** (content independently contributed by K members outranks an uncorroborated memory; a member cannot self-corroborate). Optional `per_child_cap` bounds any one member's contribution. `MergePolicy::raw_scores()` reproduces the legacy behavior. The merge logic is a pure, unit-tested `merge_and_rank` function. Grounded in the verified 2026 memory-poisoning literature (see docs/internal/federation-fundamentals-2026-07-10.md); does not stop a determined signed insider — that needs the signed-provenance + reputation layer (next).

### Added (feat/federation-fundamentals)
- **Read-only brain mode** (`BrainConfig::read_only`, `BrainBuilder::read_only()`, `SqliteStoreConfig::read_only`). Opening never mutates the brain: no directory/identity creation, no schema DDL, no migrations, no FTS tokenizer rebuild, no fingerprint backfill; SQLite and the recognition sidecar open with `SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only`, Kuzu opens with engine-level `read_only`. Recall paths skip their ambient writes (cascade auto-reinforce, retrieval-event logging), and 19 write APIs return the new `Error::ReadOnly` instead of mutating. This is the required mode for federated read-time fan-out over a brain you don't own — previously, merely opening a peer's brain ran migrations against it (including a whole-index FTS rebuild if tokenizer configs differed), and every recall inflated its signal scores and logged the caller's query metadata into its store.
- **Federation visibility boundary**: `FederationCoordinator::fan_out_recall` now takes a `Visibility` context and filters each child's hits before merging (`content >= context`, same rule as single-brain recall). Previously the fan-out path applied **no** visibility filtering — children's `Private` memories crossed the federation boundary. Multi-user coordinators pass `Visibility::Team`+; single-user coordinators over their own brains pass `Visibility::Private`. (Signature change; labels are self-asserted by the data owner, so this is honest-participant privacy, not mandatory access control.)

### Fixed (feat/federation-fundamentals)
- `FederationCoordinator::add_brain_weighted` no longer double-counts a re-added `BrainId`: re-adding replaces the existing child handle (mirroring the registry's replace-on-duplicate semantics) instead of pushing a duplicate child.
- Spectrogram wing-corpus construction now uses the bounded, LRU-cached `wing_search` (top-256 by signal) instead of materializing the entire wing per `remember()` when spectrograms are enabled.

### Fixed (feat/porter-default)
- **Spectrogram novelty dimension no longer constant 1.0.** The analyzer previously always received an empty wing corpus (`AnalysisContext::default()`), so novelty was 1.0 for every memory (measured in docs/internal/SPECTROGRAM_AUDIT.md: 497/497). `remember_with`, `backfill_spectrograms`, `audit_spectrogram`, and `recall_cross_wing` now build the corpus from other same-wing memories (capped at 64 KB); a near-duplicate of existing wing content scores low novelty, genuinely new content scores high.
- **`wing_search` now honors its query terms.** TACT Tier-2 wing retrieval was a signal-ordered wing dump that ignored the query (`_query_terms`). It now stably re-ranks the wing set by distinct-query-term overlap (signal order preserved within ties, no memory dropped), including on the LRU-cached path — matching the behavior its trait documentation always promised.

### Added (feat/porter-default)
- `Brain::recognize()` and `Brain::audit_spectrogram()` exposed on the `spectral` umbrella wrapper. The crate re-exported `RecognitionResult`/`Verdict`/`Evidence` but offered no method returning them; recognition (query mode) is now reachable through the public package boundary.

### Added (feat/ingest-created-at)
- `RememberOpts::created_at` and `IngestOpts::created_at` (`Option<DateTime<Utc>>`) for ingesting memories with historical timestamps. Default `None` preserves existing behavior (uses `Utc::now()` / SQLite `datetime('now')`).

### Added (feat/aaak-api)
- `Brain::aaak()` API for token-budgeted foundational fact retrieval (whitepaper L1 / AAAK). Returns ranked, deduplicated, hall-filtered facts suitable for agent system prompt injection. Configurable via `AaakOpts` (max_tokens, min_signal_score, include_halls, include_wings). New `MemoryStore::list_memories_by_signal()` method.

### Added (feat/spectral-bench-accuracy)
- `spectral-bench-accuracy` workspace crate for running standard agent memory benchmarks (LongMemEval_S). Produces published-quality accuracy numbers comparable to Mem0, Letta, Zep, Memanto, and other systems. Includes `Actor` and `Judge` traits for swapping evaluation models, per-category accuracy breakdown, cost estimation, resumable runs, and CLI with `run`, `report`, and `dry-run` subcommands.

### Changed (feat/bench-accuracy-detailed-results)
- `spectral-bench-accuracy` reports now include detailed per-question results via `QuestionResult` struct (question, predicted answer, ground truth, judge reasoning, retrieved memory keys, duration). Replaces the `failures` vec with a `results` vec containing all questions; use `report.failures()` to filter to incorrect answers only.

### Changed
- Sanitized all personal data from public codebase. Replaced with generic placeholders (Alice, Bob, Carol, Acme, Apollo, Polaris, Vega). Default classifier rules and ontology now ship with placeholder examples only. Added `Ontology::empty()` constructor.

### Performance
- `SqliteStore` now memory-maps the database file via adaptive `mmap_size` PRAGMA (50 MB – 1 GB based on file size). This eliminates p99 latency spikes caused by SQLite page cache eviction on databases larger than ~10 MB. On the migrated-brain reference benchmark (1000 iterations): aggregate warm p95 improved 9% (2.35 → 2.14 ms), p99 improved 17% (2.65 → 2.20 ms), worst per-query p99 dropped from 17.18 ms to 7.41 ms, and queries with p99/p95 > 2.0x went from 9 to 2. Configurable via `SqliteStoreConfig::mmap_size` (or `BrainConfig::sqlite_mmap_size`).

### Added (feat/activity-ingestion)
- Activity ingestion and continuous-awareness API. `ActivityEpisode` type for coalesced user activity, `Brain::ingest_activity()` for batched UPSERT ingestion, `Brain::probe()` for single-shot recognition, `Brain::probe_recent()` for episode-window recognition, and retention APIs (`prune_activity_older_than`, `prune_activity_keep_recent`). `RedactionPolicy` trait with `DefaultRedactionPolicy` (strips SSH credentials, URL tokens, Bearer tokens, API key patterns), `NoOpRedactionPolicy`, `ExcludeBundlesPolicy`, and `ComposeRedaction`. Configurable via `BrainConfig::activity_wing` and `BrainConfig::redaction_policy`. New `MemoryStore` methods: `list_wing_memories_since`, `delete_wing_memories_before`, `prune_wing_keeping_recent_per_source`.

### Added (feat/spectral-archivist)
- `spectral-archivist` workspace crate for memory-quality maintenance. Phase 1 passes (pure algorithmic, no LLM dependency): duplicate detection via Jaccard similarity, gap detection (missing summaries, facts, people, projects), reclassification suggestions for general-wing memories, signal score decay/boost based on retrieval recency, and consolidation candidate identification. `Consolidator` and `Indexer` traits for LLM-mediated maintenance passes (default NoOp implementations; Phase 2 will ship reference implementations). CLI binary for running maintenance passes.

### Added (feat/signal-scorer)
- `DefaultSignalScorer` and `SignalScorer` trait in `spectral-ingest`. Heuristic signal scoring based on hall classification and content keywords. Ports the production-validated reference implementation. Pure Rust, no external dependencies, sub-microsecond per memory. Configurable via `SignalScorerConfig`.

### Added (feat/bench-real)
- `spectral-bench-real` workspace crate for measuring recall latency and accuracy against real Spectral brains
- 30 curated benchmark queries covering single-word, multi-word, concept, temporal, cross-domain, and adversarial patterns
- JSON output format suitable for CI integration

### Added (chore/repo-polish)
- `SECURITY.md` updated with disclosure policy
- `CODE_OF_CONDUCT.md` adopting Contributor Covenant 2.1
- GitHub issue templates (bug, feature, config) and PR template
- Dependabot config for weekly Cargo and Actions updates
- `examples/` directory with integration pattern docs (chat memory, activity capture)

### Changed
- `TactConfig::default().min_words` from 3 to 1. Short programmatic queries (e.g., single-word entity lookups) now reach the FTS and fingerprint search paths instead of being silently skipped. Consumers wanting the previous behavior should set `TactConfig::min_words = 3` explicitly.

### Breaking Changes
- `BrainConfig` adds required field `entity_policy: EntityPolicy`. Consumers using `BrainBuilder` are unaffected. Consumers constructing `BrainConfig { ... }` directly must add `entity_policy: EntityPolicy::Strict` to preserve current behavior.

### Added (EntityPolicy)
- `EntityPolicy` enum: `Strict` (default, existing behavior), `AutoCreate`, `AutoCreateWithCanonicalizer(Arc<dyn Fn>)` for runtime entity creation
- `Brain::assert_typed()` for asserting triples with explicit entity types (bypasses predicate-based type inference)
- `BrainConfig::entity_policy` field (default `Strict`)
- `Error::AmbiguousEntityType` for predicates with multiple valid domain/range types under AutoCreate
- Auto-created entities persist to ontology TOML file and survive brain reopen

### Added
- `Brain::ingest_text()` — extract triples from natural-language text via LLM, validate against ontology, assert valid triples, and store original text as a memory
- `IngestTextOpts`, `IngestTextResult`, `RejectedTriple`, `RejectionReason` types for controlling and inspecting text ingestion
- `ExtractionPrompt` in `spectral-graph::extract` for building LLM prompts and parsing responses
- `Error::MissingLlmClient` and `Error::Llm` variants for LLM-related errors
- `Brain::reinforce()` — Memify feedback loop: increase signal_score on useful memories, reset decay clock
- `ReinforceOpts`, `ReinforceResult` types for controlling reinforcement
- Time-based signal decay in `Brain::recall()` (1% per week, capped at 50%, read-only)
- `last_reinforced_at` field on `Memory` and `MemoryHit` for tracking reinforcement history
- `MemoryStore::reinforce_memory()` trait method with SQLite implementation
- Triple reinforcement is deferred pending Kuzu schema work for primary keys on rel tables
- Cognitive Spectrogram: cross-wing fingerprint matching in `spectral-spectrogram` crate
- `Brain::recall_cross_wing()` — find memories across wings with similar cognitive structure
- `Brain::backfill_spectrograms()` — compute spectrograms for existing memories
- `BrainConfig::enable_spectrogram` — opt-in spectrogram computation on ingest
- `SpectrogramAnalyzer` with 7 cognitive dimensions: entity_density, action_type, decision_polarity, causal_depth, emotional_valence, temporal_specificity, novelty
- `memory_spectrogram` SQLite table with idempotent migration
- `MemoryStore` spectrogram trait methods: write_spectrogram, load_spectrogram, load_spectrograms, memories_without_spectrogram

### Performance
- Wing result LRU cache (32 entries) in `SqliteStore` — serves repeated `wing_search()` from memory, invalidated on `write()`
- Compound `(wing, anchor_hall)` and `(wing, target_hall)` indexes on `constellation_fingerprints` — accelerates hall-match path
- Unified CTE for fingerprint search — replaces N per-hash SQLite round-trips + per-id memory fetches with a single server-side scored query
- Single-transaction `write()` — wraps memory + all fingerprint inserts in `BEGIN..COMMIT` for atomicity and 2.0-2.4x faster batch ingest
- `DeviceId` content-addressed identifier in spectral-core
- `Memory.source`, `Memory.device_id`, `Memory.confidence` fields with backward-compatible defaults
- `Brain::remember_with()` for ingestion with full metadata
- `Brain::device_id()` accessor; `BrainConfig.device_id` optional setter
- Idempotent SQLite schema migration adds columns to existing brains on open

### Notes
- These additions are non-breaking. Existing code calling `Brain::remember(key, content, visibility)` continues to work; new fields default to `None`/`1.0`.
- `MemoryStore::write()` trait signature unchanged — the new fields are on the `Memory` struct it already accepts.

### Breaking changes
- **`Brain::recall()`** now takes `context_visibility: Visibility` to filter
  results. Use `Visibility::Private` for the previous see-everything behavior.
- **`Brain::recall_graph()`** — same change.
- **`Brain::remember()`** now takes `visibility: Visibility` to control who can
  see the stored memory. Default to `Visibility::Private` for fail-safe.
- **`Memory`** and **`MemoryHit`** structs gain a `visibility: String` field.

### Added
- Visibility enforcement in recall paths — entities, triples, and memory hits
  are filtered by the caller's visibility context.
- **`Brain::recall_local()`** — convenience for `recall(query, Visibility::Private)`.
- SQLite memory schema: `visibility TEXT NOT NULL DEFAULT 'private'` column.
- Initial workspace scaffolding for spectral-core, spectral-graph,
  spectral-tact, spectral-spectrogram, and the umbrella `spectral` crate.
