# Spectral roadmap for Gemini

**First move** — Make Spectral find the user statement that supplies a missing
detail, even when a different message is a better match for the question.

**Long-term goal** — An agent can resume a real task after interruption,
recognize what it has experienced, locate the right evidence, distinguish
conflicting histories and improve from actual use. Demonstrate that the same
agent completes more tasks under a fixed budget with Spectral than with the
best competing memory systems. Name the tested systems, workloads, hardware
and date on every leadership claim.

Read the [vision](VISION.md), [current measurements](AGENT_MEMORY.md),
[live example](LIVE_RUNS.md) and [evaluation guide](internal/AGENT_MEMORY_PROTOCOL.md).
The numbers below are proposed engineering targets. The checkpoint records
the measurements already obtained.

## Paste this into Gemini

```text
Continue the existing Spectral checkout. Read AGENTS.md if present, docs/VISION.md,
docs/AGENT_MEMORY.md, docs/GEMINI_ROADMAP.md and docs/internal/AGENT_MEMORY_PROTOCOL.md.
Inspect git status and preserve the existing unpublished edits and new files.
Begin with milestone 1. Reproduce the development result before changing ranking.
Build the diagnostic and counterexample tests first. Implement one reversible
candidate, report wins, losses, exact witnesses, latency and memory, then make
a keep or reject decision. Keep test splits sealed during development. Preserve
the offline core, scope and time checks, explicit evidence, ambiguity, deletion
and one-credit semantics. Never convert retrieved text into live observations.
At the end, update the experiment log with commands, hashes and the next step.
```

## The contract every library must keep

| Layer | Responsibility | Release blocker |
|---|---|---|
| Core and ingest | One observable history per clearance, session, clock and revision. Updates must agree with a fresh rebuild. | A private, stale, expired, deleted or future record changes a public decision. |
| Recognition and spectrogram | Familiarity proposes a match. Exact observations establish occurrence. | A similar cue, reconstructed step or predicted event counts as observed. |
| TACT, cascade and federation | Preserve distinct evidence, provenance and scope across routing and replicas. | Mirrored sources inflate support or an inaccessible endpoint changes scores. |
| Graph, workflow and Harmony | Rank visible sources and continuations with traceable witnesses, alternatives and unanswered cases. | A disputed dependency boosts a result, or a loop manufactures independent votes. |
| Agent turn, outcome ledger and archivist | Commit delivery once, distinguish wrong from unused and unknown, invalidate stale preparations. | Preview earns credit, a retry duplicates feedback, or a stale summary survives a correction. |

Treat these as behavioral tests. Run a single scripted journey through
ingest → restart → recognition → competing episodes → retrieval → delivery →
feedback → correction → forgetting → restart. Vary one condition at a time.
Include concurrent writers and an edit followed by restoration of identical
bytes. See [the shared turn tests](../crates/spectral/tests/library_turn.rs)
and [delivery tests](../crates/spectral/tests/deferred_delivery.rs).

## 1. Recover the missing argument

**Why first.** On 110 development requests with operation hints, full Harmony
with details and MiniLM recovered 44.85% of source links. The comparable
hinted BM25 and MiniLM control recovered 48.67%. The detail scorer alone
reached 47.12%. Identify whether nomination, fusion or packing loses the source
before adding another ranking signal.

1. Add a development-only trace keyed by opaque query and memory IDs.
   Capture candidate membership and rank after direct search, exchange search,
   cross-channel fusion and final packing. Join labels only in the scorer.
   For each missed reference classify the first stage where it became
   unavailable. Separate missing text, wrong user, same episode but wrong
   message, no nomination, duplicate, byte limit and ranking errors.
2. Write the smallest counterexample. A user asks for a forecast, an assistant
   asks for coordinates, then the user supplies them. A later request names
   the forecast and required fields. The third record should support the
   coordinates. Replace it with a refusal, an unrelated reply, an expired
   record or a conflicting correction. Require a visible witness or abstain.
3. Prototype an opt-in link across a clarification. Start with a single
   ordered user → assistant → user sequence inside one visible episode.
   Require a matching field cue in the clarification and independent evidence
   in the answering record. Do not infer an argument value from a field name.
   Stop on a gap, ambiguous time, veto, boundary or contradiction. Preserve
   the initiating question and reply as explanatory dependencies. Only a
   delivered source can receive outcome credit.
4. Compare against the unchanged engine, direct and joined BM25, dense pairs,
   their blend, and a simple next-user expansion with the same context and
   budget. Ablate the link, detail preference and extra Harmony layers separately.

**First files** — [exchange reader](../crates/spectral-ingest/src/document/conversations/exchange.rs),
[detail evidence](../crates/spectral-ingest/src/document/conversations/exchange/details.rs),
[Harmony](../crates/spectral-graph/src/brain/harmony.rs),
[driver](../crates/spectral-bench-accuracy/examples/agent_memory/documents.rs)
and [scoring](../scripts/agent_memory/score.py).

**Decision** — Aim for at least 52% in the operation condition and 46% on the
request alone, with less than one percentage point lost on user-source
transfer. With only 110 questions, a few examples can move the result. Inspect
all paired losses, test on a second development corpus and leave the feature
opt-in until independent evidence supports promotion. If the source never
enters the candidate set, fix nomination before adjusting fusion weights.

## 2. Recognize a repeated situation without forcing a match

Keep the current one-example-per-episode rule. In training diagnostics,
matching visit numbers discarded useful evidence. Test whether the most recent
independent observation, the transition since the last action and a short
ordered suffix distinguish repeated actions. Include unfinished episodes.
Never choose a historical position by looking at its next action.

- Use five episode-disjoint training folds. Measure first actions, consecutive
  actions without an observation, repeated actions and previously unseen paths
  separately. Compare the existing labeled projection, logistic regression,
  nearest prefix and smoothed transition counts.
- Add a second-observation test. Offer the agent a choice of a prior record
  to check, reveal only the actual logged record, and count ambiguities
  resolved, incorrect exclusions and extra reads. Compare against checking
  the most recent record and the best fixed offset.
- Target 88% next-action accuracy on a fresh development set and a five-point
  improvement on repeated actions. For exact re-entry preserve zero false
  acceptances on the existing unsupported cases. Report coverage along with
  errors. If the best interpretation is ambiguous, show the alternatives.

Start in [workflow](../crates/spectral-ingest/src/sqlite_store/encounter/workflow.rs),
[stream tracking](../crates/spectral-recognition/src/stream.rs) and
[episode replay](EPISODES.md). Keep the ordered and canonical lookup controls.
They currently tie Spectral on the conservative position tasks.

## 3. Demonstrate that learning from outcomes helps

Construct chronological streams with repeated situations and genuine
source-use reports. If an experiment substitutes generated feedback, label it
as a simulation. Compare frozen retrieval, recency, global popularity, a
per-source ledger and situation-conditioned use. Give each arm the same
admissible observations and equivalent feedback opportunities. Hold back
some entire users, workflows and time periods. Count corrections, wrong
reuses, duplicate credits and time taken to stop surfacing an obsolete fact.

The decisive test is a changed preference or procedure. A fact useful in one
project must lose influence after correction there and remain independent in
another. Require zero credit at preview, zero duplicate credit after retry and
zero obsolete evidence after a confirmed deletion and refresh. Measure
performance on new sources separately from sources already judged.

## 4. Prove the value of the complete brain

Build a task runner where the agent must act in a local, resettable environment.
Give each task a machine-checkable final state, an allowed information boundary,
a restart, and at least one plausible wrong alternative. Examples include
resuming an interrupted export, applying a changed project preference or
selecting the right record after two nearly identical failures. Add independent
human-authored or public workflows that the implementer did not design.

| Experiment | Change only | Hold fixed |
|---|---|---|
| Memory organization | No memory, recent window, BM25, dense retrieval, strong hybrid, full Spectral | Model, system prompt, runtime tools, history, token budget and action limit |
| Contribution of each library | Remove one layer per arm, then test important pairs | Same tasks, observations, seeds and budgets |
| External comparison | Maintained releases of at least three independent memory systems, for example Mem0, Zep/Graphiti and Letta | Document recommended configuration, available services, cost, versions and failed tasks |
| Portability | At least two unrelated model families and two sizes | Same held-back tasks and evaluation rules |

Use official interfaces and let competing systems use their intended ingestion
and update behavior. Evaluate local-only and service-assisted setups separately.
Account for preprocessing, model calls, storage, tokens, latency and failures.
Use public or synthetic fixtures unless the owner authorizes another corpus.
Never send private histories or incur external inference charges without approval.

**Primary outcome** — Fraction of tasks reaching the required final state
without an unauthorized action. Report supported answers, wrong actions,
abstentions, cost per success and time to recovery alongside it. A faster
lookup or a higher retrieval score by itself cannot establish this result.

## 5. Make the result fast, reproducible and independently testable

Run matched release builds at 1,000, 10,000 and 100,000 events, then one
million on a host with adequate headroom. Measure cold open, warm read,
single edit, batch import, feedback, expiry, deletion, restart and concurrent
read/write behavior. Publish median and p95, throughput, peak memory, bytes
per event and index build time. Test both the portable SQL path and SQLite
tokenizer fast path. Require score and source equivalence for optimizations.
Investigate any repeatable p95 or peak-memory regression over 10% before
adopting it. Keep the paired timing files and failed runs.

Freeze the evaluation plan and source before opening a reserved split.
Estimate the required number of independent tasks from pilot disagreement
rates. Resample at the user, conversation or task level as appropriate.
Report paired differences, simultaneous 95% intervals against all named
controls, and results by workload. Never select the primary metric after
seeing test results. Once used for tuning, a test split becomes development
data. Seek a new independent evaluation.

**Threshold for a leadership claim** — Target a gain of at least five
percentage points in end-to-end success over the strongest matched competitor.
Require a positive simultaneous lower bound, no scope or provenance violations,
competitive cost and latency, and reproduction by someone outside the project
on new tasks. Publish losses and incompatible configurations. Restrict the
claim to the tested conditions. Until then, describe exactly what Spectral
demonstrates and where the evidence remains uncertain.

## End each Gemini session with a decision

Record the source revision and dirty-tree digest, experiment ID, hypothesis,
one intended difference, datasets and splits, command, resource limits,
primary metric, paired results, safety checks, regressions and artifact paths.
Finish with **keep**, **reject** or **inconclusive**, then name the single next
experiment and what observation would reverse the decision. Preserve failed
experiments so another model does not repeat them.

