//! Synthetic feedback history. All writes go to a temporary SQLite file.
//! cargo run --release -p spectral-graph --example connection_latency -- 10000 40
use anyhow::{ensure, Result};
use rusqlite::{params, Connection};
use spectral_core::visibility::Visibility::Public;
use spectral_ingest::sqlite_store::{encounter::UseAnchor, SqliteStore};
use spectral_ingest::{LedgerOutcome, MemoryStore, TurnDelivery};
use std::time::Instant;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let turns: usize = args
        .next()
        .map(|s| s.parse())
        .transpose()?
        .unwrap_or(10_000);
    let samples: usize = args.next().map(|s| s.parse()).transpose()?.unwrap_or(40);
    ensure!(turns >= 32 && samples > 0);
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("memory.db");
    let store = SqliteStore::open(&path)?;
    let mut db = Connection::open(&path)?;
    let ids: Vec<_> = (0..67).map(|i| format!("{i:064x}")).collect();
    let hashes: Vec<_> = ids
        .iter()
        .map(|s| blake3::hash(s.as_bytes()).to_hex().to_string())
        .collect();
    for (id, hash) in ids.iter().zip(&hashes) {
        db.execute(
            "INSERT INTO memories (id,key,content,visibility,content_hash,created_at)
                     VALUES (?1,?1,?1,'public',?2,'2025-01-01 00:00:00')",
            params![id, hash],
        )?;
    }
    let start = Instant::now();
    let tx = db.transaction()?;
    let epoch = "2026-01-01T00:00:00Z".parse::<chrono::DateTime<chrono::Utc>>()?;
    let clock = |i: usize| epoch + chrono::Duration::microseconds(71 * i as i64);
    {
        let mut event = tx.prepare(
            "INSERT INTO turn_events
            (occurrence_id,delivery_digest,policy,delivered_at,session_id)
            VALUES (?1,?1,'test',?2,?3)",
        )?;
        let mut member = tx.prepare(
            "INSERT INTO turn_members
            (occurrence_id,rank,memory_id,memory_key,outcome,delivered_hash,scope_rank)
            VALUES (?1,?2,?3,?3,'used',?4,?5)",
        )?;
        let mut commit =
            tx.prepare("UPDATE turn_events SET committed_at=?2 WHERE occurrence_id=?1")?;
        for i in 0..turns {
            let occurrence = format!("{i:064x}");
            let at = clock(i).to_rfc3339();
            event.execute(params![
                occurrence,
                at,
                if i % 8 == 0 { "live" } else { "past" }
            ])?;
            for (rank, index) in [0, 1, 2, 3 + i % 64].into_iter().enumerate() {
                member.execute(params![
                    occurrence,
                    rank,
                    ids[index],
                    hashes[index],
                    if i % 5 == 0 { 0 } else { 3 }
                ])?;
            }
            commit.execute(params![occurrence, at])?;
        }
    }
    tx.commit()?;
    let load = start.elapsed();
    let size: u64 = db.query_row(
        "SELECT (page_count-freelist_count)*page_size FROM
         pragma_page_count, pragma_freelist_count, pragma_page_size",
        [],
        |r| r.get(0),
    )?;
    println!("{turns} turns, fixture write {load:?}, {size} live bytes");
    let anchors = [0, 1].map(|i| UseAnchor {
        observation: i,
        cue: &ids[i],
        id: &ids[i],
        hash: &hashes[i],
    });
    let mut times = [Vec::new(), Vec::new()];
    let mut digest = blake3::Hasher::new();
    for i in 0..samples + 4 {
        let end = turns - 1 - (i % (turns / 4));
        let before = clock(end);
        let n = (0..=end)
            .rev()
            .filter(|t| t % 5 != 0 && t % 8 != 0)
            .take(128)
            .count();
        let start = Instant::now();
        let direct = store.used_together_in_context(&ids[0], Public, before, Some("live"), 3)?;
        let first = start.elapsed();
        let start = Instant::now();
        let shared = store.shared_connections(&anchors, Public, before, Some("live"), 3)?;
        let second = start.elapsed();
        ensure!(direct[0].turns == n && direct[0].memory.id == ids[1]);
        ensure!(
            shared[0].memory.id == ids[2]
                && shared[0].via.len() == 2
                && shared[0].via.iter().all(|v| v.turns == n)
        );
        digest.update(format!("{direct:?}{shared:?}").as_bytes());
        if i >= 4 {
            times[0].push(first.as_nanos());
            times[1].push(second.as_nanos());
        }
    }
    println!("evidence {}", digest.finalize());
    // Time the normal writes separately from the bulk fixture above. Keep
    // these after the probes so the extra turns never affect read evidence.
    let [mut delivery, mut commit] = [Vec::new(), Vec::new()];
    let outcomes: Vec<_> = ids[..12]
        .iter()
        .enumerate()
        .map(|(i, id)| {
            (
                id.clone(),
                if i < 3 {
                    LedgerOutcome::Used
                } else {
                    LedgerOutcome::Ignored
                },
            )
        })
        .collect();
    for i in 0..samples + 4 {
        let at = clock(turns + i).to_rfc3339();
        let turn = TurnDelivery {
            occurrence_id: format!("{:064x}", turns + i),
            delivery_digest: "fixture".into(),
            query_hash: None,
            session_id: Some("feedback".into()),
            policy: "test".into(),
            delivered_at: at.clone(),
            visibility: Public,
            members: ids[..12]
                .iter()
                .enumerate()
                .map(|(i, id)| (i, id.clone(), id.clone(), hashes[i].clone()))
                .collect(),
        };
        let start = Instant::now();
        store.record_turn_delivery(&turn).await?;
        let first = start.elapsed();
        let start = Instant::now();
        let changed = store
            .commit_turn_outcomes(&turn.occurrence_id, &outcomes, 0.02, &at)
            .await?;
        let second = start.elapsed();
        ensure!(changed == outcomes.len());
        if i >= 4 {
            delivery.push(first.as_nanos());
            commit.push(second.as_nanos());
        }
    }
    let [direct, shared] = times;
    for (label, mut series) in [
        "direct",
        "shared",
        "deliver 12",
        "commit 3 used + 9 ignored",
    ]
    .into_iter()
    .zip([direct, shared, delivery, commit])
    {
        series.sort_unstable();
        println!(
            "{label} median {:.1} µs, p95 {:.1} µs",
            series[samples / 2] as f64 / 1000.0,
            series[(samples - 1) * 95 / 100] as f64 / 1000.0
        );
    }
    Ok(())
}
