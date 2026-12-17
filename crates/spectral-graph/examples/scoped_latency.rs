//! Local synthetic read latency. No network, real brain or model needed.
//! cargo run --release -p spectral-graph --example scoped_latency -- 2000 100 --compare
//! Use --mixed for rotating levels and writes. Add --no-constellations
//! to measure the existing option that omits separate TACT peer links.
//! Add --verify-links to hash every link after the timed initial load.
use anyhow::Result;
use spectral_core::visibility::Visibility::{self, Org, Private, Public, Team};
use spectral_graph::brain::{Brain, BrainConfig, RememberOpts};
use spectral_recognition::{
    RecognitionEngine, RecognitionScope, RecognitionStore, SqliteRecognitionStore,
};
use std::time::Instant;

fn measure<T>(label: &str, count: usize, mut run: impl FnMut(usize) -> Result<T>) -> Result<()> {
    let mut samples = Vec::with_capacity(count);
    for i in 0..count + 5 {
        let start = Instant::now();
        std::hint::black_box(run(i)?);
        if i >= 5 {
            samples.push(start.elapsed().as_micros());
        }
    }
    samples.sort_unstable();
    println!(
        "{label}: median {} µs, p95 {} µs",
        samples[count / 2],
        samples[(count - 1) * 95 / 100]
    );
    Ok(())
}

fn text(i: usize) -> String {
    match i % 4 {
        0 => format!(
            "Reviewed invoice-{i} for account-{} with vendor-{i}",
            i % 101
        ),
        1 => format!(
            "Train-{i} to station-{} arriving platform-{i} at noon",
            i % 67
        ),
        2 => format!("Project-{i} discovery call with robin-{i} about proposal-{i}"),
        _ => format!("Ticket-{i} server-{i} E{i} shard-{i} queue-{i}"),
    }
}

// Isolate the SQLite recognition engine from the rest of Brain. Both paths
// see the same eligible IDs and observations. Reverse timing order on each
// successive pair and compare the full serialized outputs outside the timer.
fn compare(path: &std::path::Path, n: usize, count: usize) -> Result<()> {
    let store = SqliteRecognitionStore::open_read_only(path)?;
    let ids = store
        .enrolled_ids()?
        .into_iter()
        .collect::<std::collections::HashSet<_>>();
    anyhow::ensure!(ids.len() == n);
    let scope = ids.iter().cloned().collect::<RecognitionScope>();
    let second = ids.iter().cloned().collect::<RecognitionScope>();
    let engine = RecognitionEngine::new(store, Default::default());
    println!("Paired engine reads in µs (median / p95), general vs prepared");
    for (name, offset, alternate) in [
        ("novel", None, false),
        ("distinctive", Some(3), false),
        ("shared", Some(2), false),
        ("shared, alternating scopes", Some(2), true),
    ] {
        let mut times = [Vec::with_capacity(count), Vec::with_capacity(count)];
        for i in 0..count + 8 {
            let query = match offset {
                Some(k) => text(4 * (i % (n / 4)) + k),
                None => format!("unseen-{i} orchestra violin piano"),
            };
            // Alternate independent scopes over the same corpus. Scope
            // construction is outside the timed region.
            let active = if alternate && i % 2 == 0 {
                &second
            } else {
                &scope
            };
            let mut run = |mode: usize| -> Result<_> {
                let start = Instant::now();
                let result = if mode == 0 {
                    engine.recognize_in(&query, Some(&ids))?
                } else {
                    engine.recognize_prepared(&query, active)?
                };
                if i >= 8 {
                    times[mode].push(start.elapsed().as_nanos());
                }
                Ok(result)
            };
            let first = i % 2;
            let a = run(first)?;
            let b = run(1 - first)?;
            anyhow::ensure!(
                serde_json::to_vec(&a)? == serde_json::to_vec(&b)?,
                "evidence mismatch at {name} probe {i}"
            );
        }
        let [general, prepared] = times.map(|mut samples| {
            samples.sort_unstable();
            format!(
                "{:.1} / {:.1}",
                samples[count / 2] as f64 / 1000.0,
                samples[(count - 1) * 95 / 100] as f64 / 1000.0
            )
        });
        println!("{name}: {general} vs {prepared}");
    }
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let n = args
        .next()
        .map(|v| v.parse())
        .transpose()?
        .unwrap_or(2000usize)
        .max(8);
    let count = args
        .next()
        .map(|v| v.parse())
        .transpose()?
        .unwrap_or(100usize)
        .max(1);
    let flags = args.collect::<Vec<_>>();
    let mixed = flags.iter().any(|flag| flag == "--mixed");
    let levels = [Public, Org, Team, Private];
    let mut members = Vec::new();
    let dir = tempfile::tempdir()?;
    let ontology_path = dir.path().join("ontology.toml");
    std::fs::write(&ontology_path, "version = 1\n")?;
    let links = !flags.iter().any(|arg| arg == "--no-constellations");
    println!("Constellation links enabled = {links}");
    let brain = Brain::open(BrainConfig {
        fingerprints: Some(links),
        data_dir: dir.path().into(),
        ontology_path,
        ..Default::default()
    })?;
    let fill = Instant::now();
    for i in 0..n {
        let visibility = if mixed { levels[(i / 4) % 4] } else { Public };
        let row = brain.remember_with(
            &format!("row-{i}"),
            &text(i),
            RememberOpts {
                visibility,
                episode_id: Some(format!("episode-{}", i / 4)),
                created_at: Some(
                    chrono::DateTime::from_timestamp(1750000000 + i as i64, 0).unwrap(),
                ),
                ..Default::default()
            },
        )?;
        if mixed {
            members.push((row.memory_id, visibility));
        }
    }
    println!("{} ms to ingest {n} rows", fill.elapsed().as_millis());
    for name in ["memory.db", "recognition.db"] {
        let connection = rusqlite::Connection::open_with_flags(
            dir.path().join(name),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let bytes: i64 = connection.query_row(
            "SELECT (page_count - freelist_count) * page_size
             FROM pragma_page_count, pragma_freelist_count, pragma_page_size",
            [],
            |r| r.get(0),
        )?;
        println!("{name} uses {bytes} bytes excluding free pages and WAL");
    }
    if flags.iter().any(|arg| arg == "--verify-links") {
        verify_links(&dir.path().join("memory.db"))?;
    }
    if std::env::var_os("SPECTRAL_INGEST_PROFILE").is_some() {
        println!("{}", spectral_graph::ingest_profile::report());
    }
    if mixed {
        return mixed_workload(&brain, &dir.path().join("recognition.db"), members, count);
    }
    println!("{n} public memories, {count} warm reads per case");
    measure("scoped novel", count, |i| {
        Ok(brain.recognize_scoped(&format!("unseen-{i} orchestra violin piano"), Public)?)
    })?;
    measure("scoped unique", count, |i| {
        Ok(brain.recognize_scoped(&text(4 * (i % (n / 4)) + 3), Public)?)
    })?;
    measure("scoped shared vocabulary", count, |i| {
        Ok(brain.recognize_scoped(&text(4 * (i % (n / 4)) + 2), Public)?)
    })?;
    let context = spectral_graph::RecognitionContext::empty();
    measure("ordered three-step lookup", count, |i| {
        let start = 4 * (i % (n / 4));
        let hit = brain
            .recognize_sequence(
                &[&text(start), &text(start + 1), &text(start + 2)],
                Public,
                &context,
                1,
            )?
            .ok_or_else(|| anyhow::anyhow!("missing replay"))?;
        anyhow::ensure!(hit.following[0].key == format!("row-{}", start + 3));
        Ok(hit)
    })?;
    if flags.iter().any(|arg| arg == "--compare") {
        compare(&dir.path().join("recognition.db"), n, count)?;
    }
    Ok(())
}

// Exercise the complete Brain API with four genuinely different visible sets.
// Check results against a separate sidecar reader and independently scoped IDs.
fn mixed_workload(
    brain: &Brain,
    path: &std::path::Path,
    members: Vec<(String, Visibility)>,
    count: usize,
) -> Result<()> {
    let n = members.len();
    anyhow::ensure!(n >= 16, "--mixed needs at least 16 memories");
    let levels = [Public, Org, Team, Private];
    let mut sets = levels.map(|context| {
        members
            .iter()
            .filter(|(_, v)| v.allows(context))
            .map(|(id, _)| id.clone())
            .collect::<std::collections::HashSet<_>>()
    });
    let oracle = RecognitionEngine::new(
        SqliteRecognitionStore::open_read_only(path)?,
        Default::default(),
    );
    let check = |i: usize, query: &str, set: &std::collections::HashSet<String>| -> Result<u128> {
        let start = Instant::now();
        let actual = brain.recognize_scoped(query, levels[i % 4])?;
        let elapsed = start.elapsed().as_nanos();
        let expected = oracle.recognize_in(query, Some(set))?;
        anyhow::ensure!(
            serde_json::to_vec(&actual)? == serde_json::to_vec(&expected)?,
            "mismatch at observation {i}"
        );
        Ok(elapsed)
    };
    let report = |name: &str, mut samples: Vec<u128>| {
        samples.sort_unstable();
        println!(
            "{name}: median {:.1} µs, p95 {:.1} µs",
            samples[count / 2] as f64 / 1000.0,
            samples[(count - 1) * 95 / 100] as f64 / 1000.0
        );
    };
    println!("{n} records, {count} observations per case, Public → Org → Team → Private");
    for (name, offset) in [("rotating distinctive", 3), ("rotating shared", 2)] {
        let mut samples = Vec::with_capacity(count);
        for i in 0..count + 8 {
            let elapsed = check(i, &text(4 * (i % ((n / 16) * 4)) + offset), &sets[i % 4])?;
            if i >= 8 {
                samples.push(elapsed);
            }
        }
        report(name, samples);
    }
    for edit in [false, true] {
        let mut reads = Vec::with_capacity(count);
        let mut writes = Vec::with_capacity(count);
        for i in 0..count + 8 {
            let rank = i % 4;
            let key = format!("added-{i}");
            let query = text(4 * (n + i) + if edit { 3 } else { 2 });
            let start = Instant::now();
            let row = brain.remember(&key, &query, levels[rank])?;
            let write = start.elapsed().as_nanos();
            anyhow::ensure!(row.derivation_warnings.is_empty());
            for set in &mut sets[rank..] {
                set.insert(row.memory_id.clone());
            }
            let read = check(i, &query, &sets[rank])?;
            if i >= 8 {
                reads.push(read);
                writes.push(write);
            }
        }
        report(if edit { "edit" } else { "insert" }, writes);
        report(
            if edit {
                "first read after edit"
            } else {
                "first read after insert"
            },
            reads,
        );
    }
    Ok(())
}

// Compare the full logical graph across builds. Input timestamps are fixed,
// but each link's SQLite insertion clock is deliberately excluded. Scan by
// rowid in the original insertion order and keep just one row in memory.
fn verify_links(path: &std::path::Path) -> Result<()> {
    let db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt = db.prepare(
        "SELECT id, fingerprint_hash, anchor_memory_id, target_memory_id,
                wing, anchor_hall, target_hall, time_delta_bucket
         FROM constellation_fingerprints ORDER BY rowid",
    )?;
    let mut rows = stmt.query([])?;
    let mut digest = blake3::Hasher::new();
    let mut count = 0;
    while let Some(row) = rows.next()? {
        for i in 0..8 {
            let bytes = row.get_ref(i)?.as_str()?.as_bytes();
            digest.update(&(bytes.len() as u64).to_le_bytes());
            digest.update(bytes);
        }
        count += 1;
    }
    println!("{count} links, BLAKE3 {}", digest.finalize().to_hex());
    Ok(())
}
