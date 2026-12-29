# Where a slow turn spends its time

**16 December 2026.** Most slow ledger writes coincide with SQLite
copying its write-ahead log (WAL) into the database. Across both
collections, 100 of the 137 ledger writes over 50 ms in the current reader
happened during a checkpoint. A smaller read path saves 0.37 to 0.98 ms
per Passage question and is now the default. A background checkpoint
worker missed the bar set before the run, so it is not included.

[Results](turn-timing.json) · [Deliveries and WAL counters](assets/turn-timing.zip) ·
[Protocol](internal/TURN_STAGES_PROTOCOL.md) · [Previous timings](CUE_COST.md)

## Timing one delivery

`deliver_timed` returns the usual result with four wall times: evidence,
recognition, receipt and ledger. Policy, feedback and receipt rules are
the same as `deliver`. The times stay with the caller. With deferred
delivery, `ledger` covers only handing over the write. `attempts` is above
one if a write landed in the middle and the turn started over. The times
then cover every try.

```rust
let (result, times) = brain.prepare_turn(&request)
    .with_responses(&index, 10)
    .deliver_timed()?;
eprintln!("ledger {:?} of {:?}", times.ledger, times.total());
```

## How the passes were compared

The first measurements ran one pass after another while builds and tests
were running. They could not separate the change from the load. This run
used four processes with cloned databases. A coordinator let one process
at a time answer one question, so background load fell on every pass.
Each process answered it six times, twice with each of three readers.
Four rounds covered 623 questions, for 59,808 deliveries in total.

- `before` reads the full direct prefix, then the reviewed ranking.
- `after` reads one direct hit, then the selected sources in one query.
- `worker` is `after` with passive checkpoints on a second connection,
  requested about every 512 delivered sources.
- `noauto` is `after` with automatic checkpoints off. It is a diagnostic.
  Its WAL grows without limit.

## Ledger writes

| Collection | Pass | Median ms | p95 ms | p99 ms | Over 50 ms | During a checkpoint |
|---|---|---:|---:|---:|---:|---:|
| scifact | before | 2.10 | 17.76 | 40.28 | 44 | 26 |
| scifact | after | 2.17 | 17.38 | 39.62 | 47 | 31 |
| scifact | worker | 2.14 | 12.62 | 29.92 | 33 | 10 |
| scifact | noauto | 2.29 | 13.05 | 30.95 | 29 | 0 |
| nfcorpus | before | 2.51 | 23.88 | 56.76 | 105 | 80 |
| nfcorpus | after | 2.54 | 24.03 | 54.44 | 90 | 69 |
| nfcorpus | worker | 2.65 | 18.07 | 52.71 | 83 | 48 |
| nfcorpus | noauto | 2.68 | 16.02 | 36.40 | 43 | 0 |

A delivery of about 98 sources adds a median of 134 pages to the WAL. SQLite
checkpoints at 1,000 pages by default, so about one delivery in eight
pays for a checkpoint inside its own commit. Turning checkpoints off
lowered p95 ledger time and slowed reads, which then have a longer WAL to
search. It left 72 writes over 50 ms, including one of 2.4 seconds, so
checkpoints are not the only cause. The machine was busy with unrelated
disk work.

## Paired differences

Positive values are time saved. `read_change` compares `after` with
`before` on Passage questions. The others compare with `after` on all
questions. Intervals use 10,000 draws grouped by positive source set.

| Collection | Comparison | Mean saved ms | 95% interval ms |
|---|---|---:|---:|
| scifact | read_change_evidence | 0.367 | 0.206 to 0.534 |
| scifact | read_change_ledger | -0.231 | -0.634 to 0.069 |
| scifact | worker_ledger | 0.945 | 0.478 to 1.552 |
| scifact | worker_evidence | -0.219 | -0.399 to -0.047 |
| scifact | worker_elapsed | 0.705 | 0.206 to 1.342 |
| scifact | noauto_ledger | 1.062 | 0.609 to 1.674 |
| scifact | noauto_evidence | -0.647 | -0.841 to -0.456 |
| nfcorpus | read_change_evidence | 0.979 | 0.817 to 1.151 |
| nfcorpus | read_change_ledger | -0.214 | -1.323 to 0.681 |
| nfcorpus | worker_ledger | 0.841 | -0.129 to 2.011 |
| nfcorpus | worker_evidence | -0.174 | -0.322 to -0.038 |
| nfcorpus | worker_elapsed | 0.662 | -0.374 to 1.866 |
| nfcorpus | noauto_ledger | 1.139 | -0.096 to 2.481 |
| nfcorpus | noauto_evidence | -0.751 | -0.910 to -0.600 |

**The read change stays.** Its evidence saving is above zero in both
collections. It does not change ledger time.

**The worker does not.** The rule required a ledger saving above zero in
both collections. SciFact met it. The NFCorpus interval includes zero.
It did lower p95 ledger time by 27% on SciFact and 25% on NFCorpus, and
writes over 50 ms fell from 137 to 116, but the longest still took 1.7
seconds. That is too little for a new thread, a second connection and
three public API items.

## Whole deliveries

| Collection | Pass | Evidence median ms | Evidence p95 ms | Delivery median ms | Delivery p95 ms | Longest delivery ms |
|---|---|---:|---:|---:|---:|---:|
| scifact | before | 4.88 | 16.16 | 8.12 | 30.94 | 482 |
| scifact | after | 4.59 | 15.28 | 7.89 | 30.35 | 1460 |
| scifact | worker | 4.72 | 15.92 | 7.85 | 26.00 | 925 |
| scifact | noauto | 5.14 | 17.26 | 8.40 | 27.78 | 336 |
| nfcorpus | before | 4.12 | 18.25 | 7.74 | 41.11 | 1526 |
| nfcorpus | after | 3.48 | 16.74 | 7.13 | 38.64 | 3143 |
| nfcorpus | worker | 3.53 | 16.52 | 7.13 | 35.18 | 1725 |
| nfcorpus | noauto | 4.06 | 18.39 | 7.61 | 32.38 | 2476 |

Absolute times are higher than in earlier reports because the machine was
busier. Compare passes within this table only.

## What to try next

Checkpoint frequency follows the number of pages each delivery changes,
about 1.4 per source here. Two candidates are the secondary indexes on
`turn_members`, where sources from one delivery are far apart, and the
trigger that runs for each inserted member. Reducing either may cut WAL
volume and checkpoints together, with no background thread. Both are
measured in the next section.

## Where a delivery's pages go

**17 December 2026.** The brain held about 57,000 conversation messages
and 8,888 earlier turns. Each page a delivery added to the WAL was traced
to the table or index that owns it, with checkpoints held off, over 150
turns that each delivered 39 sources:

| Table or index | Pages per delivery |
|---|---:|
| `idx_turn_members_memory_time` | 47.0 |
| `turn_members` primary key | 5.8 |
| `turn_members` rows | 4.0 |
| `idx_turn_members_outcome` | 3.1 |
| `turn_events`, its key and two indexes | 5.5 |
| Database header | 1.0 |
| Total | 66.4 |

The memory-time index costs about one page per source, because the sources
of one delivery are far apart in it. `forget` needs it to find a memory's
ledger rows, so it stays. The outcome index served no query, and each
reported outcome moved a member within it, which added 7.1 pages to a
delivery whose outcomes were reported. It is now dropped. On a compacted
copy, a delivery with outcomes adds 85 pages instead of 92. The trigger on
each inserted member writes nothing at delivery, because it acts only on a
`used` outcome.

Operations that ran a checkpoint took longer than quiet ones. At this size,
with a warm cache, that extra time was 59% of all save time, almost all of
it in `recognition.db`, and 35% of the time for deliveries with outcomes.
A save adds 113 pages to `recognition.db`, nearly every one distinct: one
for each new feature pair or band. A longer interval there only trades one
stall for another. At 8,000 pages, p95 save time fell from about 30 ms to
5 ms, and p99 rose from about 40 ms to between 130 and 200 ms. In
`memory.db` pages repeat, so at 8,000 pages a checkpoint copies 35% fewer
pages per delivery, and the runs wrote 32% fewer bytes. Wall times could
not settle it, because the machine's load average was between 40 and 58.
A longer interval would also widen the window in which a power failure can
undo recent commits, including a `forget`. The interval is unchanged.

**18 December 2026.** A quiet-machine rerun (load average 7.4–11.9, 3 alternating
rounds of 400 operations on warmed copies of the 57,000-message brain) settled
the `wal_autocheckpoint` question against the preregistered bar (mean wall time
at least 10% lower in every round, quiet median not >5% worse, p99 not >25%
worse):

| Operation | Setting | Mean ms | Quiet median ms | p99 ms | Written KB/op | Result |
|---|---|---:|---:|---:|---:|---|
| `turnfb` | `memory.db = 1000` (default) | 4.33 | 3.23 | 15.66 | 1,108.2 | baseline |
| `turnfb` | `memory.db = 4000` | 4.21 | 3.39 | 31.54 | 893.1 | FAIL (−2.7% mean, +101.4% p99) |
| `turnfb` | `memory.db = 8000` | 4.52 | 3.21 | 6.49 | 751.6 | FAIL (+4.5% mean, 761.7 ms R3 stall) |
| `save` | `recognition.db = 1000` (default) | 4.84 | 0.84 | 36.89 | 2,295.2 | baseline |
| `save` | `recognition.db = 4000` | 3.82 | 0.87 | 87.83 | 2,166.6 | FAIL (+138.1% p99, not lower in R1) |

All three candidates missed the bar. Both `memory.db` and `recognition.db`
keep SQLite's default `wal_autocheckpoint = 1000`.

## Verification

The checker compares all 5,883,456 delivered positions with the saved
rankings and checks visit order, reuse counts, stage totals and the WAL
counters for each delivery. The [offline test](../scripts/test_turn_timing.py)
rebuilds these tables from the archive.

The measured builds add a [harness patch](assets/turn-timing-harness.patch)
for the worker, the WAL counters and the turn-taking. `before` also applies
the [old read path](assets/turn-timing-old-read.patch). Build the two in
separate target directories: with a shared one, Cargo reused the first
build and both binaries were the same. The runner now rejects that.

```sh
python3 -B scripts/test_turn_timing.py
# With both patched builds in bin/old and bin/new:
python3 -B scripts/turn_lockstep.py --data bench-output \
  --old bin/old --new bin/new --out runs
python3 -B scripts/turn_timing.py --data bench-output --runs runs \
  --assets docs/assets --out report
```
