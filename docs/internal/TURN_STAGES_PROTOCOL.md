# Reviewed turn latency

16 December 2026. We already know the search quality and earlier total
times. The new intervention compares two synchronous, instrumented
runs of the same two BEIR test collections.

The original reader fetches the direct prefix before the reviewed
ranking. The candidate requests one direct hit and keeps the existing
full snapshot check. It uses the original query and reviews to select
keys, then reads the missing records at the same revision in one
transaction. Use the existing time normalization shortcuts for common
whole seconds and the open validity sentinel. Keep the general
expressions for other timestamps. Leave the ledger, all eligibility
checks and clock semantics intact.

Use prepared scaled reviews, prepared reviewed cues, and the same cue
reader with an index. Visit each twice per query, reversing the second
triplet and cycling the six permutations. Check all deliveries through
rank 100 against previously saved rankings, including TF-IDF and empty
results. Verify source identities, positions, policies, traces within
each reader, unreported outcomes and event counts.

Measure evidence gathering, recognition, receipt construction including
the final revision check, synchronous recording, and outer elapsed time.
The primary comparison is evidence time on Passage queries. Average
the two visits for each reader and question before the paired analysis.
Report medians, p95 and paired mean differences grouped by identical
positive source sets. Include the seven TF-IDF questions in whole-run
latencies. Keep outliers and report the dominant stage of the slowest
requests. Observations from separate live runs are sensitive to load.
An improvement in one stage cannot establish an improvement in another.

## Addendum: checkpoint worker and clean rerun

16 December 2026, after the first runs and before the rerun. The text
above covers two passes. A third pass, the optional checkpoint worker, was
added after the first timings pointed at the ledger. Those first runs are
exploratory. The unchanged-worker run overlapped a release build, the test
suites, Clippy and the first worker run, and evidence time fell during the
worker run even though the worker cannot affect evidence gathering.

Rerun the passes one at a time with no build or test running. Use four
rounds and rotate the pass order so each pass starts one round. Use one
binary for the unchanged and worker passes. Evidence time is the negative
control for every ledger comparison.

Add a diagnostic pass with automatic checkpoints disabled on the primary
connection and no worker. Around every delivery, read the WAL frame and
backfill counters from the shared index. This tests whether slow ledger
writes coincide with checkpoints. The diagnostic build is not shipped.

Decide as follows, pooling rounds within a question:

- Keep the read change if the paired Passage evidence saving is above zero
  with a 95% interval that excludes zero in both collections.
- Keep the worker if the paired ledger saving excludes zero in both
  collections, exceeds the change in evidence time for the same runs, and
  ledger writes above 50 ms are fewer in total.
- Otherwise remove the change and report the result.

### Lockstep replacement

The first sequential rerun was stopped during its first pass, before any
timing was read, because unrelated builds raised the load average above
100. Sequential passes cannot be compared on this machine.

Run the four passes as four processes, each with its own database. They
prepare in parallel. Then a coordinator lets one process at a time answer
one question, all six visits, and rotates which process goes first. Wait
20 ms between turns so a checkpoint requested by one process rarely
overlaps another. The old read path is the current source with the three
read edits reversed. Every process uses the same diagnostic harness and
compiler flags. Run four rounds per collection. The decision rules above
are unchanged, with evidence time still the negative control.

One SciFact lockstep round completed and was inspected. It is excluded
from the results: the four databases took 12 minutes to prepare, and the
pass without automatic checkpoints started with about one million WAL
frames left by ingestion, which slowed its reads. In the remaining rounds
each collection is ingested once with default settings and cloned for
every pass. Nothing else changes.

### Outcome

Four rounds completed for both collections. The read change met its rule
and stays. The worker's ledger saving did not exclude zero on NFCorpus, so
the worker was removed. See [the report](../TURN_TIMING.md).
