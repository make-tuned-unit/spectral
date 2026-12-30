# Agent memory checkpoint

December 20, 2026 · Development results only

Start with [the design principles](VISION.md), [one complete turn](LIVE_RUNS.md)
and [the next-run checklist](internal/AGENT_MEMORY_PROTOCOL.md). The central question
is what the agent has actually encountered, what happened next on other occasions,
and which records it later reported using. Keep those three claims separate.

The [30 December Harmony replay](ENGINE_BALANCE.md) compares what the individual
layers contributed when only six messages could be delivered.
The [tool argument and workflow replay](AGENT_MEMORY_REPLAY.md) measures when
`HarmonyConfig::user_tool_arguments()` finds more sources, where the first
result gets worse and which workflow decisions are hardest.
The [workflow review study](WORKFLOW_REVIEW.md) checks repeated actions
in five training folds. It measures the cost of explaining a decision,
which alternatives have historical support and how many mistakes an agent
can flag for a fixed amount of review.
The [first-choice replay](WORKFLOW_FIRST.md) measures what happens when
the same three sources are put in a different order. It reports both
individual decisions and conversations where every action matched.
The [return-path replay](WORKFLOW_RETURNS.md) measures how quickly an agent
can verify a precedent and how often that precedent would mislead it.

## What is ready to use

- Use `Brain::prepare_turn` to bring retrieval, recognition, action history,
  graph evidence and the outcome ledger together. The [live example](../crates/spectral/examples/live_handoff.rs)
  shows the caller's responsibilities. Give recognition observed events only.
  Keep a retrieved answer or a hypothetical next action out of the live stream.
- Use [routine tracking](LIVE_RUNS.md) for a continuing run and [episode
  replay](EPISODES.md) to inspect gaps. A unique ending can survive an
  ambiguous path. A bound pattern requires consistent, one-to-one values
  across steps. A plausible path never certifies what fixed a problem.
- Use `WorkflowConfig::labeled()` for ordered logs with explicit speaker or
  channel labels. It compares the latest reading per label alongside prior
  text, the most recent action and observations since that action. One episode
  contributes at most one example to each decision point. Inspect uncompleted
  histories and alternatives as well as the leading action.
- Use `HarmonyConfig::user_exchanges()` to locate a user's statement via
  related replies. Opt in to `HarmonyConfig::user_details()` when looking for
  particulars of a past request. Normal Harmony defaults are unchanged.
  An independently selected operation can contribute its name and required
  field names via `OperationCue`. Never give this hint answer values.
- Inspect before delivering. Credit only records actually delivered to the
  agent. Check session, visibility, time and revision again after a write,
  edit, expiry or deletion. See [outcome semantics](SITUATION_OUTCOMES.md)
  and the [integration tests](../crates/spectral/tests/library_turn.rs).

### How the detail option works

A user introduces a term in the current uninterrupted dialogue and a following
assistant or tool repeats it in the same exchange. Count the earliest such reply.
Exclude query terms, operation hints, role labels and common function words.
Choose at most 16 stems by increasing prompt frequency, then by stem. With
`N` eligible prompts and `df` containing the stem, each weight is
`(ln((N + 1)/(df + 0.5))/ln(N + 1))²`. Ignore stems in every prompt.
For summed weight `m`, multiply an existing match by `1 + 0.25 m/(1 + m)`.
An echo alone cannot introduce a candidate or establish the truth of a claim.

The clean index stores possible witnesses. A query applies current exclusions
and recomputes affected evidence. A rejected record cuts off its exchange.
The scorer refines competitive blocks using the maximum multiplier and delays
duplicate selection until the order is certain. `ExchangeHit.details` exposes
the stems, counts and reply keys. A reply witness has no separate delivery
credit. [Tests](../crates/spectral-ingest/src/document/conversations/exchange/details.rs)
cover 1,024 rejection masks and 300 bounded rankings against exhaustive selection.

## Measured development results

We used these examples to develop and choose methods. The reserved runs were
left for a future evaluation. Each row measures a different decision. Scores
cannot be averaged into a universal ranking. The links contain every method
and the scoring hashes. Each directory also has a compressed case table
without source text or memory keys.

| Decision and metric | Spectral | Comparison | Data |
|---|---|---|---|
| Next recorded action, 3,684 decisions in 1,004 ABCD conversations | Labeled workflow 3,161 correct (85.80%) | Logistic regression 3,156 (85.67%) | [Summary](assets/agent-memory-dev/abcd/summary.json) · [Cases](assets/agent-memory-dev/abcd/cases.csv.gz) |
| Mem2Act source recall at six, request only | Harmony with details and MiniLM 41.82%, exchange scorer with details and MiniLM 43.03% | Joined BM25 and paired MiniLM 42.27% with identical duplicate filtering, 42.73% without | [Summary](assets/agent-memory-dev/mem2act/summary.json) · [Cases](assets/agent-memory-dev/mem2act/cases.csv.gz) |
| Same requests plus operation and required fields | Harmony with details and MiniLM 44.85%, exchange scorer with details and MiniLM 47.12% | Hinted BM25 and paired MiniLM 48.67% with identical filtering, 49.12% without | [Summary](assets/agent-memory-dev/operations/summary.json) · [Cases](assets/agent-memory-dev/operations/cases.csv.gz) |
| LongMemEval-S transfer, 419 questions with user evidence among 500 | Harmony with details 85.65%, adding MiniLM 85.78% | Direct retrieval with MiniLM 85.34% | [Summary](assets/agent-memory-dev/transfer/summary.json) · [Cases](assets/agent-memory-dev/transfer/cases.csv.gz) |
| Locate an ending after a missing step, 1,464 probes | 1,263 correct, 0 wrong, 201 withheld | Exhaustive ordered scan tied. Shortest span got 1,334 correct and 130 wrong | [Summary](assets/agent-memory-dev/reentry/summary.json) · [Cases](assets/agent-memory-dev/reentry/cases.csv.gz) |
| Consistently renumbered objects, 1,464 missing-step probes | Bound patterns 1,190 correct, 0 wrong, 274 withheld | Canonical lookup tied. Closest canonical got 1,245 correct and 219 wrong | [Summary](assets/agent-memory-dev/relabel/summary.json) · [Cases](assets/agent-memory-dev/relabel/cases.csv.gz) |

The paired 95% intervals for the differences in percentage points include zero
for labeled workflow versus logistic regression (−0.56 to +0.89), Harmony
versus the distinct joined control (−5.56 to +4.13) and Harmony versus the
distinct hinted control (−10.00 to +1.70). Method choice on development data
introduces additional uncertainty. These comparisons do not establish superiority.

The two Mem2Act rows share 110 questions in 104 groups. We kept 127 reference
links, including one missing source scored as zero. We averaged the fraction
of verbatim links recovered per question, allowing six messages and 6,000
bytes including separators. The transfer run used separate histories and
order-only timings. These are source retrieval tests. They do not measure
generated answers, successful tool execution or end-to-end agent success.

The replay rows are controlled perturbations of trajectories already in
memory. There are 4,531 re-entry probes and 4,305 renumbering probes in total.
Spectral accepted zero of 2,210 unsupported swaps and zero of 1,834 unsupported
renumbering probes. Many probes share trajectories or inputs. Treat the
counts as descriptive. A conservative refusal and a wrong answer have
different consequences for a live agent.

## Where to work next

1. **Missing arguments.** The weakest comparison is the operation-hint row.
   Separately measure locating the topic and finding the user who actually
   supplied a required value. Compare direct, paired and joined text at the
   same budget. Require an explicit source key for every new contribution.
2. **Repeated decisions.** In five training folds, a diagnostic approximation
   correctly ranked 542 of 895 repeat decisions using the first historical
   occurrence. Requiring the same visit number with sparse-case fallback got
   377. Preserve one witness per episode. Investigate whether the intervening
   observations discriminate among continuations. Evaluate on training folds
   before touching the reserved split.
3. **Ambiguity.** Record what a second independent observation resolves.
   Report wrong answers, coverage and unsupported acceptances together.
   Keep the exhaustive canonical and ordered controls.
4. **Cost and portability.** Run the paired timing protocol before advertising
   a speedup. Check cold preparation, warm queries, late feedback, memory,
   updates and rebuilds separately. Preserve SQL fallback and exact tokenizer
   equivalence across SQLite builds. Audit the isolated FTS5 interface in
   [porter.rs](../crates/spectral-ingest/src/document/porter.rs) on each new platform.

