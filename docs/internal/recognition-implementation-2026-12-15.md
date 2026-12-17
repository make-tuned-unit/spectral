# Recognizing an episode and surfacing related memories

This follows the [December 15 review](recognition-review-2026-12-15.md).
The agent can now ask what happened next in one specific past episode and
which other records it repeatedly used alongside a memory. Each answer
includes the underlying records so the agent can check the details.

## Using the evidence

1. Keep observations from one session in order. Clear the window when the
   task or session changes. Include independently encountered events only.
   Feeding retrieved memories back as observations can manufacture a replay.
2. Before saving the current run, pass its session ID with
   `RecognitionContext::with_session`. For a read-only lookup use
   [`Brain::recognize_situation`](../../README.md#connect-incomplete-clues).
   Use `recognize_sequence` for consecutive history alone.
   To combine this with recall, use `TurnRequest::with_observations` and
   `with_context`. A query alone leaves recognition idle.
3. Read `sequence.matched` for the supporting observations and
   `sequence.following` for the later records. A turn returns up to three
   follow-ups. A subsequent event establishes chronology. Check whether it
   actually worked before using it as advice.
4. If `completion` is present, insert `missing` before the zero-based
   `before_observation` position in `matched` to reconstruct the earlier
   run. Keep the actual input window unchanged. Inspect `connections`
   for evidence shared by several observations.
5. Check `used_together` for up to three connections to the last step or,
   without an alignment, to the last observation if it identified a memory.
   Each item gives the anchor ID, full companion record and count of
   qualifying turns. A single `encounter` also surfaces these connections
   when its source is unambiguous, subject to the requested follow-up limit.
6. Report `Used` for delivered hits the agent actually used. The turn
   receipt covers ranked hits. Seeing a continuation or a connected memory
   does not credit it. The adjacent Permagent integration inspected for the
   review still sends a query alone. It needs to supply observations and read
   these fields to expose this behavior to its users.

### How a situation qualifies

The [ordered lookup](../../crates/spectral-ingest/src/sqlite_store/encounter.rs)
uses the primary SQLite database. It accepts 3–16 nonempty observations
including at least three distinct steps. It checks the original bytes and
requires a unique consecutive window among visible records. One observation
may differ in ASCII case or whitespace.
`variant` records its zero-based position. Paraphrases need separate evidence.

The lookup uses indexed hashes to find episodes containing each step. If
“Left home” occurs in more than 64 episodes, it can still use the ferry trip
and music school visit that followed. It needs complete lists for at least
two steps, since a qualifying episode must appear in all but at most one
list. It discards truncated lists and tries later steps when necessary.
The [encounter tests](../../crates/spectral/tests/encounter.rs) cover this
case and a competing trip with a small formatting difference.

For each candidate, the scan keeps only IDs, observation times and hashes.
It loads full records for plausible matches and fetches the requested
follow-ups only after finding a unique match in the same SQLite snapshot.

The lookup skips the active session and episodes with unknown or future
times relative to the supplied clock. Tied times in or at the boundaries of
a window disqualify that alignment. A second alignment or exceeding 64
candidate episodes or 2,048 inspected visible rows yields no match. For
historical imports supply event times and explicit episode IDs. Repeated
occurrences need distinct keys.

### A gap between observations

The [situation lookup](../../crates/spectral-graph/src/brain/encounter.rs)
combines three kinds of evidence. Text fingerprints identify individual
records. Relative positions align observations to an episode. Repeated use
connects records across episodes. Each has its own test for acceptance.

In the Shazam-style fingerprint analogy, a recording can start partway
through a track. Here a run can start anywhere in a visible episode. For
an uninterrupted run the difference between stored position and input
position stays constant. One unobserved historical step increases that
difference by one for the remaining observations. The matcher intersects
the possible splits from both ends, then verifies every observed byte.
Only an internal split is eligible. Neither an extra live observation nor
a paraphrase qualifies. Two valid splits in the same episode are ambiguous.

The scan prioritizes consecutive evidence, including a single formatting
variant. Competing consecutive matches suppress both results. Without a
consecutive match, one unique internal split can yield a completion. Both
checks share the same read transaction, visibility and search budget.
The skipped record and follow-ups load only after uniqueness is established.
This lookup uses the scoped recognition index for individual verdicts.
The original primary-only `recognize_sequence` remains available during
index repair.

### How a connection qualifies

In the [turn tests](../../crates/spectral/tests/turn_ledger.rs), the ferry
schedule and a veterinary appointment share no search terms. After two
turns using both, the schedule surfaces the appointment. A retried commit
adds nothing. Changing the appointment removes the old connection.

The lookup examines the latest 128 qualifying committed uses of the anchor.
It applies the inclusive cutoff before taking those 128 turns. The
[clock regression test](../../crates/spectral-ingest/tests/connection_clock.rs)
places 130 commits in one millisecond. Only the first two qualify at the
second commit, even though SQLite rounds all 130 to the same millisecond.
The lookup converts whole seconds to UTC and compares the fractional part
at nanosecond precision.

Both current content hashes must match the delivered versions, both outcomes
must be `Used`, and both records and the turn must be visible to the caller.
Voided turns and identical copies of the anchor contribute nothing.
A first feedback commit checks the version of every hit marked `Used`.
If a hit has changed or its version cannot be verified, the entire commit
rolls back. The caller can resubmit feedback for the remaining verified
hits. Replaying an already committed outcome stays idempotent.
Method-filtered pair rebuilds also exclude pairs merely saved together.
An unfiltered co-retrieval graph can still contain shared-session pairs.

For windows of 2–16 observations, each aligned input record can anchor a
route. Without an alignment, only independent `Recognized` verdicts qualify.
A repeated cue, a formatting variant or an identical content hash gets
one vote. A historical gap, continuation or returned neighbor gets none.
The supplied active session is excluded from both kinds of use evidence.

The reader looks for shared neighbors before applying any per-cue display
limit. At least two distinct cues must each have two qualifying uses with
the same neighbor. Each `via` entry identifies the observation and anchor
and counts distinct turns for that pair. A joint turn can support multiple
pairs, so summing routes overcounts turns. The reader ranks by the number
of routes, then by the weakest pair count, then by memory ID. It returns
at most three connections. More than 4,096 pair rows across the window
suppresses the shared list. Each direct list has its own limit.

The [situation example](../../crates/spectral/examples/situation.rs) follows
two trips. The first two observed records independently support the same
packing note. The clinic at the end has no recorded co-use with it. In
the [integration test](../../crates/spectral/tests/encounter.rs), the note
stays out when only one observed cue and the missing check-in support it.
Introducing a second viable trip withdraws the ambiguous routes.

### Cost of looking up connections

Run `cargo run --release -p spectral --example situation -- --time` to
time 1,000 warm read-only lookups. Each lookup scores three ambiguous
observations, reconstructs one step, loads one follow-up and finds the
packing note through two prior records. On the temporary fixture of 11
memories and four committed turns, three consecutive runs gave medians
of 0.51–0.55 ms and p95 of 2.37–2.92 ms. This is a small local example.
It excludes writes, opening the brain and the first lookup.

The ledger lookup starts at the memory ID and follows the occurrence IDs
of qualifying turns. The SQLite expression `+t.outcome='used'` keeps
the outcome comparison as a filter. Without that constraint SQLite can
choose the outcome index twice and scan unrelated uses for each turn.
The query plan test runs on a newly initialized database.

In a separate in-memory SQLite 3.50.2 check, 5,000 turns each used six
successive IDs cycling through 1,000 memories. For one anchor the two
queries returned the same 150 rows. Across two sets of 11 executions
without `ANALYZE`, the original query plan took 165–259 ms at the median
and the indexed plan took 0.15–0.26 ms. With statistics, both plans
already used the intended indexes and all medians were below 0.5 ms.
This comparison isolates the pair query. Its speedup does not apply to
the entire agent turn. The local release build used optimization level 2,
16 codegen units and disabled LTO.

### Frequent connections and feedback writes

The [connection replay](../../crates/spectral-graph/examples/connection_latency.rs)
creates a temporary database. Run it with
`cargo run --release -p spectral-graph --example connection_latency -- 10000 40`.
Three of the four memories used in each turn recur throughout the history.
The fourth rotates among 64 memories. Every eighth turn belongs to the live
session and every fifth turn has private scope. A public reader asks for the
top three neighbors of one memory and for connections shared by two memories.
The cutoff moves by 71 µs between probes. The replay checks the leading
records and counts, then hashes the full evidence outside the timed calls.

The old lookup computed UTC times for all uses of each anchor and sorted
them before selecting up to 128. The new index orders times within each
memory. SQLite seeks to the cutoff, scans backwards and checks scope,
session and current versions before counting a turn toward the limit.
Many rejected turns or a large group of equal timestamps can still require
extra work. On feedback, the receipt query uses the occurrence key to read
one turn's members. Prepared statements are reused across reported outcomes.

The following ranges cover two local runs per version in opposite orders
with 10,000 turns. Each run used four warmups and 40 samples per operation.
The release builds used optimization level 2, 16 codegen units and no LTO.
The read digests matched across both versions at 32, 1,000 and 10,000 turns.

| Operation | Earlier median | Indexed median | Indexed p95 |
| --- | ---: | ---: | ---: |
| Direct connections | 16.88–18.69 ms | 0.375–0.450 ms | 0.416–0.837 ms |
| Shared connections | 33.66–37.29 ms | 0.638–0.708 ms | 0.661–1.043 ms |
| Deliver 12 memories | 0.184–0.199 ms | 0.167–0.182 ms | 0.223–0.252 ms |
| Commit three used and nine ignored | 5.09–5.28 ms | 0.156–0.160 ms | 0.235–0.298 ms |

The last two rows use the public store methods. Building the fixture is
more expensive. Inserting four already-used members per turn via raw SQL
and setting the commit time in one bulk transaction took 0.20–0.23 s
before and 1.29–1.38 s with the index. Live SQLite pages grew from
26,644,480 to 28,966,912 bytes, about 8.7%. This excludes the WAL.
The first writable open of an existing file backfills versioned uses
and builds the index. Read-only access to an older file still computes
the exact time during the query.

Machine load matters. In a separate pair of runs under heavy contention,
shared lookup medians ranged from 141 to 143 ms before and 1.34 to 1.52 ms
after. All these timings describe individual operations on a synthetic
history. They exclude opening a brain and the rest of an agent turn.

### When to withhold a claim

- The [fingerprint scorer](../../crates/spectral-recognition/src/score.rs)
  requires the winner's own evidence and a lead over competitors. A different
  candidate can still contribute to overall familiarity.
- When the winning bytes differ, the brain checks for signs of negation,
  changed numeric values and rearranged roles. A detected conflict retains
  familiarity and records a reason while withholding fingerprint history
  and recurrence credit. These [lexical checks](../../crates/spectral-recognition/src/conflict.rs)
  can miss changes in meaning. The standalone fingerprint index lacks the
  original text needed for this check.
- Spectrogram action cues and fuzzy stream matches remain experimental.
  A shared schedule alone cannot establish a routine. Shared views filter
  candidates before ranking and omit novelty computed from an unscoped corpus.
  A similar action sequence alone never names an episode in a turn.

## Controlled replay

The [replay](../../crates/spectral-graph/examples/recognition_review.rs)
uses two routines with the same six observations and different outcomes.
Every single cue was `Familiar`. The final alert alone selected the newer
occurrence. Supplying the order recovered removal of old backup archives
in one run and a storage quota increase in the other. The ordered lookup
declined all 118 other permutations of the first five steps with the final
alert fixed.

With one of the first five steps removed, the same example checks all 120
orderings of four remaining steps plus the alert. Two are consecutive
suffixes. Eight have a single interior gap. In all eight the missing record,
position and continuation were correct. The other 110 produced neither
a consecutive match nor a completion. These are synthetic controls with
exact observed text.

Both fuzzy trackers selected the intended routine by cue four in the two
reference replays. Across the 118 controls the content tracker selected
a routine at some point in 14 cases, down from 38. With cross-project
Spectrogram actions the count fell from 66 to 10. On the other orders each
tracker made two early next-step predictions and both were wrong. These controls
test one constructed pair of routines. They cannot estimate accuracy on
someone's life history.

### Repeated clues and competing alignments

The [exhaustive replay test](../../crates/spectral-ingest/tests/sequence_replay.rs)
tries all 1,344 strings of three to five observations drawn from four cues.
The three histories include repeated steps and shared prefixes. A reference
search compares every consecutive window, then tries removing each interior
record if there was no consecutive match. Two ways to remove a repeated
step count as two alignments. The test repeats with half the content hashes
missing. Across all 2,688 cases the indexed search agreed on the observed
record IDs, the recovered record and position, the next two records, or
the decision to abstain.

### Ambient paths with a common opening

The [stream tracker](../../crates/spectral-recognition/src/stream.rs) can
keep a hypothesis alive through a brief interruption. Only a fresh cue
match can start, renew or transfer a lock. Three consecutive misses end
a lock at the default setting, even after a long run of matches.

The tracker retains at most 512 hypotheses by default. It discards an
entire group if equal scores straddle the limit. The strongest discarded
score still counts against the winner's lead on that cue. A later rare
cue can seed a new path. This can delay recognition when many paths
share an opening. It keeps enrollment order from settling a tie.

In a [synthetic replay](../../crates/spectral-recognition/tests/path_tracker.rs)
every routine shared four opening cues and had four distinctive cues.
At 1,000 and 10,000 routines the previous tracker missed the last-enrolled
routine. The revised tracker identified it by the end in both orders of
the paired runs. On the 10,000-routine fixture, peak additional live Rust
allocations for the opening cue fell from 649,608 to 50,704 bytes. At
1,000 routines they fell from 76,816 to 50,704 bytes. A counting allocator
measured the increase during one call to `observe`, excluding catalog
storage. These results describe a common cue in a constructed catalog.
They do not measure recognition accuracy on personal activity.

### Session topics and timing

The [centroid replay](../../crates/spectral-recognition/examples/centroid_latency.rs)
uses eight cues per session. Run it with
`cargo run --release -p spectral-recognition --example centroid_latency -- 10000 160`.
The session tracker maintains a list of routine IDs for each topic and
accumulates weighted overlap as new topics arrive. Topics unknown to the
catalog still dilute the score. Routines with no overlap can still affect
the winner's margin. The top two candidates from each day and hour group
suffice for these timing-only scores because all members of a group tie.

The tracker keeps the routine lists in memory alongside the enrolled
centroids. The first decision after a batch of enrollments recomputes the
rarity weights and replays the active session's topics. The remaining
decisions use the updated totals. An unchanged clock and topic set can
reuse the current decision until enrollment or a session boundary.
The [reference test](../../crates/spectral-recognition/tests/centroid_tracker.rs)
recomputed and sorted the full catalog on 1,024 cues. It checked each
lock, transition and emitted score, including mid-session enrollment.
Both the index and the reference sum catalog weights in topic order and
session weights in first-seen order. Earlier hash-set iteration could
vary the last bits of a score between runs.

On 10,000 routines, a separate counting allocator measured 3,416,978
live bytes above baseline after enrollment and the first decision with
the full scan. The first index held 6,509,434 bytes. Keeping the sole ID
of a unique topic inline reduced that to 5,229,434 bytes and removed
39,853 allocation calls during setup. These counts include the enrolled
catalog and exclude allocator overhead. They measure requested Rust heap
space, which differs from process memory. The fixture has four unique
topics per routine.

For the same catalog, two runs per version in opposite orders gave the
following per-cue timings. Both implementations used the same isolated
stream driver at optimization level 2 with one codegen unit. Each workload
had eight warmup cues and 160 measured cues. The distinctive and half-catalog
cases change the time bucket to force fresh decisions on repeated topics.

| Topic reach | Full scan median | Indexed median | Indexed p95 |
| --- | ---: | ---: | ---: |
| One routine | 2,292–2,315 µs | 0.46 µs | 0.83–2.75 µs |
| About one in 128 routines | 2,467–2,538 µs | 1.96–2.00 µs | 3.00–3.04 µs |
| Half of all routines | 1,895–1,902 µs | 20.88–21.00 µs | 26.29–33.00 µs |

Enrollment through the first decision took 4.93–4.94 ms with the full
scan and 4.29–4.41 ms with the index. All four runs emitted 20 acquisitions
for distinctive topics and no other events. The replay also includes
unknown topics and repeats with unchanged timing. Their indexed medians
were near timer resolution.

## Long episodes

A separate synthetic check used a temporary SQLite database with three
observations, their continuation and 512 unrelated 8 KiB notes in the same
episode. The lookup requested one follow-up. Across three runs, peak live
Rust allocations above the warmed baseline fell from 4,438,866 bytes to
135,352 bytes. The measurement used a counting allocator around the lookup
and excludes SQLite's native allocations and the operating system's cache.
The size of the requested records still matters.

In 4,000 generated comparisons within the original candidate limits, the
earlier and revised scans agreed on all 933 matches, including the records
returned, and all 3,067 abstentions. These comparisons varied ordering,
formatting, visibility, time ties, session exclusions and missing hashes.
They check consistency with the earlier scan. They do not measure how well
the agent recognizes someone's routines.

## Scoped recognition performance

### Initial paired measurements

The [paired benchmark](../../crates/spectral-graph/examples/scoped_latency.rs)
compares the general `recognize_in` and optimized `recognize_prepared` paths
on the same read-only SQLite connection. It alternates which path runs
first, checks every serialized result for equality outside the timer and
uses a different record on successive probes. The two paths agreed on all
3,200 timed pairs across the two corpus sizes.

Each entry is the median / p95 in microseconds for 400 reads after eight
warmups. The corpora are synthetic and public. Both paths use the same
current scorer. The general path serves as the reference for this comparison.

| Observation | 2,000 general | 2,000 prepared | 10,000 general | 10,000 prepared |
|---|---:|---:|---:|---:|
| Novel | 11.1 / 15.7 | 6.5 / 9.0 | 11.7 / 15.9 | 7.0 / 10.2 |
| Distinctive | 22.2 / 27.9 | 15.8 / 19.4 | 22.7 / 28.3 | 17.5 / 23.5 |
| Shared wording | 301.6 / 513.4 | 28.6 / 65.8 | 1,418.6 / 1,454.7 | 40.6 / 47.3 |
| Shared wording, alternating scopes | 304.0 / 417.3 | 265.2 / 332.7 | 1,397.2 / 1,451.1 | 1,327.8 / 1,380.8 |

The last row alternates between two independently constructed scopes
containing the same IDs. In this initial build, each switch forced a cache
miss. At 10,000 records, the median improvement for shared wording fell
from about 35× to 5% in this case. The subsequent measurements below
cover the change to four concurrent views. Scope construction, enrollment
and model generation are outside the timer. Host load varies.

The same runs measured `Brain::recognize_scoped` separately on a warm brain.
The 10,000-record medians were 9 µs for novel observations, 19 µs for
distinctive ones and 40 µs for shared wording. A three-step sequence lookup
with a checked continuation took 34 µs at the median.

### Four visibility levels and live writes

The `--mixed` run uses 10,000 synthetic memories, evenly divided between
Public, Org, Team and Private. The visible sets range from 2,500 to 10,000
memories. Each row reports **median / p95 in microseconds** for 100
operations after eight warmups. Both builds use the default 64-peer cap.
The four read cases rotate levels on every observation. For each read,
a separate SQLite handle and independently selected IDs provided a
reference result. All 400 timed results in each build matched the complete
serialized reference, including evidence. Verification ran outside the timer.

| Operation | Previous single view | Four views and incremental updates |
|---|---:|---:|
| Distinctive wording | 6,456.4 / 10,869.7 | 33.3 / 47.9 |
| Shared wording | 8,728.3 / 14,904.2 | 106.9 / 232.9 |
| Insert | 3,820.8 / 19,023.4 | 6,301.0 / 31,036.5 |
| First read after insert | 8,361.4 / 15,438.5 | 115.4 / 238.5 |
| Edit | 57,721.6 / 78,423.9 | 10,810.7 / 26,916.3 |
| First read after edit | 5,443.4 / 9,811.1 | 79.5 / 179.7 |

The first read after an insert uses shared wording. The first read after
an edit uses distinctive wording. These are separate workloads. Times
cover local calls to `Brain`. Runs used fresh databases in succession on a
shared Mac, so disk activity and scheduling can affect the comparison.

The cost of maintaining the two endpoint indexes shows up on insertion.
Loading 10,000 individual records took 73.8 s before and 76.4 s after.
The primary database grew from 182,837,248 to 202,723,328 bytes. The
recognition database used 19,423,232 bytes in both runs. Counts use occupied
pages before the timed writes and exclude the WAL and free pages. The
endpoint indexes serve edits, deletion and neighbor queries. New writes
still generate constellation links by default.

### Paired measurements after the update

The following run repeats the eight-warmup, 400-pair test above on both
corpus sizes. It omits generation of separate graph links during setup.
The same recognition features and general scorer remain active. All 3,200
timed pairs matched, including alternating independent projections over the
same IDs. Entries give median / p95 in microseconds.

| Observation | 2,000 general | 2,000 prepared | 10,000 general | 10,000 prepared |
|---|---:|---:|---:|---:|
| Novel | 11.8 / 35.1 | 7.0 / 21.0 | 13.3 / 30.5 | 8.6 / 21.6 |
| Distinctive | 24.5 / 59.1 | 18.9 / 42.6 | 31.4 / 82.1 | 25.9 / 63.6 |
| Shared wording | 314.9 / 853.0 | 32.7 / 111.6 | 1589.2 / 3056.1 | 61.5 / 170.4 |
| Shared, alternating scopes | 316.1 / 794.3 | 33.6 / 102.7 | 1496.6 / 2167.5 | 57.8 / 102.5 |

### Graph storage and write performance

The latest change keeps the endpoint indexes and removes duplicate hall
entries. When the two halls are equal the target index already covers both.
When they differ, the partial anchor index supplies the other match. SQLite
uses `IS NOT` to cover missing legacy target labels. A separate hash index
finds candidates and the query verifies their wing. The search combines
distinct endpoint pairs before counting votes.

These measurements compare the four-view build above with the updated
ingestion path. Both use default link generation, 10,000 synthetic memories,
eight warmups and 160 timed observations per case. Each process builds a
fresh database. The second pair reverses execution order. Each entry
gives the **median / p95 in microseconds**.

| Operation | First pair, before | First pair, after | Second pair, before | Second pair, after |
|---|---:|---:|---:|---:|
| Rotating distinctive | 57.9 / 106.5 | 30.9 / 74.7 | 25.5 / 31.8 | 30.0 / 73.3 |
| Rotating shared | 131.3 / 250.8 | 76.8 / 172.7 | 46.8 / 57.2 | 68.5 / 170.8 |
| Insert | 7,809.0 / 27,501.7 | 2,124.4 / 16,848.4 | 2,468.9 / 15,834.5 | 2,035.2 / 16,209.0 |
| First read after insert | 115.8 / 257.3 | 104.6 / 223.1 | 94.2 / 148.4 | 105.2 / 215.7 |
| Edit | 13,781.5 / 63,657.9 | 4,601.2 / 21,171.4 | 9,982.0 / 32,207.7 | 6,512.8 / 27,397.4 |
| First read after edit | 80.2 / 163.6 | 70.5 / 105.5 | 80.7 / 128.8 | 79.2 / 173.8 |

Median inserts and edits were faster in both comparisons. Insert p95
improved in the first pair and rose slightly in the second. The initial
load went from 69.5 s to 62.4 s in the first pair and from 69.4 s to
76.3 s in the second. The results show no consistent improvement in
total load time or rotating reads on this shared Mac.

After these measurements, the edit query gained one further check. It
fetches the previous body only for a legacy record without a content hash.
The release build with this check matched the earlier graph digest for
all 125,920 links in a separate 2,000-memory run.

The primary database used 181,776,384 bytes, down from 202,723,328
(**10.3% less**). The recognition database used 19,423,232 bytes in
both builds. Page counts exclude the WAL and free pages. Both runs of
each build had the same 637,920 links. A streaming BLAKE3 comparison
covered each link's ID, both endpoints, wing, both halls, time bucket and
fingerprint hash in insertion order. It excluded the wall clock of insertion.
All 640 timed reads per run matched the full reference result.

### Saving long documents

The [peer benchmark](../../crates/spectral-graph/examples/peer_lookup.rs)
compares the full SQLite row reader with the new metadata reader on the same
in-memory database. A capped read asks for 65 candidates so it can exclude
the current memory and retain up to 64 others. A covering index supplies
IDs, halls and timestamps. Neither the note bodies nor their signatures
need to be loaded. Ingestion also borrows its prepared link list during
the write. The writer's page cache target is 4 MiB. The checkpoint interval,
read pool and default link cap are unchanged.

| Text per record | Full rows, median / p95 | Metadata, median / p95 |
|---|---:|---:|
| 64 bytes | 56.0 / 58.8 µs | 13.2 / 14.0 µs |
| 64 KiB | 313.3 / 378.0 µs | 13.8 / 20.8 µs |

Each case used 128 synthetic records, eight warmups and 200 measured pairs.
The two methods alternated first position and produced identical ordered
peer metadata. The larger case avoids fetching 4.06 MiB of text per
lookup. These durations cover fetching peers only.

### How the optimization preserves evidence

The [prepared lookup](../../crates/spectral-recognition/src/store/prepared.rs)
uses an ordered set of live, version-matched IDs. It reads all three
channels in one SQLite snapshot. For frequent features it caches positions
in that ordered set. The cache holds up to four projections with a combined
limit of 512 lists and 131,072 positions. Each projection has a distinct
identity even if its size matches another. The cache retains neither
observation text nor verdicts.

The brain streams primary metadata and enrollment hashes into one version
table. Each visibility level gets a separate ordered set and count of
missing versions. A missing private enrollment therefore cannot suppress
a complete public answer. The brain checks both database revisions again
after scoring a batch.

One committed local replacement can update the cached positions. A
transactional primary counter must advance by exactly one, the ID and
content hash must agree with the sidecar, the sidecar change interval
must cover that single replacement, and neither connection may report
an outside commit. The new row's stored visibility determines membership.
For every retained list, the scorer applies the changed feature vote and
shifts later positions as needed. A label mismatch discards the affected
list. Any unverified change falls back to a fresh projection.

Two candidates can share a group only when they match exactly the same
pair, gram and shingle features of the current observation. Within a group
the score and feature labels are identical, so the ID decides every tie.
The engine keeps the earliest IDs up to the largest of the trace limit,
the evidence limit and two for the lead comparison. It calculates rarity
using all matching visible IDs before this reduction. A stored label
that differs from the expected label triggers the general lookup.
The [regression tests](../../crates/spectral-recognition/tests/prepared_scope.rs)
exercise alternate scopes, crossed feature groups, display limits, edits
on other connections, eviction, missing signatures and noncanonical labels.

### Recognition database size

In three runs each, writing 10,000 synthetic records with 64-character IDs
and version hashes into a fresh recognition database produced 55,840,768
bytes before this pass and 38,694,912 bytes afterward. That is a 30.7%
reduction for this fixture. The measurement covers only the recognition
file after closing the writer. Existing files can reuse the released pages.
SQLite query plans confirmed primary-key searches for the three features.

To repeat the current measurements with dependencies available, run

```sh
CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
  CARGO_PROFILE_RELEASE_OPT_LEVEL=2 cargo build --release -p spectral-graph \
  --features spectrogram-legacy --example scoped_latency --example peer_lookup
target/release/examples/peer_lookup
SPECTRAL_INGEST_PROFILE=1 target/release/examples/scoped_latency 10000 160 --mixed --verify-links
for size in 2000 10000
do
  target/release/examples/scoped_latency "$size" 400 --compare --no-constellations
done
```

## Earlier local read latency

[Benchmark source](../../crates/spectral-graph/examples/scoped_latency.rs).
Each entry gives the **median / p95 in microseconds** for a warm brain.
Both baselines use the same pre-implementation binary. The first comparison
measured the read optimizations. The second includes the changes for common
opening steps and delayed feedback.

| Operation | First baseline | First build | Second baseline | Second build |
|---|---:|---:|---:|---:|
| Novel observation | 3,231 / 33,272 | 15 / 80 | 934 / 2,284 | 16 / 75 |
| Distinctive observation | 2,929 / 19,655 | 63 / 127 | 804 / 1,585 | 61 / 123 |
| Shared vocabulary | 5,900 / 39,624 | 386 / 1,022 | 1,784 / 2,617 | 956 / 4,206 |
| Three steps and a checked continuation | — | 29 / 76 | — | 34 / 123 |

Each run used 2,000 synthetic public memories in four-record episodes, five
warmups and 200 sequential reads per case on the same busy Mac. Host load
varied substantially between runs. Median reads improved in both comparisons.
For shared vocabulary the second build had a slower p95 than its baseline.
More measurements under controlled load are needed to assess tail latency.

The read paths use local CPU and SQLite with zero model requests.
The measurements exclude startup, ingestion, scope rebuilding, agent
generation and end-to-end turn latency. No personal brain was used.

Those earlier builds cached one visibility projection of IDs and versions.
Changes of visibility or either database revision invalidated it. An incomplete index cannot establish novelty.
An exact history and the direct ordered lookup can still use primary rows.
In these earlier builds SQLite counted matching shingles through the inverted
index. The scorer retained the strongest candidates and the runner-up
needed for the margin.

To repeat the experiments from a checkout with dependencies available, run

```sh
CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
  CARGO_PROFILE_RELEASE_OPT_LEVEL=2 cargo run --release -p spectral-graph \
  --features spectrogram-legacy --example scoped_latency -- 2000 200
cargo run -p spectral-graph --features spectrogram-legacy --example recognition_review
```

## Compatibility

- Writable opens upgrade the recency, episode, feedback and link indexes. The
  first open may take longer while SQLite builds them. Read-only opens
  can still query databases with the previous indexes. The new
  `MemoryStore::fingerprint_peers` and `MemoryStore::write_borrowed` methods
  have defaults delegating to existing store methods. For consumers
  implementing their own store, `spectral-ingest` builds with
  `default-features = false`. The `sqlite_store`, `federation_sync` and
  `replicated_set` modules require the default `sqlite` feature.
- Writable opens add `content_observed_at` to memories and nullable
  `delivered_hash` and `scope_rank` to turn members. Old observations fall back
  to row creation time. Old unversioned receipts remain available for audit
  and cannot establish a connection. Editing a memory updates the current
  observation time and episode while preserving original creation time.
  This does not reconstruct previous content or missing historical times.
- Rust callers constructing structs directly should account for
  `TurnResult.sequence`, `TurnResult.completion`, `TurnResult.connections`,
  `TurnResult.used_together`, `Encounter.used_together`
  and `RecognitionResult.conflict`. Existing serialized recognition results
  default to no conflict. Low-level `spectral_ingest::TurnDelivery` now
  requires visibility and members containing rank, memory ID, key and the
  BLAKE3 hex digest of the delivered content. The public turn API supplies
  these fields.
