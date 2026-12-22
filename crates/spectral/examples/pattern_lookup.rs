//! Compare a fresh full history with the selective structural lookup, including
//! both comparison tiers. Fail on any disagreement, including witness identity.
use anyhow::{ensure, Result};
use rusqlite::{params, Connection};
use spectral::{
    ingest::{sqlite_store::SqliteStore, Memory, MemoryStore},
    EpisodeIndex,
    Visibility::Public,
};
use std::{hint::black_box, time::Instant};

fn seed(db: &mut Connection, extra: usize) -> Result<()> {
    let tx = db.transaction()?;
    {
        let mut stmt = tx.prepare(
            "INSERT INTO memories(id,key,content,created_at,episode_id,visibility)
             VALUES (?1,?1,?2,?3,?4,?5)",
        )?;
        let mut put = |ep: &str, step: usize, text: &str, scope: &str| {
            stmt.execute(params![
                format!("{ep}-{step}"),
                text,
                format!("2024-05-03T12:00:{step:02}Z"),
                ep,
                scope
            ])
        };
        for domain in ["ledger", "invoices"] {
            for i in 0..9 {
                let ep = format!("{domain}-{i}");
                let scope = if i == 8 { "private" } else { "public" };
                let start = format!("Opened {domain} {}", 100 + i);
                let cue = format!("Export {domain} failed at row {} on prod-{i}", 219 + i);
                put(&ep, 0, &start, scope)?;
                put(&ep, 1, &cue, scope)?;
                if i != 6 {
                    put(
                        &ep,
                        2,
                        if i == 5 {
                            "Renewed credentials"
                        } else {
                            "Cleared lock"
                        },
                        scope,
                    )?;
                }
                if i == 7 {
                    put(&ep, 3, &start, scope)?;
                    put(&ep, 4, &cue, scope)?;
                    put(&ep, 5, "Rebuilt folder", scope)?;
                }
            }
        }
        for i in 0..extra {
            put(
                &format!("other-{}", i / 5),
                i % 5,
                &format!(
                    "Warehouse shelf {i} inspected by team-{} in zone{}",
                    i % 17,
                    i % 83
                ),
                "public",
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    ensure!(
        args.len() == 2,
        "expected <unrelated records> <samples per mode>"
    );
    let extra = args[0].parse::<usize>()?;
    let samples = args[1].parse::<usize>()?;
    ensure!(samples > 0);
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("memory.db");
    let store = SqliteStore::open(&path)?;
    seed(&mut Connection::open(&path)?, extra)?;
    let now = "2025-01-01T00:00:00Z".parse()?;
    for (mode, count) in [("first", 1), ("warm", samples), ("after_write", samples)] {
        let mut full = Vec::new();
        let mut fast = Vec::new();
        for i in 0..count {
            let domain = if i % 2 == 0 { "ledger" } else { "invoices" };
            let n = if i % 4 == 0 { 0 } else { 900 + i };
            let start = format!("Opened {domain} {}", 100 + n);
            let cue = format!("Export {domain} failed at row {} on prod-{n}", 219 + n);
            let steps = [start.as_str(), cue.as_str()];
            if mode == "after_write" {
                // A fresh local observation, excluded by the active session.
                // The write itself is outside both lookup timings.
                let memory: Memory = serde_json::from_value(serde_json::json!({
                    "id": format!("live-{i}"), "key": format!("live-{i}"),
                    "visibility": "public", "content": cue, "signal_score": 0.5,
                    "episode_id": "live", "created_at": "2024-11-01T00:00:00Z"
                }))?;
                store.write(&memory, &[]).await?;
            }
            let read = |selective: bool| -> Result<(EpisodeIndex, f64)> {
                let then = Instant::now();
                let index = if selective {
                    store.episodes_for_pattern(Public, now, Some("live"), &cue)?
                } else {
                    store.episode_index(Public, now, Some("live"))?
                };
                black_box(index.compare(&steps));
                black_box(index.compare_patterns(&steps));
                Ok((index, then.elapsed().as_secs_f64() * 1e6))
            };
            // Reverse the order after each four-query cycle, so each type
            // of cue is timed both first and second.
            let ((all, elapsed), (selected, lookup)) = if (i / 4) % 2 == 0 {
                let b = read(true)?;
                (read(false)?, b)
            } else {
                (read(false)?, read(true)?)
            };
            let oracle = all.compare_patterns(&steps);
            let seq = oracle
                .as_ref()
                .and_then(|c| c.sequence.as_ref())
                .expect("repeated run");
            ensure!(seq.episodes() == 8 && seq.conflicts.len() == 1 && seq.unfinished.len() == 1);
            ensure!(seq.majority().is_some_and(|m| m.witnesses.len() == 5));
            ensure!(
                all.compare(&steps) == selected.compare(&steps),
                "exact witnesses changed"
            );
            ensure!(
                oracle == selected.compare_patterns(&steps),
                "pattern witnesses changed"
            );
            full.push(elapsed);
            fast.push(lookup);
        }
        full.sort_by(f64::total_cmp);
        fast.sort_by(f64::total_cmp);
        let median = count / 2;
        let p95 = (count * 95).div_ceil(100) - 1;
        println!("extra={extra} {mode} n={count} full_us={:.2}/{:.2} selected_us={:.2}/{:.2} median_speedup={:.1}x",
            full[median], full[p95], fast[median], fast[p95], full[median] / fast[median]);
    }
    Ok(())
}
