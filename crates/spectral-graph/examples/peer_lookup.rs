//! Compare the two SQLite peer reads used before and after the ingest change.
//! cargo run --release -p spectral-graph --example peer_lookup
use anyhow::Result;
use spectral_ingest::{
    ingest::{ingest_with, IngestConfig, IngestOpts},
    sqlite_store::SqliteStore,
    FingerprintPeer, MemoryStore,
};
use std::time::Instant;

const SAMPLES: usize = 200;
const PEERS: usize = 65; // default cap plus one possible self match

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    for bytes in [64, 65_536] {
        let store = SqliteStore::open_in_memory()?;
        let cfg = IngestConfig {
            fingerprints: false, // setup only, both reads see the same rows
            ..Default::default()
        };
        let payload = "journal.".repeat(bytes / 8);
        for i in 0..128 {
            let key = format!("record-{i:03}");
            ingest_with(
                &key,
                &key,
                &payload,
                "core",
                0.0,
                "private",
                &cfg,
                &store,
                IngestOpts {
                    wing: Some("notes".into()),
                    hall: Some("fact".into()),
                    created_at: chrono::DateTime::from_timestamp(1750000000 + i / 2, 0),
                    ..Default::default()
                },
            )
            .await?;
        }
        let mut samples = [Vec::with_capacity(SAMPLES), Vec::with_capacity(SAMPLES)];
        for i in 0..SAMPLES + 8 {
            let mut pair = [Vec::new(), Vec::new()];
            for mode in [i % 2, 1 - i % 2] {
                let start = Instant::now();
                let (elapsed, peers) = if mode == 0 {
                    let rows = store.list_wing_memories_capped("notes", 0.5, PEERS).await?;
                    let elapsed = start.elapsed();
                    anyhow::ensure!(rows.iter().all(|m| m.content.len() == bytes));
                    (
                        elapsed,
                        rows.into_iter().map(FingerprintPeer::from).collect(),
                    )
                } else {
                    let peers = store.fingerprint_peers("notes", 0.5, Some(PEERS)).await?;
                    (start.elapsed(), peers)
                };
                pair[mode] = peers;
                if i >= 8 {
                    samples[mode].push(elapsed.as_nanos());
                }
            }
            anyhow::ensure!(
                pair[0].len() == PEERS && pair[0] == pair[1],
                "peer mismatch"
            );
        }
        for (name, mut times) in ["full rows", "metadata"].into_iter().zip(samples) {
            times.sort_unstable();
            println!(
                "{bytes} B, {name}, {PEERS} peers, median {:.1} µs, p95 {:.1} µs",
                times[SAMPLES / 2] as f64 / 1000.0,
                times[(SAMPLES - 1) * 95 / 100] as f64 / 1000.0
            );
        }
    }
    Ok(())
}
