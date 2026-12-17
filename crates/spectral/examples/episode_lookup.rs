//! Time one selective history lookup. The full episode comparison is the
//! oracle, including witnesses, exceptional branches and unfinished runs.
use anyhow::{ensure, Result};
use rusqlite::{params, Connection};
use spectral::{ingest::sqlite_store::SqliteStore, Visibility::Public};
use std::time::Instant;

const CUES: &[&str] = &["opened", "stalled"];

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    ensure!(args.len() == 2, "expected <unrelated records> <samples>");
    let extra = args[0].parse::<usize>()?;
    let samples = args[1].parse::<usize>()?;
    ensure!(samples > 0);
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("memory.db");
    let store = SqliteStore::open(&path)?;
    let mut db = Connection::open(&path)?;
    let tx = db.transaction()?;
    {
        let mut stmt = tx.prepare(
            "INSERT INTO memories (id,key,content,content_hash,created_at,episode_id,visibility)
             VALUES (?1,?1,?2,?3,?4,?5,'public')",
        )?;
        let mut put = |episode: &str, step: usize, text: &str, legacy: bool| {
            let hash = (!legacy).then(|| blake3::hash(text.as_bytes()).to_hex().to_string());
            let date = format!("2024-05-03T12:00:{step:02}Z");
            stmt.execute(params![
                format!("{episode}-{step}"),
                text,
                hash,
                date,
                episode
            ])
        };
        for (i, events) in [
            "opened stalled resumed",
            "opened stalled resumed",
            "opened stalled resumed opened stalled restarted",
            "opened stalled",
            "opened stalled retried",
        ]
        .iter()
        .enumerate()
        {
            for (j, event) in events.split_whitespace().enumerate() {
                put(&format!("run-{i}"), j, event, i == 4)?;
            }
        }
        for i in 0..extra {
            put(
                &format!("other-{}", i / 5),
                i % 5,
                &format!("Warehouse shelf {i} inspected"),
                false,
            )?;
        }
    }
    tx.commit()?;
    let now = "2025-01-01T00:00:00Z".parse()?;
    let all = store.episode_index(Public, now, Some("live"))?;
    let oracle = all.compare(CUES).expect("fixture has a previous run");
    let seq = oracle.sequence.as_ref().expect("repeated run");
    ensure!(seq.episodes() == 5 && seq.conflicts.len() == 1 && seq.unfinished.len() == 1);
    let mut timings = Vec::with_capacity(samples);
    for round in 0..samples + 8 {
        let start = Instant::now();
        let index = store.episodes_for_cue(Public, now, Some("live"), CUES[1])?;
        let result = index.compare(CUES);
        let elapsed = start.elapsed().as_nanos();
        ensure!(
            result.as_ref() == Some(&oracle),
            "historical evidence diverged"
        );
        if round >= 8 {
            timings.push(elapsed);
        }
    }
    timings.sort_unstable();
    println!(
        "extra {extra}  n {samples}  median {:.2} µs  p95 {:.2} µs",
        timings[samples / 2] as f64 / 1e3,
        timings[(samples * 95).div_ceil(100) - 1] as f64 / 1e3
    );
    Ok(())
}
