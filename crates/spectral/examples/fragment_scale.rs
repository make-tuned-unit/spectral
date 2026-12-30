//! Compare selective, ambiguous and incompatible three-message lookups.
//! Each synthetic episode contains five records. The first CLI argument
//! is the number of episodes. Bulk insertion in a temporary store is untimed.
use anyhow::{ensure, Result};
use rusqlite::{params, Connection};
use spectral::{ingest::sqlite_store::SqliteStore, FragmentLocation, Visibility::Public};
use std::time::Instant;

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let runs: usize = args.next().as_deref().unwrap_or("20000").parse()?;
    ensure!(runs >= 2 && args.next().is_none(), "expected [runs >= 2]");
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("scale.db");
    let store = SqliteStore::open(&path)?;
    {
        let mut db = Connection::open(&path)?;
        let tx = db.transaction()?;
        let mut stmt = tx.prepare(
            "INSERT INTO memories (id,key,content,created_at,episode_id,visibility)
              VALUES (?1,?1,?2,?3,?4,'public')",
        )?;
        for i in 0..runs {
            let label = format!("r{i}");
            for (j, row) in [
                format!("Worker requested export for tenant T{i}"),
                "Read destination number".into(),
                "Archive volume mounted".into(),
                "Worker paused transfer of object".into(),
                "Inspect staging lease".into(),
            ]
            .iter()
            .enumerate()
            {
                stmt.execute(params![
                    format!("r{i}-{j}"),
                    row,
                    format!("2025-01-01T00:00:0{j}Z"),
                    label
                ])?;
            }
        }
        drop(stmt);
        tx.commit()?;
    }
    let start = Instant::now();
    let history = store.episode_index(Public, "2026-01-01T00:00:00Z".parse()?, Some("live"))?;
    println!(
        "records={} build_episode_snapshot_ms={:.3}",
        5 * runs,
        start.elapsed().as_secs_f64() * 1000.0
    );
    let start = Instant::now();
    let cold = history
        .replay_fragments(
            &["Worker export T0", "Read destination", "transfer object"],
            1,
        )
        .expect("seeded tenant must match");
    let elapsed = start.elapsed();
    ensure!(cold.unique_ending().unwrap().last().key == "r0-3");
    println!("cold_locator_ms={:.3}", elapsed.as_secs_f64() * 1000.0);
    // Each trial skips the volume record. Without the tenant, every
    // episode fits. Reversing the first two words rules out every episode.
    // A fourth query passes the global offset check, but "Read" and
    // "mounted" never occur in the same message. Both APIs must search.
    for typ in ["distinct", "common", "reversed", "split"] {
        let rounds = if typ == "distinct" { 512 } else { 32 };
        let mut ns = Vec::with_capacity(rounds);
        let mut decision_ns = Vec::with_capacity(rounds);
        for trial in 0..rounds + 4 {
            // Vary the distinct token independently of insertion order.
            let k = trial * 137 % runs;
            let tenant = format!("Worker export T{k}");
            let cues = match typ {
                "distinct" => [tenant.as_str(), "Read destination", "transfer object"],
                "common" => ["Worker export", "Read destination", "transfer object"],
                "reversed" => ["export Worker", "Read destination", "transfer object"],
                _ => ["Worker export", "Read mounted", "transfer object"],
            };
            let full = || {
                let start = Instant::now();
                let matches = history.replay_fragments(&cues, 1);
                let unique = matches
                    .as_ref()
                    .and_then(|m| m.unique_ending())
                    .map(|end| end.last().key.as_str());
                (matches, unique, start.elapsed())
            };
            let check = || {
                let start = Instant::now();
                let decision = history.fragment_location(&cues, 1);
                (decision, start.elapsed())
            };
            // Alternate the order. Neither arm always gets the warm cache.
            let ((matches, unique, elapsed), (decision, decision_elapsed)) = if trial % 2 == 0 {
                (full(), check())
            } else {
                let decision = check();
                (full(), decision)
            };
            match decision {
                None => ensure!(matches.is_none()),
                Some(FragmentLocation::Unique(one)) => {
                    ensure!(one.unique_ending().is_some() && matches.as_ref() == Some(&one));
                }
                Some(FragmentLocation::Ambiguous([a, b])) => {
                    let mut endings = matches
                        .iter()
                        .flat_map(|r| &r.episodes)
                        .flat_map(|run| &run.endings)
                        .map(|end| end.last());
                    ensure!(endings.next() == Some(a) && endings.next() == Some(b) && a.id != b.id);
                }
            }
            match typ {
                "distinct" => ensure!(unique == Some(format!("r{k}-3").as_str())),
                "common" => {
                    ensure!(
                        unique.is_none()
                            && matches.as_ref().is_some_and(|m| m.episodes.len() == runs)
                    )
                }
                _ => ensure!(matches.is_none()),
            }
            if trial >= 4 {
                ns.push(elapsed.as_nanos());
                decision_ns.push(decision_elapsed.as_nanos());
            }
        }
        ns.sort_unstable();
        decision_ns.sort_unstable();
        println!(
            "{typ} samples={rounds} median_us={:.3} p95_us={:.3} decision_median_us={:.3} decision_p95_us={:.3}",
            ns[rounds / 2] as f64 / 1e3,
            ns[(rounds * 95).div_ceil(100) - 1] as f64 / 1e3,
            decision_ns[rounds / 2] as f64 / 1e3,
            decision_ns[(rounds * 95).div_ceil(100) - 1] as f64 / 1e3
        );
    }
    Ok(())
}
