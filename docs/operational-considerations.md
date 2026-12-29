# Operational considerations

## Comparing repeated observations

Use [the episode comparison](EPISODES.md) when there are several plausible
prior runs. Construct the snapshot at the caller's visibility, supply the
active session, and inspect a separately observed follow-up against the
same comparison. Never send a suggested next step back as an observation.
The index keeps the full eligible history in process memory. It grows with
the number of events and the size of their contents. Drop it when a session
ends or data, permissions or time boundaries change. A deletion from the
brain cannot revoke a previously returned snapshot.

## Storage and recovery

A brain directory contains `memory.db` for primary rows, FTS, episodes and
the outcome ledger, `graph.sqlite` for the typed graph, and `recognition.db`
for fingerprints. Identity and ontology files live alongside them. A single
SQLite transaction cannot cover the three independent connections.

## Upgrading an existing brain

A writable open adds a nullable content hash to recognition enrollments.
The first repair replaces legacy fingerprints using the **stored** bytes.
A read-only open performs no migration. Stop concurrent writers, back up the
whole directory and inspect the report before applying a repair.

Writable opens also remove three redundant indexes from `recognition.db`
(`idx_rec_pairs_hash`, `idx_rec_grams_hash` and `idx_rec_minhash_band`).
The tables' primary keys cover those searches. SQLite can reuse the released
pages for writes. The existing file may keep its original size. This change
requires no fingerprint rebuild.

New brains store a 16-character hexadecimal memory ID in the recognition
feature tables as an integer key. Any other ID stays text. An older brain
keeps text IDs and works as before until its first `Brain::vacuum`, which
rewrites those tables in one transaction. On a brain of about 57,000
messages that made `recognition.db` 17% smaller, 433.8 MB instead of
523.5 MB. That vacuum cost 106 billion CPU instructions against 33 billion
for a plain one, and later vacuums cost 27 billion. It needs free disk space
for a second copy of the feature tables, and up to 128 MiB of page cache
while it runs. If it fails, the file keeps text IDs, the erase still runs
and the next vacuum tries again. A read-only open never converts. Other open
handles, including read-only ones, switch to the new layout at their next
operation. Earlier versions cannot open a `recognition.db` with keys, so
they cannot open a brain created by this version or vacuumed by it. Back up
the brain directory before that first vacuum if you may need to go back.

```sh
cargo run -p spectral --example brain_repair -- ./my-brain
cargo run -p spectral --example brain_repair -- ./my-brain --apply
```

The first writable open by this version also removes the co-retrieval rows
that earlier versions stored for each pair of notes in a session. Session
pairs are now worked out from `memory_sessions` when they are read. If the
brain's last `rebuild_co_retrieval_index` was limited to some retrieval
methods, the removal undercounts other pairs, so run
`rebuild_co_retrieval_index` once after upgrading.

The tool scans up to one million primary rows. The API's limit bounds the
primary rows selected for repair. The coverage check compares all live and
enrolled IDs to detect orphans. Repeating the same small limit scans the same
highest-ranked rows. Choose a limit larger than the corpus for full coverage
and orphan pruning.

`recognize_scoped` and turns with observations return an error if any visible
row lacks a matching version. Query-only turns need no recognition scan.
`encounter` still resolves byte-identical history with `recognition: None`
during a coverage gap. A missing verdict means the index could not establish
novelty. The original `recognize` accepts legacy entries for compatibility
and sees all visibility levels. Use `recognition_degraded()` to detect its
empty fallback on a read-only open with no sidecar.

## Durability and recovery

Primary memory writes and their FTS/fingerprint rows are transactional. A
`remember()` call that returns successfully has committed its primary row.
Density, signed provenance, recognition enrollment, and optional spectrograms
are derived immediately afterward. An interruption in that phase can leave a
valid, recallable memory with incomplete derived state.

Within the sidecar, replacing fingerprints, updating the enrollment version
and clearing pending retries share one transaction. If a write fails after
the primary commit, check `RememberResult::derivation_warnings`. After an
unclean shutdown inspect and repair any missing or stale enrollments.

```rust,no_run
# use spectral::Brain;
# let brain = Brain::open("./my-brain")?;
let health = brain.derivation_health(10_000)?;
if !health.is_healthy() {
    let repaired = brain.repair_derivations(10_000)?;
    eprintln!("repaired: {repaired:?}");
}
# Ok::<(), spectral::Error>(())
```

Ontology auto-creation is persisted through validated TOML serialization and an
atomic file replacement. A crash sees either the old or new complete ontology.

`Brain::forget` deletes the memory by key, checks recall and recognition,
and checks the recognition marker, retry queue and feature tables directly.
Graph assertions have separate provenance and lifecycle. See
[deletion guarantees](DELETION_GUARANTEES.md) for physical erasure.
`fully_forgotten()` returns false if any check reports `VerificationFailed`.

### Activity retention

`spectral_graph::brain::Brain::ingest_activity` applies the redaction policy
before indexing. If the activity ID already belongs to a memory outside the
configured private activity wing, ingestion returns an error and leaves that
memory unchanged. Each episode commits separately, so a batch can be retried
by ID. Identical replays count as neither inserts nor updates.

Both activity pruning methods delete the chosen primary rows, then remove
their fingerprints and pending retries in one recognition transaction. If
that second step fails, the primary deletion has already committed. Run a
full repair to prune orphaned enrollments. Scoped recognition excludes
deleted IDs even before repair.

## Concurrency

A `Brain` may be shared across threads. The primary store uses a read
pool and a serialized writer. Scoped recognition resolves visibility and
version eligibility once per observation batch. Each observation reads a
single recognition snapshot. The history selection uses one primary
snapshot. There is no shared snapshot across files. Use the batch APIs for
large numbers of small writes.

An open brain shares one table of IDs, visibility and versions across
four lazily prepared views. Each view has its own sorted list of eligible
IDs. All views on a recognition connection share a limit of 512 feature
lists and 131,072 positions (1 MiB of positions on a 64-bit host).
The ID table, views, cache metadata, query workspace and SQLite page
cache use additional memory.

A turn whose policy searches conversations, such as
`TurnPolicyVersion::ConversationsV2`, makes the brain keep one conversation
index for that audience. It holds the words and fragments of every visible
message, about what `conversation_index` returns. Such turns for the same
brain wait for each other while one refreshes and searches. `forget` and
`vacuum` drop the kept indexes, and the next such turn builds anew.

A save through the same open brain brings the views up to date itself when
both stores identify the same ID and revision. Deletions, repairs,
mismatches and commits by other connections cause a fresh projection at the
next question. If the revisions change during scoring, the batch starts
over. When writes keep landing, the caller receives `Error::Changed` after
at least six tries and half a second.

The first writable open upgrades the peer, episode and constellation
indexes. Allow time and disk space for this step on a large existing brain.
Read-only opens leave the schema untouched. Freed pages are available to
SQLite for reuse, so existing files may stay the same size. The primary
writer now uses a 4 MiB SQLite page cache target. Reader caches and WAL
checkpoint settings are unchanged.

Both endpoints remain indexed for edits and deletion. A link with the
same hall at both ends needs just one hall entry. The smaller hash index
uses the fingerprint hash alone and the query still checks the wing.
Link tracking remains enabled by default. The `scoped_latency` example
accepts `--mixed --no-constellations` to measure
the existing option to skip generating new peer links on a synthetic
brain. That option changes graph recall and neighborhood data.

SQLite WAL supports multiple processes, but Spectral does not coordinate
application-level read/modify/write operations between independent `Brain`
instances. Use one writer process per brain. For federation fan-out, open
peer brains with `read_only` to prevent migrations, feedback writes and query
telemetry from changing them.

`vacuum` needs a moment when no other connection is reading. An idle
read-only brain or an open `DocumentIndex` does not block it. A transaction
left open for more than five seconds does, and `vacuum` then returns
`Error::VacuumBlocked` with the databases it could not finish. Deleted text may
still be on disk until a later call returns `Ok`.

## Visibility

Use `Brain::turn` for an agent that can report source use. Its visibility
applies to both hits and observation evidence. Only `Used` reinforces a key.
Retries with the same outcomes are safe. Duplicated keys, conflicting retries
and outcomes for unknown or voided turns return errors.

For [feedback by situation](SITUATION_OUTCOMES.md), give each run a stable
session ID. Choose a delivery scope that also protects the observations.
The local fingerprint allows equality checks and someone with database
access can guess common observations. Restrict `unlink_situation` to the
owner. It clears matching links across all sessions and visibility levels,
leaving the underlying reports and reinforcement intact.

Use `Brain::recall_with` for integrations that want automatic feedback. It
requires a `RecallOptions` value with an explicit visibility boundary and
runs the integrated cascade.
The older `recall` and `recall_local` methods remain compatibility paths using
basic TACT retrieval. `recall_cascade` allows unrestricted local access.
External and federated callers must use `recall_cascade_scoped`.

## Backups and upgrades

Stop the writer or use SQLite's backup facilities before copying a live brain.
Back up the whole directory so `memory.db`, `graph.sqlite`, `recognition.db`,
identity keys and the ontology stay together. After upgrading, open the brain normally, run
`derivation_health`, and repair any reported gaps.

Writable open adds a nullable `turn_members.situation_hash`, a partial
index on linked members and triggers to discard obsolete associations.
Existing history stays unlinked. A read-only open of an older brain
returns empty situation history and leaves its schema untouched.

The first writable open adds `turn_members.used_at_utc` and builds a
replacement index on memory ID and commit time. Allow time and disk space
for the backfill and WAL on large feedback histories. The migration copies
commit times for recorded uses with a delivery hash and scope. A timestamp
alone cannot establish a connection. SQLite triggers maintain the time
when a turn commits or an imported outcome changes. Read-only opens of
older files still compute UTC times during the lookup. The
[connection benchmark](../crates/spectral-graph/examples/connection_latency.rs)
uses a temporary file to measure query latency and live database pages.

Monitor database and WAL size. Retrieval events are adaptive-state input and
can grow continuously in long-lived deployments; consumers should establish a
retention policy appropriate to their audit requirements.
