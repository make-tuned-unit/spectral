# What could the agent have recognized at the time?

[Replay plan](internal/RECOGNITION_CLOCK_PROTOCOL.md) ·
[Results by conversation](recognition-clock.json) ·
[Result hashes and timings](assets/recognition-clock.zip) ·
[Integration tests](../crates/spectral/tests/recognition_context.rs)

On 15 December 2026 we replayed **5,882 messages in 272 sessions** from
the ten [LoCoMo conversations](EVIDENCE.md). Every recognition result
matched a separate brain that contained only earlier sessions. The match
includes confidence, novelty, competing traces, feature evidence and the
verdict. This checks whether the agent could have made the same decision
with only the memories available to it at the time.

## The failure and the fix

Consider an agent that just saved a message about a tram arriving at the
depot. It now wants to know whether it saw that report on an earlier trip.
The copy it just wrote could win the fingerprint comparison or turn an
unambiguous earlier match into a tie. In the latter case the agent could
also lose the connection to a transfer ticket it used on two previous turns.

The old situation path restricted fingerprint scoring by visibility.
It applied the session and clock when reading episode history. Those two
steps could disagree. The new path checks the observation date of each
current version and removes active-session copies **before** computing
feature rarity, evidence, margins and verdicts. This applies to
`recognize_situation`, `turn`, `turn_in_situation` and
`prepare_turn(...).deliver()`.

Pass a stable session ID in `RecognitionContext` and associate saved
observations with the session using `RememberOpts::session_id`. The reader
also accepts a matching episode ID. A memory needs a known observation
time strictly earlier than `context.now`. An edit cannot borrow the
original key's creation date. Without a session ID the reader can enforce
the time cutoff alone. `recognize_scoped` remains available for inspecting
the complete visible index.

The cache reuses the ordinary visibility view when every record predates
the request. For a historical read it keeps one additional view, valid
while visibility, versions and the clock interval still match. A temporary
mask removes active-session records from either view without copying the
feature lists. Incomplete fingerprint coverage of an eligible
record fails the read. A missing future enrollment cannot block a historical
read. The cutoff describes when a statement was observed. It cannot recover
forgotten versions or establish whether the statement was true at that time.

Sequence recognition also has a limit of 64 candidate episodes per cue.
An overfull cue gets a second pass over at most 2,048 matching rows plus
one overflow check. It excludes future, undated and active-session matches
before counting distinct candidate episodes again. If either limit is
still exceeded, the reader skips that cue. It requires at least two complete
cue lists and checks the full visible timeline before identifying a run.
In the regression test, 67 future runs and 66 active-session runs no longer
hide an earlier match. A second eligible match still prevents a unique
identification.

## How we tested it

The [reader](../crates/spectral/examples/recognition_replay.rs) builds two
new brains for each conversation. One starts with the entire conversation.
The other starts empty and grows only after a session has been checked.
The reader compares the first brain's actual turn against the second
brain's unrestricted visible index. It also scores the complete first
index without any session or time restriction as a contamination control.

| Comparison with physically earlier sessions | Same verdict | Same full result |
|---|---:|---:|
| Turn with the session ID and clock | 5,882 | 5,882 |
| Complete visible index including the new messages | 43 | 1 |

The unrestricted control includes the input itself by construction. These
are agreement counts. They cannot establish semantic accuracy, paraphrase
quality or a competitive LoCoMo question-answering score. The corpus was
already known. The replay uses message text alone, assigns nanosecond
offsets in transcript order and treats session times as a common clock.

The indexed episode comparisons also matched a full earlier-session scan
in all 480 eligible windows. Only five had any previous exact final cue.
The [synthetic lookup](../crates/spectral/examples/episode_lookup.rs)
checks a more demanding case with five relevant episodes, including a
loop with conflicting outcomes, an unfinished episode and an older record
with no hash. Separate tests exercise linked feedback, citations, edits,
session changes, clock reversal and incomplete fingerprint indexes.

## Time to retrieve a prior episode

The old query inspected every message for the final cue. The new query
uses the existing content hash index, checks candidate bytes and also
reads legacy rows with a null hash. It loads every visible step of each
matching episode before computing votes. This assumes populated hashes
are maintained by Spectral's write path. Legacy rows without hashes and
very common cues can reduce the benefit.

| Unrelated records | Old median | New median | Old p95 | New p95 |
|---:|---:|---:|---:|---:|
| 0 | 12.50 µs | 12.94 µs | 13.17 µs | 16.73 µs |
| 1,000 | 36.38 µs | 13.54 µs | 41.21 µs | 15.19 µs |
| 25,000 | 670.07 µs | 13.21 µs | 1,502.36 µs | 16.40 µs |

The smallest fixture regressed by 0.44 microseconds at the median. The
25,000-record lookup improved 98.0%. The agent still has to recognize
observations, retrieve documents, inspect links and record the delivery.

### Effect on a complete turn

With 2,000 extra records the [combined agent turn](AGENT_TURN.md) improved
in three of four paired runs. Its median fell **14.5%** and its p95 fell
from 1.529 to 1.223 ms. The small fixture was 2.0% slower. Both builds
used the same document index, source budget and feedback rules.

| Turn configuration | Old median with 2,000 extra records | New median with 2,000 extra records |
|---|---:|---:|
| Direct document search | 0.2995 ms | 0.2900 ms |
| With observations | 0.3310 ms | 0.3685 ms |
| Observations and reviews | 0.4380 ms | 0.4945 ms |
| Reviews and history | 0.7825 ms | 0.6890 ms |
| Reviews and graph | 0.4870 ms | 0.5445 ms |
| Reviews and dialogue | 0.5010 ms | 0.5355 ms |
| All options | 0.8705 ms | 0.7440 ms |

The additional scope checks have a cost. Most variants that process
observations without loading episode history slowed down. The full turn
benefited from faster history lookup. The measurements include scheduling
noise, storage costs and interactions between stages. They cannot tell us
how much of the change came from each operation.

These local Apple M4 measurements use the median of four run medians
and the median of four run p95 values. We alternated build order, discarded
eight warm-ups, used 200 samples per lookup and 100 per turn variant.
The lookup times only the episode query and comparison. The full turn
comparison includes the recognition fix. The machine was shared. The
registry was unreachable, so the builds used the nine cached core crates
with default features disabled. The archive includes all four runs for
each build. The following commands time the current version.

```sh
export CARGO_PROFILE_RELEASE_OPT_LEVEL=2
export CARGO_PROFILE_RELEASE_LTO=false
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
for n in 0 1000 25000; do
  cargo run --release --locked --no-default-features -p spectral --example episode_lookup -- "$n" 200
done
cargo run --release --locked --no-default-features -p spectral --example agent_turn -- --stages 2000 100
```

## Session recognition on 16 December 2026

[Paired samples and baseline patch](assets/session-recognition.zip) ·
[Fixture](../crates/spectral/examples/session_recognition.rs) ·
[Comparison driver](../scripts/compare_session_recognition.py)

A live session can contain a copy of an earlier observation. The agent
should recognize the earlier encounter without counting the live copy
as independent evidence. Spectral now resolves the session's exclusions
once for a batch and applies them directly to the shared feature lists.
All observations read the same SQLite snapshot. An excluded record gets
no vote, cannot take a place in a tie and cannot affect feature rarity.
The same rule applies when two labels collide.

Each session change still starts with fresh links. A local write during
the request triggers a second membership check. A changed content revision,
a commit from another handle or uncertain membership invalidates the
result. The [regression test](../crates/spectral-graph/src/brain/encounter.rs)
inserts a session association between scoring and delivery without changing
the winning text.

### What changed in the timings

With 4,096 records and 16 observations, rotating between eight sessions
took **3.47 ms** at the median, down from **5.67 ms**. The new reader was
faster in 111 of 128 paired rounds. Across both sizes, medians fell in 20
of 24 cases. Four rose, including three cases with no session records to
exclude. Tail latency also rose in some cases. Treat small differences on
this shared host cautiously.

Each entry gives the median and p95 in microseconds. The last column
counts rounds in which the new reader finished the same case faster.

| Records | Observations | Session | Earlier median / p95 | Current median / p95 | Faster rounds |
|---:|---:|---|---:|---:|---:|
| 1024 | 1 | empty | 117.8 / 293.8 | 104.3 / 287.5 | 157/256 |
| 1024 | 1 | fixed | 259.3 / 548.0 | 199.0 / 446.1 | 212/256 |
| 1024 | 1 | rotating | 242.1 / 568.5 | 162.5 / 399.0 | 218/256 |
| 1024 | 1 | historical | 211.0 / 464.3 | 158.8 / 356.9 | 211/256 |
| 1024 | 3 | empty | 400.0 / 964.0 | 460.1 / 947.1 | 132/256 |
| 1024 | 3 | fixed | 443.6 / 1612.6 | 445.1 / 932.0 | 179/256 |
| 1024 | 3 | rotating | 589.4 / 1576.8 | 456.0 / 1091.1 | 186/256 |
| 1024 | 3 | historical | 461.2 / 1323.0 | 410.6 / 875.7 | 178/256 |
| 1024 | 16 | empty | 1657.6 / 2964.2 | 1772.5 / 3668.3 | 137/256 |
| 1024 | 16 | fixed | 2048.7 / 3741.0 | 1717.3 / 4501.0 | 165/256 |
| 1024 | 16 | rotating | 2171.1 / 3589.2 | 1783.3 / 3341.9 | 177/256 |
| 1024 | 16 | historical | 1914.7 / 3322.6 | 1599.4 / 3572.5 | 176/256 |
| 4096 | 1 | empty | 183.7 / 581.7 | 236.5 / 502.1 | 68/128 |
| 4096 | 1 | fixed | 981.6 / 1874.7 | 754.5 / 1464.0 | 90/128 |
| 4096 | 1 | rotating | 737.9 / 1701.8 | 513.7 / 1506.4 | 89/128 |
| 4096 | 1 | historical | 691.8 / 1838.2 | 387.4 / 1660.3 | 97/128 |
| 4096 | 3 | empty | 1472.6 / 4358.3 | 1420.0 / 2665.7 | 65/128 |
| 4096 | 3 | fixed | 2095.5 / 5572.9 | 1333.5 / 2500.6 | 113/128 |
| 4096 | 3 | rotating | 2172.4 / 5034.0 | 1667.3 / 2714.7 | 98/128 |
| 4096 | 3 | historical | 1675.8 / 4121.4 | 1256.4 / 2086.5 | 100/128 |
| 4096 | 16 | empty | 3060.2 / 5249.6 | 2796.9 / 3966.5 | 73/128 |
| 4096 | 16 | fixed | 5433.3 / 7337.5 | 2860.6 / 4439.3 | 121/128 |
| 4096 | 16 | rotating | 5667.1 / 8140.2 | 3467.8 / 5425.3 | 111/128 |
| 4096 | 16 | historical | 4222.7 / 5944.5 | 2481.6 / 5305.4 | 108/128 |

The empty case uses a session with no associated records. The fixed case excludes
the same group every time. The rotating case cycles through eight groups.
The historical case also rotates and sets the clock exactly at the later
half of the observations, so only the earlier half can contribute. Even
groups use episode IDs and odd groups use explicit session links.

The fixture times `Brain::recognize_situation` with a history limit of zero.
It checks each result against the general fingerprint scorer with an
independently selected set of eligible IDs. This includes evidence and
verdicts for all **30,720 timed observations per version in each run**,
plus warmup. No retrieval events were recorded. This synthetic test measures
recognition latency. It gives no estimate of answer accuracy or full agent turn latency.

### Reverse-order check

We repeated the comparison with 4,096 records first and reversed the batch
order at each size. Medians fell in 23 of 24 cases. Only the empty case
with three observations at 1,024 records slowed down in both runs.
It rose from 671.3 to 682.7 µs in the repeat, with each implementation
faster in 128 of the 256 rounds. There is little evidence of a consistent
benefit when the session has no matching records.

In the repeat, the rotating case at 4,096 records and 16 observations
went from 6.63 to 3.61 ms. That is a 45.5% reduction, compared with 38.8%
in the first run. The p95 fell in 21 of 24 cases in the first run and 22
in the repeat. The archive contains all raw measurements, including the
slower cases. Each cell below shows the earlier and current repeat
medians in microseconds.

| Records | Observations | Empty | Fixed | Rotating | Historical |
|---:|---:|---:|---:|---:|---:|
| 1024 | 1 | 178.3 → 178.2 | 408.7 → 317.2 | 333.9 → 267.3 | 346.5 → 271.5 |
| 1024 | 3 | 671.3 → 682.7 | 777.1 → 627.5 | 830.5 → 715.0 | 764.6 → 659.3 |
| 1024 | 16 | 2054.3 → 1939.5 | 2477.5 → 1914.6 | 2524.4 → 2028.1 | 2163.1 → 1750.8 |
| 4096 | 1 | 265.7 → 245.8 | 1191.7 → 830.2 | 755.2 → 570.2 | 703.8 → 424.1 |
| 4096 | 3 | 1444.0 → 1373.6 | 1953.8 → 1260.5 | 2128.4 → 1637.9 | 1647.1 → 1100.8 |
| 4096 | 16 | 3192.2 → 3190.5 | 5821.2 → 3220.0 | 6627.5 → 3613.5 | 4999.3 → 2684.7 |

### Repeat the paired run

We used an Apple M4, Rust 1.97.1 and the release overrides below. The
registry was unreachable. We used the same nine cached core crates for
both builds, omitting the external benchmark crates, Criterion and optional
FastEmbed. The archive includes a reverse patch for the earlier engine,
source hashes for the repeat and the raw samples from both runs.
The first fixture is included as `first-session-recognition.rs`. The repeat
used equivalent `is_multiple_of` checks for fixture setup. Both builds
in each comparison used identical examples and the same driver.
Use `git apply restore-earlier.patch` in a separate copy of the measured
sources. Keep the same example and driver in both copies.

```sh
export CARGO_PROFILE_RELEASE_OPT_LEVEL=2
export CARGO_PROFILE_RELEASE_LTO=false
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
# In each source directory, build this example.
cargo build --release --locked --no-default-features -p spectral --example session_recognition
# From the new copy, point BEFORE at the earlier executable.
AFTER=target/release/examples/session_recognition
python3 -B scripts/compare_session_recognition.py "$BEFORE" "$AFTER" \
  --records 1024 --samples 256 --output small.json
python3 -B scripts/compare_session_recognition.py "$BEFORE" "$AFTER" \
  --records 4096 --samples 128 --observations 16 3 1 --output large.json
```

Each process builds its own temporary brain and checks 16 warmup rounds.
The two processes then take turns running a round of all four cases.
The driver reverses the starting order across eight-session cycles. The
fixture rotates the case order within each round. Timing excludes fixture
construction, process coordination and reference checks. The median
uses the upper middle sample and p95 uses the nearest rank.

## Reproduce the comparison

Run the archive checks offline with Python 3.10 or newer. The
[scorer](../scripts/recognition_clock.py) checks counts and compares
per-message hashes. The archive omits the original conversations.

```sh
python3 -B scripts/test_recognition_clock.py
```

For a fresh replay use the same pinned input as the retrieval experiment.
Skip the download when it is already present. Use an unused rows path for
each fresh run. The reader creates temporary databases and needs no model.

```sh
mkdir -p bench-output/recognition
curl -fLsS https://raw.githubusercontent.com/snap-research/locomo/3eb6f2c585f5e1699204e3c3bdf7adc5c28cb376/data/locomo10.json -o bench-output/locomo10.json
cargo build --release --locked --no-default-features -p spectral --example recognition_replay
python3 -B scripts/recognition_clock.py --corpus bench-output/locomo10.json \
  --reader target/release/examples/recognition_replay \
  --rows bench-output/recognition/replay.jsonl --output bench-output/recognition/result.json
cmp docs/recognition-clock.json bench-output/recognition/result.json
```

If platforms produce different floating-point serializations, inspect
the paired counts and individual hashes before drawing conclusions.
