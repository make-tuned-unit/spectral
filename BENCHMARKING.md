# Benchmarking Spectral

Start with [what a Spectral brain should remember](docs/VISION.md).
The [episode replay](docs/EPISODES.md) compares ordered observations with
the last cue alone, keeps abstentions in the counts and checks source
records against two public event logs.

For standard document retrieval metrics, see the [BEIR test results](docs/BEIR.md),
[offline query explorer](docs/assets/beir.html) and
[scoring protocol](docs/internal/BEIR_PROTOCOL.md). The saved rankings cover
all 2,029 test queries on SciFact, NFCorpus and ArguAna.

The [review comparison](docs/REVIEWED_SOURCES.md) adds training judgments
to SciFact and NFCorpus. It includes the original ranks, a single supporting
question per source, shuffled review questions, all eight TREC runs and a
[per-question audit](docs/assets/review.html). Keep these results separate
from evaluations without training judgments.

For conversations and meetings, start with the
[public evidence replay](docs/EVIDENCE.md). It checks the sources
returned by Balanced, Dialogue and two BM25 controls on LoCoMo and
QMSum. The [interactive audit](docs/assets/evidence.html) opens locally.

The earlier experiments below used different configurations and
denominators. “Held-out” describes a sample at the time of its original
run. Later Spectral experiments used LoCoMo for development.

## 0. Environment

- **Toolchain:** stable Rust (see CI); no nightly features.
- **Determinism:** recall and recognition are deterministic given brain state.
  Note recall auto-reinforces on read (a small `signal_score` nudge), so a brain
  that has been queried is not byte-identical to a fresh one — for reproducible
  retrieval metrics, always pass `--fresh-brains` (below) or open read-only.
- **Known limitation:** the ONNX-based vector-comparison bench links `ort-sys`,
  which has no prebuilt binary for some targets (e.g. Intel macOS). Those two
  crates build on Linux CI; everything else builds everywhere. Test per-crate
  rather than `--workspace` if `ort-sys` fails locally.

Record with every run: `git rev-parse HEAD`, the dataset SHA256, and — for
end-to-end accuracy — the exact actor/judge model IDs.

## 1. Correctness & stability (no dataset, no API key)

```bash
# Per-crate (ort-sys blocks --workspace on some hosts)
cargo test -p spectral-graph  --lib
cargo test -p spectral-ingest --lib
cargo test -p spectral-core --lib && cargo test -p spectral-cascade --lib \
  && cargo test -p spectral-tact --lib

# The end-to-end proof suite — prints observed behavior as evidence
cargo test -p spectral-graph --test e2e_verification -- --nocapture
```

`e2e_verification` drives the public API and captures: deterministic recall,
recognition (familiarity vs novelty), the visibility boundary under spreading,
async-runtime safety, federation provenance/boundary, a concurrency stress test
(8 threads × 40 interleaved read/write ops — no deadlock/corruption), and an
adversarial-query fuzz test (FTS metacharacters, injection, unicode, a
100k-char megatoken — all return cleanly).

## 2. Speed micro-benchmarks (criterion)

```bash
cargo bench --bench retrieval          -p spectral   # recall latency / ingest throughput
cargo bench --bench vector_comparison  -p spectral   # vs BGE-small-en; downloads ~330 MB on first run
```

These measure *speed*, not answer quality — do not cite them as a memory-quality
comparison. Full results: [benches/RESULTS.md](benches/RESULTS.md).

### Offline Harmony latency and delivery checks

Build the same runner on both revisions and save each executable under
a different name. Use the same input file, build profile and budgets.
The runner loads one LongMemEval shard at a time. Each question gets a
fresh local brain with blinded session IDs and a fixed end-of-day clock.
The first call includes index construction. Each repeat runs full Harmony
on the kept index. Fixture ingestion, digest computation and rendering
are outside the timer. No API key is needed.

```bash
cargo build --locked --release -p spectral-bench-accuracy --example harmony_latency
# Before the change, save the executable as ./harmony-before.
# After the change, save the rebuilt executable as ./harmony-after.
SPECTRAL_HARMONY_BATCH=1 ./harmony-before --repeats 7 shard.json > before.jsonl
SPECTRAL_HARMONY_BATCH=1 ./harmony-after  --repeats 7 shard.json > after.jsonl
python3 scripts/compare_harmony_latency.py --before before.jsonl --after after.jsonl
```

The runner writes all rows, then exits with an error if a repeated trace
changed. The comparison checks ordered memory keys and unrendered text
separately from scores, witnesses and layer telemetry. It flags changed
deliveries and unstable candidate traces. Inspect new traces even if
delivery matches. The trace digest uses Rust debug formatting, so use
the same result schema on both builds.

Use separate comparisons for S and M because they share question IDs.
The warm metric takes the median per history before comparing histories.
The paired speedup is the median of the per-history before/after ratios.
On a busy machine, alternate which build goes first on each history.
See [the paired run](docs/HARMONY_PERFORMANCE.md) for the measurements.

## 3. Retrieval quality — the $0 oracle

The Tier-0 oracle measures retrieval only (no LLM, no API key). Metrics:

- **evidence-turn recall (`ev-rec` / `ev-mic`)** — of the turns LongMemEval
  itself labels `has_answer: true`, the fraction retrieved. **This is the real
  retrieval-quality metric.** It is only defined where the dataset ships those
  labels: 479 of the 500 LongMemEval-S questions (the 21 `_abs` abstention
  questions carry no label, and the metric is *undefined* for them, not zero),
  and on LoCoMo conversions made with per-turn labels. Legacy unlabelled
  conversions show `n/a` for this metric.
- **session-recall** — of the sessions that contain the answer, the fraction
  whose memories the retrieval surfaced. Coarse: a 40-turn session counts as
  recalled even when the one evidence turn is missing.
- **answer-session turn coverage (`as-cov`)** — of *every* turn in an
  `answer_`-prefixed session, the fraction retrieved. **Published as
  "key-recall" until 2026-08-07; that name was wrong.** Its denominator is
  10,960 turns against 896 real evidence turns — **12.2× diluted** — so it is
  evidence-*session* turn coverage, not evidence recall, and it must not be
  cited as evidence about retrieval quality. Retained only so archived runs
  stay comparable with the numbers they were published with. See
  `docs/internal/turn-level-evidence-recall-2026-08-07.md` (R15).

Backfill the evidence metric onto any archived oracle row file for $0:

```bash
cargo run -p spectral-bench-accuracy --release -- oracle-evidence \
  --dataset path/to/longmemeval_s.json --rows archived-rows.jsonl \
  [--baseline other-arm.jsonl] [--out sidecar.jsonl]
```

```bash
# LongMemEval-S — retrieval was DEVELOPED against this, so results are IN-SAMPLE.
cargo run -p spectral-bench-accuracy --release -- oracle \
  --dataset path/to/longmemeval_s.json \
  --output oracle-rows.jsonl --label lme_s --fresh-brains
# Sample a subset with --max-questions N and/or --categories <comma-list>.
```

**In-sample result (LongMemEval-S, all six memory types, published routing):**

| memory type | session-recall | as-cov (NOT evidence recall, R15) |
|---|:-:|:-:|
| single-session-user | 100.0% | 46.3% |
| single-session-assistant | 100.0% | 68.6% |
| single-session-preference | 93.3% | 32.4% |
| knowledge-update | 100.0% | 56.1% |
| multi-session | 98.3% | 51.8% |
| temporal-reasoning | 100.0% | 51.4% |
| **overall** | **98.6%** | **51.1%** |

**Instrument correction (R15, 2026-08-07).** The second column above is
answer-session turn *coverage*, not evidence recall — its denominator counts
every turn of every evidence session. The row file behind this particular
table was not retained, so its evidence-turn number is **unknown**. For the
shipped-config run that *is* retained (`r12-baseline`, cascade + shape
routing, porter), rescoring the same retrieved keys against LongMemEval's own
`has_answer` labels gives **evidence-turn recall 793/896 = 88.5% micro,
90.5% macro over the 479 labelled questions, with 27 of them retrieving zero
evidence**. That is **not an improvement on any coverage figure on this page**
— no gate, no actor, no comparison was run. It is the same retrieval measured
against a denominator 12.2× smaller and correctly chosen. The actionable part
is the spread: `single-session-preference` sits at **29/44 = 65.9%** with
**9 of 30 questions retrieving zero evidence**, a defect invisible at session
level.

*In-sample — the retrieval config was tuned against this dataset. It shows the
ceiling, not generalization. For generalization, see §4.*

## 4. Historical LoCoMo sample

This 120-question sample tested transfer at the time of its original run.
For a fresh comparison on the full set of resolvable conversation questions,
use [the current replay](docs/EVIDENCE.md).

```bash
# 1. Get LoCoMo and convert it to the oracle's schema (deterministic sample).
curl -sL https://raw.githubusercontent.com/snap-research/locomo/main/data/locomo10.json -o locomo10.json
python scripts/locomo_to_oracle.py locomo10.json locomo_heldout.json --per-cat 40

# 2. Run the same $0 oracle on it.
cargo run -p spectral-bench-accuracy --release -- oracle \
  --dataset locomo_heldout.json --output locomo-heldout.jsonl \
  --label locomo_heldout --fresh-brains
```

The converter (`scripts/locomo_to_oracle.py`) marks the sessions holding each
question's `evidence` turns with the oracle's `answer_` prefix, excludes
adversarial and open-domain questions, and samples deterministically.

The converter now labels turns by `dia_id` and supports `--verify` for
checking that older samples retain their membership and order after
labels are added. The [turn-label audit](docs/internal/r19-locomo-turn-labels-2026-08-08.md)
shows why session recall alone overstated retrieval quality. The table below
comes from the older sample. Its last column counts every turn in an answer
session, including turns unrelated to the answer.

**Held-out result (LoCoMo, 120 questions, same code & routing, deterministic seed):**

| memory type | session-recall | answer-session turn coverage (NOT recall — see caveat) |
|---|:-:|:-:|
| single-session-user | 100.0% | 17.4% |
| temporal-reasoning | 100.0% | 14.7% |
| multi-session | 78.6% | 9.4% |
| **overall (held-out)** | **92.9%** | **13.8%** |

These numbers describe session selection. They cannot establish
retrieval of the cited turns or generalization to new histories.
For instance, [rescoring a separate full LoCoMo baseline](docs/internal/r19-locomo-turn-labels-2026-08-08.md)
found 95.06% session recall alongside 59.86% evidence-turn recall.

## 5. End-to-end accuracy (needs an actor API key)

For the current [Harmony QA evaluation](docs/HARMONY_QA.md), set
`ANTHROPIC_API_KEY` in the environment. The command below calls the reader and
judge for the whole dataset and incurs API charges. It uses local retrieval
with blinded session IDs. Start with the free `oracle` check in the linked
protocol to inspect retrieval first.

```bash
SPECTRAL_DATED_CONTEXT=1 SPECTRAL_HARMONY_BATCH=1 SPECTRAL_HARMONY_MAX_BYTES=200000 \
  cargo run -p spectral-bench-accuracy --release --bin spectral-bench-accuracy -- run \
  --dataset longmemeval_s_cleaned.json --actor-model claude-sonnet-4-6 \
  --judge-model claude-sonnet-4-6 --retrieval-path harmony --no-expand-queries \
  --ingest-strategy per_turn_labeled --max-results 40 --confirm-cost \
  --work-dir bench-output/qa-s --output bench-output/qa-s.json
```

Pin and report the **actor and judge model IDs** — accuracy is meaningless
without them. The published 81.5% (LongMemEval-S, Sonnet actor) is **in-sample**
and front-runs an optional Haiku query-expansion call (≈$0.25/1k); recall itself
is LLM-free.

**Held-out end-to-end accuracy (LoCoMo, n=120, claude-sonnet-4-6 actor + judge,
temp 0, 0 quarantined, total eval cost ≈ $1.14 + $0.29 judge):**

| category | accuracy |
|---|:-:|
| single-session-user (single-hop) | 85.0% (34/40) |
| temporal-reasoning | 72.5% (29/40) |
| multi-session (multi-hop) | 40.0% (16/40) |
| **overall (held-out)** | **65.8% (79/120)** |

Same converted subset as §4 (adversarial + open-domain excluded, so not
comparable to full-protocol LoCoMo leaderboard numbers). Failure decomposition:
of the 41 misses, **29 are synthesis** (evidence retrieved, actor answered
wrong) and **12 are retrieval** (evidence incomplete — concentrated in
multi-hop). The honest weak spot is multi-hop; single-hop and temporal are
strong. Run it yourself: `federation_ab`'s sibling flow in §4 plus the `run`
subcommand — the entire held-out accuracy eval reproduces for about **the price
of a coffee (~$1.50)**.

## 5b. Federation accuracy A/B (gates shipping federation)

Does merging a teammate's shared wing change end-to-end accuracy? Same actor,
judge, and questions; the only variable is the merged wing. Harness:
`cargo run -p spectral-bench-accuracy --release --bin federation_ab -- <converted_locomo.json>`.
Each LoCoMo conversation's two speakers become two brains: the user's turns are
private; the teammate's turns are shared into a wing, exported as a pack, and
imported mid-run. Both arms use the real federation recall path
(`recall_scoped`, provenance-tagged, spreading on) — so the A/B also end-to-end
exercises the sync wiring.

**Result (n=30, 10/category, claude-sonnet-4-6 actor+judge, temp 0):**

| category | private-only | federated | net |
|---|:-:|:-:|:-:|
| multi-session (multi-hop) | 40% | **60%** | +2 |
| single-session-user | 50% | **70%** | +2 |
| temporal-reasoning | 70% | 50% | −2 |
| **overall** | **53%** | **60%** | **+2** (fixed 5 / broke 3) |

Reading (n=30 is directional, ±3.3pp/question — not definitive):
- **Federation helps most where solo memory is weakest** — multi-hop, the
  held-out weak spot, gains the most (40→60%): the teammate's turns carry the
  evidence the user's own memories lack.
- **The regression attributes cleanly to displacement, not a design flaw**: all
  3 broken questions are temporal-reasoning, where an avg of 43–61 private
  (dated, own-timeline) memories were displaced from the context by shared ones.
  That is a knob-turn (per-origin context cap / scope routing for temporal
  shapes), exactly what the instrumentation (`f_shared_in_context`,
  `f_private_displaced` per row) was built to isolate.

## 5c. Internal federation / stratified retrieval (single-user, content constant)

Does partitioning ONE user's memory (multi-DB fan-out, or in-DB per-session
stratification) improve multi-session recall? Harness:
`cargo run -p spectral-bench-accuracy --release --bin stratified_ab -- <converted_locomo.json> [--accuracy]`
— three arms over the same corpus and context budget (K=40), LoCoMo
multi-session slice (n=40):

| arm | session-recall | as-cov (NOT evidence recall, R15) | zero-recall | accuracy |
|---|:-:|:-:|:-:|:-:|
| monolith (today) | 85.2% | 11.8% | 2 | **35%** |
| sharded (one brain/session + fan-out) | **100.0%** | 7.0% | 0 | — |
| stratified (in-DB round-robin) | **100.0%** | 7.8% | 0 | 28% |

Two findings, one honest verdict:
- **The coverage mechanism works, and multi-DB is unnecessary for it.** Both
  partitioned arms reach perfect session coverage (11 questions improved, 0
  regressed, both total-miss questions recovered), and the in-DB stratified
  variant matches multi-DB sharding — same guarantee, none of the N-brains
  overhead.
- **Blanket stratification does NOT convert to accuracy** (35%→28%, fixed 2 /
  broke 5). The decomposition is clean: both fixes are exactly the
  coverage-deficient questions (session-recall 0.60/0.00 → 1.00); all five
  breaks had *full* monolith coverage already, and thinner per-session depth
  (11.8%→7.8% answer-session turn coverage) removed supporting detail the
  actor needed.

Coverage and depth trade against each other at fixed K. The implied lever —
capture the coverage gain without the depth cost — was pre-registered as
**coverage backfill** (keep monolith top-K/2 intact, round-robin session
coverage into the back half) and validated on a **fresh split** of 40 unseen
multi-session questions:

| arm (fresh split) | session-recall | as-cov (NOT evidence recall, R15) | accuracy |
|---|:-:|:-:|:-:|
| monolith | 92.6% | 11.9% | **40%** |
| stratified (blanket) | 100.0% | 8.2% | — |
| backfill (pre-registered) | 96.2% | 11.5% | 38% |

**Validation verdict: no lift — backfill does not ship** (net −1, fixed 1 /
broke 2; the ship bar was net ≥ 0). Three honest observations:
- The calibration split had been unusually coverage-starved (85.2% monolith
  session-recall, 2 total misses); the fresh split's monolith was healthier
  (92.6%, 0 misses) — regression to the mean ate most of the addressable gap.
- Backfill's coverage is bounded by the wide retrieval pool: on 5 of 9
  coverage-deficient questions the missing session wasn't in the top-200 pool
  at all, so no re-ranking policy could recover it.
- Even where backfill *did* recover coverage, the actor sometimes still failed
  (and once regressed) — on this benchmark, multi-session accuracy is
  dominated by actor-side synthesis, not retrieval coverage (consistent with
  §5's 29-synthesis / 12-retrieval failure decomposition).

Conclusion across the family: partitioning/stratification mechanisms reliably
lift retrieval *coverage* but have not converted to accuracy in any variant
tested — matching the repo-wide pattern (ACR, fetch_mult). The one federation
result that **did** convert (§5b) added *content* (a teammate's memories), not
ranking policy.

## 5d. Actor-synthesis prompt (multi-hop) — pre-registered, NO lift

29 of 41 held-out multi-hop failures (§5) are actor-side: the evidence is
retrieved, the actor answers wrong — most often *under-enumeration* (returning
two items when three exist across sessions). The default `factual_direct` prompt
that the shape-classifier routes "What/Which" questions to opens with "answer in
as few words as possible" — actively *instructing* under-enumeration. A revised
prompt (V1: decide one-vs-several first, enumerate the complete set across all
sessions when several, stay terse when one) was frozen after calibration and
validated by `replay-actor` (retrieval held constant, prompt the only variable):

| split | n | baseline | V1 | net | fixed / broke |
|---|:-:|:-:|:-:|:-:|:-:|
| calibration (design-informed — tainted) | 40 | 40.0% | 50.0% | +4 | 4 / 0 |
| fresh (untainted) | 40 | 40.0% | 42.5% | +1 | 3 / 2 |
| extension (untainted) | 100 | 48.0% | 51.0% | +3 | 8 / 5 |
| **pooled clean (fresh+ext)** | **140** | **45.7%** | **48.6%** | **+4** | **11 / 7** |

**Verdict: no ship.** Pre-registered bar was net > 0 **and** discordant ratio
≳ 2:1; the pooled result is net +4 but ratio **1.57:1**, sign test p = 0.48 —
statistically indistinguishable from noise. The direction is consistently
positive (+4 / +1 / +3), but the breaks and fixes split across *both* question
shapes (fixed: 5 enumeration / 6 other; broke: 3 enumeration / 4 other), so no
shape-targeted variant cleanly captures the wins. The mechanism is a
precision/recall trade at the answer level: enumeration pressure raises recall
(recovers missed items) but lowers precision (adds unsupported ones), netting
out within noise.

**Family conclusion (do not re-chase):** across every lever tested — ACR,
`fetch_mult`, stratification/backfill (§5c), and this actor prompt — *retrieval
re-ranking and actor prompting have not moved multi-hop accuracy on this
benchmark.* The only intervention that converted (§5b) **added content**
(a teammate's shared memories). The honest read: LoCoMo multi-hop is bottlenecked
by information the brain doesn't hold, not by how it ranks or is prompted over
what it holds.

## 6. Honesty ledger (do not delete)

- **In-sample vs held-out** is labeled on every result. Held-out is the number
  that counts externally.
- **Speed ≠ quality.** The 6.8× figure is a latency micro-benchmark.
- **Recognition** is strong at near-duplicate/verbatim, **not** paraphrase
  (measured coverage AUC ≈ 0.55 on paraphrases).
- **What didn't work** is published too — `fetch_mult` null, associative-recall
  did not convert to accuracy on LongMemEval, TACT tiers were retrieval-inferior.
  See `docs/internal/`.

## 7. One-command reproduction

```bash
git rev-parse HEAD                                   # pin the code
sha256sum longmemeval_s.json locomo_heldout.json     # pin the data
cargo test -p spectral-graph --test e2e_verification # correctness
# then §3 (in-sample) and §4 (held-out) as above.
```
