# Which evidence may change an answer?

A public troubleshooting guide can be useful on a private call. The owner
should see the report. The next public reader should see the same guide, at
the same rank and with the same neighbors, as if the call had never happened.

These are local, deterministic decisions for Spectral. The research below
motivates the comparisons. It does not establish that these choices improve
task success on a new workload.

## Decisions

**Use earlier evidence.** A turn with a session ID excludes that session's
sources whether membership comes from an explicit link or an episode name.
Remove them before scoring documents and conversations, even when the caller
brings an index. Recheck direct hits and keep a gap in dialogue if an
excluded note interrupts the exchange. A source in the running session
cannot reappear in situation reports or ledger totals. The caller can still
inspect their own live observations directly. Standalone indexes represent
the audience's corpus, and the turn applies its own exclusions.

An observation or report at the decision time becomes prior evidence on
the next tick. Standalone conversation and dialogue lookups with no session
can read messages at their snapshot time. A turn asking what followed a
cue compares the episode prefix that existed then. A later addition cannot
invalidate that prefix. A correction to an older step still prevents a
comparison across missing evidence. The standalone `episode_index` and
`inspect_episodes` require complete episodes. The [turn comparison](../crates/spectral/tests/turn_wiring.rs)
checks both rules against an episode with a later step.

[MemoryArena](https://arxiv.org/abs/2602.16313) separates recall from
acting on earlier experience. [MERIT](https://arxiv.org/abs/2608.05906)
tests repair using finalized earlier episodes. The
[study of temporal leakage in recommenders](https://arxiv.org/abs/2010.11060)
shows why it matters which interactions are available at a decision.
Excluding a whole active session is a Spectral choice. A handoff within the
same session may need a different session ID to draw on those notes.

**Use feedback while there is still a choice.** With
`with_ledger_outcomes()`, Harmony applies its turn multiplier to each
eligible candidate before packing. If two equally good guides fit separately
and only one fits the budget, the clean guide wins. A disputed source can
still be selected and flagged if the alternatives are weak. The raw
`fused_score` stays available for comparison. `pre_ledger_rank` gives
the position at the same budget before applying the multiplier, or
`None` when the source would have missed the cut or the ledger was off.
The adjustment's numeric `original_rank` uses the length of the delivery
for a newly admitted source. Other policies rerank their delivered shortlist. [Information Gain Pruning](https://arxiv.org/abs/2601.17532)
studies selection before truncation under a fixed context budget. Spectral
uses its own observed reports and existing coefficients.

**Do not transfer a disputed match.** When Harmony has
`enable_ledger_veto` on, a disputed message contributes no lexical term counts to
the shared conversation score and no match weight to neighbors. It keeps
its direct match. A neighbor can still qualify through independent evidence.
[TrustPropRAG](https://aclanthology.org/2026.findings-emnlp.711/) studies
how feedback about reliability can travel across document relationships.
Here, adjacency alone is too weak to claim either that a neighbor helped
or that it was wrong. This rule can lose helpful context from a disputed
source. Inspecting the surrounding dialogue remains a separate operation.
Turning vetoes off retains the original lexical comparison. A turn may
still request the ledger multiplier separately.

**Count independent use.** A report that appears in both the situation and
the ledger represents one session of use. Matching a template still needs
two independent sessions to supply positive situation evidence in situated
Harmony. A single report remains visible. The ledger adds no positive
multiplier to a source already scored as a precedent. Other sources get
the existing logarithmic adjustment for distinct sessions, with no further
bonus for seeing a report again in history. Rejections and mixed reports
remain visible. [Copies or Sources?](https://arxiv.org/abs/2610.06192)
tests the effect of repeating one observation in several places.

## What persists

- An automatic episode choice follows the most recent eligible episode
  in the wing. Its end follows the widest audience that has contributed.
  Narrower saves cannot prolong it for wider readers. Explicit IDs are
  still chosen by the caller. An identical retry cannot open another
  episode. An edit keeps the audience already stored for the key.
- Shared signal scores can increase only when everyone who can see the
  note could see the use. A private use of a public note is still available
  through the private outcome ledger. The same boundary applies to recall
  feedback and recurrence. The `reinforced` list in an outcome receipt
  continues to mean the keys credited as used in the delivery's scope.
  The lower-level `commit_outcome` treats an unlabelled report as private.
  Its `commit_outcome_scoped` variant takes an explicit audience. Prefer
  `record_turn_outcome` for version checks and idempotent receipts.
- A rebuilt co-retrieval pair can use a report only if everyone who can see
  both endpoints could see that report. The event retains its full list
  for the owner. Unlabelled legacy events are treated as private on rebuild.
- Opening a writable file adds nullable `episodes.audience` and
  `retrieval_events.scope_rank`. Older episodes fall back to member
  visibility. Existing episode assignments and score increases are not
  reconstructed. Rebuild the co-retrieval index to recompute old pairs.
- An edit retires the link between the source and any receipt-derived
  review, even after restoration. Portable document judgments remain
  content-based. Applications still own copies they have received.
- A feedback change during a turn invalidates that attempt. A local report
  does not in itself invalidate a prepared workflow. A forgotten source
  clears the retained conversation indexes for all four audiences.
  `reused_conversation_index` means that the base was current. The turn may
  still need a temporary copy to omit active or consolidated notes.

## Checks for the audit

| Finding | Observable check |
|---|---|
| 1, 2 | [Shared scores, automatic grouping, migration and pair rebuilding](../crates/spectral/tests/shared_state.rs) and [recurrence](../crates/spectral-graph/tests/recognize_tests.rs) |
| 3, 4 | [Session links, episode membership, index reuse and dialogue](../crates/spectral/tests/evidence_boundaries.rs) |
| 5, 12 | [Corrections, tied times and a report at the exact cutoff](../crates/spectral/tests/one_clock.rs) |
| 6, 7 | [Final slot, byte limits, direct and borrowed matches](../crates/spectral/tests/evidence_boundaries.rs) |
| 8 | [Feedback between history and delivery, through one and two handles](../crates/spectral-ingest/src/sqlite_store/encounter/revision.rs) |
| 9, 10, 11 | [Repeated reports, independent template support and review restoration](../crates/spectral/tests/evidence_boundaries.rs) |
| 13 | [Two exact copies with no fingerprint features](../crates/spectral/tests/evidence_boundaries.rs). Check `insufficient_features` before interpreting a low fingerprint score as novelty. |
| 14 | [Concurrent searches at different clearances](../crates/spectral-graph/src/brain/encounter.rs) |
| 15 | Dialogue compares an anchor's bytes inside SQLite and reuses its text. A neighbor still needs its own projection. This saves a body transfer, while retaining a database read. |
| 16 | The default cascade skips reranking tokenization when proximity is off. Both additive and reciprocal-rank scoring still receive terms when proximity is enabled. |

## Paired public reads on 29 December 2026

The probe created two temporary brains with identical visible activity,
then added one kind of private activity to one brain. Each scenario asked
the same questions at Public and Team clearance. It compared 19 fields of
160 turns and 156 direct results. These 3,196 field checks include correlated
observations such as a hit, its rank and its dialogue. They are not
independent trials. The probe discounted random brain IDs, signatures,
receipt identifiers and wall-clock reinforcement times. Whether a note
had been reinforced and its actual score still counted.

The starting commit was `3fa59cc`. Both versions used seed 21. The repaired
version also ran seeds 22 and 23. Every row in the last column is a sum
over three seeds. The gap cases moved the episode clock in both brains.
The fact case wrote a note and attempted a graph assertion. Only the note
write was required to succeed.

| Activity | Changed fields before, out of 3,196 | Changed fields after, out of 9,588 |
|---|---:|---:|
| No extra activity | 0 | 0 |
| No extra activity, gap clock | 0 | 0 |
| Private use of two public notes together | 336 | 0 |
| Named private episodes | 384 | 0 |
| Automatic private episodes | 0 | 0 |
| Private save inside a gap | 384 | 0 |
| Many private saves | 384 | 0 |
| Private corrections and deletions | 384 | 0 |
| Private delivery without a report | 0 | 0 |
| Private use | 250 | 0 |
| Private rejection | 0 | 0 |
| Private additions to the public episode | 346 | 0 |
| Private notes opening an episode first | 348 | 0 |
| Private copies of public notes | 384 | 0 |
| Private recall with feedback | 356 | 0 |
| Private fact note | 0 | 0 |
| **Total** | **3,556 of 51,136** | **0 of 153,408** |

The first version of this experiment asked exactly 24 hours after setup
began. In two runs, eight Team recall scores differed in the fast gap
case. A separate public-only experiment reproduced both values by moving
one public reinforcement one second. A signal of 0.63 became 0.6291 on
one side of the whole-day decay boundary and stayed at 0.63 on the other.
At 36 hours both were 0.6291. The table uses 36 hours on both versions to
keep public reports in the same decay interval. The separate
[clock tests](../crates/spectral/tests/one_clock.rs) check exact boundaries.

These are synthetic regression checks. They cover the selected fields and
workloads, including 15,168 paired calls after the repairs. They do not
measure how often an agent finishes its task. The smaller
[unseen-notes test](../crates/spectral/tests/unseen_notes.rs) exercises 20
kinds of turn in the normal suite.

## Cost of a turn

On the same Mac, a release-mode client seeded 1,536 notes in episodes of
12. The uniform workload made every note public. The mixed workload made
one in 32 public and the rest private. Each run issued the same four
queries at a fixed clock. The order of the two versions alternated between
runs. The table gives the median of five runs per version. Each row used
four threads, 48 turns per thread. Two threads used full Harmony and two
used conversation search. The explicit-index control supplied its own
index at each of four clearances.

| Corpus | Clearances and index | Turns/s before | Turns/s after | p95 before (ms) | p95 after (ms) |
|---|---|---:|---:|---:|---:|
| Uniform | Two, retained | 582 | 1,122 | 11.81 | 7.60 |
| Uniform | Four, retained | 649 | 1,065 | 10.84 | 7.97 |
| Uniform | Four, explicit | 850 | 1,057 | 10.89 | 8.99 |
| Mixed | Two, retained | 841 | 946 | 8.32 | 7.29 |
| Mixed | Four, retained | 915 | 1,026 | 9.25 | 8.94 |
| Mixed | Four, explicit | 966 | 967 | 9.06 | 8.91 |

For single-threaded Public reads, each run used eight warmups and 64
measured turns per policy. Instruction counts came from the macOS process
counter. The additional scope and feedback checks have a cost.

| Policy | Uniform instruction change | Mixed instruction change | Uniform median µs, before → after | Mixed median µs, before → after |
|---|---:|---:|---:|---:|
| V1 | −0.8% | +0.3% | 811 → 525 | 539 → 540 |
| Conversations V2 | +2.7% | +2.2% | 648 → 796 | 433 → 597 |
| Conversations V2 with dialogue | +4.1% | +3.6% | 804 → 850 | 538 → 610 |
| Harmony | +7.5% | +6.4% | 1,206 → 1,119 | 570 → 636 |

The digests agreed for every policy and workload. They cover ordered
keys, scores, text and episode assignments, dialogue keys and links, and
Harmony keys and fused scores. Both four-clearance paths also agreed with
each other. The explicit control moved by 24% on the uniform workload
even without the retained-index lock. Scheduling noise and work shared
across policies limit what can be attributed to the lock change. Same-
clearance readers still serialize on their retained index. The measured
turns did not include a large active session that would require filtering
a copy of the index.

## Two further checks on agent decisions

**Can a historical tool argument locate a missing user source?** In the
[operations development set](AGENT_MEMORY.md#measured-development-results),
an operation hint supplies the name and required fields, with no current
argument values. We looked for the same historical operation and field,
then traced a nontrivial value to exactly one earlier user message in
the same episode. The probe used normalized whole spans. Retrieval had
no access to the reference labels.

Of 110 requests, 45 had candidates. The strongest archived control
recovered 49.12% of reference sources. Even a selector with the answers
could add **zero** by replacing a result with one of the proposed messages.
It could keep the original answer, drop any messages to make space and
add one user source, subject to six messages and 6,000 bytes. The nearest
preceding user at a matching operation and field could add at most 0.91
percentage points. Allowing fields with the same name across different
operations raised the upper bound to 2.27 points. Neither met the five-
point screen. These are development bounds on this nomination rule. No
reserved questions were opened. Historical values must never substitute
for a current input or authorization.

**Could agreement tell an agent when to withhold a next action?** We
reused the saved primary BPI interruption predictions for one vote per
run, one vote per matching position, and longest known suffix. We checked
whether all three predicted the same action. On BPI 2017, withholding
the 517 disagreements out of 6,302 would have caught 386 of the 826
errors from the one-vote-per-run predictor. On BPI 2014, withholding
1,144 of 3,561 would have caught 715 of 1,762 errors.

Compare at the same fraction of questions answered. Ranking by the
fraction of fitting histories supporting a prediction, including histories
with no action in the denominator, was a strong simple control. On BPI
2017, all-position voting with that confidence ranking reached 94.17%
versus 92.39% for agreement. On BPI 2014, one vote per run reached 57.80%
versus 56.68%. Tied confidence groups contributed proportionally. These
comparisons are retrospective. They give no reason to change the default
or the earlier decision against spending a lookup on every interruption.
