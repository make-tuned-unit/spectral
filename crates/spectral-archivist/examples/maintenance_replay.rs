//! Deterministic maintenance workload. The timer covers the complete
//! owner report. Fixture creation and JSON serialization are excluded.
//! Copy this same file to the comparison revision before building it.
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use spectral_archivist::{Archivist, ArchivistConfig, ArchivistReport};
use std::time::Instant;

fn body(i: usize, shared: bool) -> String {
    // Repeated wording, exact twins, partial overlaps and disjoint topics.
    let topic = i / 5;
    let context = if shared {
        "the weekly review recorded these project actions"
    } else {
        "observed"
    };
    let subject = format!("sensor{topic} calibration{topic} bench{topic} procedure{topic}");
    match i % 5 {
        0 | 1 => format!("{context} {subject} accepted{topic} checksum{topic}"),
        2 => format!("{context} {subject} drift{topic} revised{topic} pending{topic}"),
        3 => format!("{context} sensor{topic} calibration{topic} field{i} note{i} run{i}"),
        _ => format!("{context} entry{i} batch{i} output{i} status{i} outcome{i}"),
    }
}

fn fixture(n: usize, shape: &str) -> Result<Archivist> {
    let mut db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE memories (
            id TEXT PRIMARY KEY, key TEXT NOT NULL UNIQUE, content TEXT NOT NULL,
            wing TEXT, hall TEXT, visibility TEXT NOT NULL
         );
         CREATE TABLE memory_spectrogram (
            memory_id TEXT PRIMARY KEY, entity_density REAL,
            decision_polarity REAL, temporal_specificity REAL
         );",
    )?;
    let tx = db.transaction()?;
    {
        let mut put = tx.prepare("INSERT INTO memories VALUES (?1, ?1, ?2, ?3, ?4, 'private')")?;
        for i in 0..n {
            let wing = match shape {
                "partitioned" => format!("wing-{:02}", (i / 5) % 32),
                "mixed" | "common" => "instruments".to_string(),
                _ => anyhow::bail!("shape must be mixed, common or partitioned"),
            };
            put.execute(params![
                format!("source-{i:08}"),
                body(i, shape == "common"),
                wing,
                if i % 5 == 4 { "event" } else { "fact" }
            ])?;
        }
    }
    tx.commit()?;
    Ok(Archivist::from_conn(db, ArchivistConfig::default()))
}

// Normalize only array order, symmetric pair direction and the wall clock.
// Preserve every score, label, key, body, count and suggested action.
fn normalized(report: &ArchivistReport) -> Result<Value> {
    let mut obj = serde_json::to_value(report)?;
    obj.as_object_mut()
        .context("report object")?
        .remove("timestamp");
    for name in ["duplicates", "consolidation_candidates"] {
        let pairs = obj[name].as_array_mut().context("missing pairs")?;
        for pair in pairs.iter_mut() {
            if pair["key_a"].as_str() > pair["key_b"].as_str() {
                for (a, b) in [("key_a", "key_b"), ("content_a", "content_b")] {
                    if pair.get(a).is_some() {
                        let first = pair[a].take();
                        pair[a] = pair[b].take();
                        pair[b] = first;
                    }
                }
            }
        }
        pairs.sort_unstable_by(|a, b| {
            (a["key_a"].as_str(), a["key_b"].as_str())
                .cmp(&(b["key_a"].as_str(), b["key_b"].as_str()))
        });
    }
    Ok(obj)
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let n = args
        .next()
        .context("supply record count")?
        .parse::<usize>()?;
    let shape = args.next().context("supply shape")?;
    let count = args
        .next()
        .context("supply repetitions")?
        .parse::<usize>()?;
    ensure!(n > 0 && count > 0 && args.next().is_none());
    let archivist = fixture(n, &shape)?;
    let mut reference = None;
    let mut elapsed = vec![];
    for _ in 0..count {
        let begin = Instant::now();
        let result = archivist.report()?;
        elapsed.push(begin.elapsed().as_nanos() as u64);
        ensure!(result.memory_count == n);
        let output = normalized(&result)?;
        if let Some(first) = &reference {
            ensure!(first == &output, "inconsistent maintenance result");
        } else {
            reference = Some(output);
        }
    }
    println!(
        "{}",
        json!({"records":n,"shape":shape,"wall_ns":elapsed,"answers":reference})
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replay_checks_more_than_an_empty_answer() -> Result<()> {
        for shape in ["mixed", "partitioned", "common"] {
            let a = fixture(640, shape)?;
            let first = a.report()?;
            ensure!(!first.duplicates.is_empty());
            ensure!(!first.consolidation_candidates.is_empty());
            ensure!(normalized(&first)? == normalized(&a.report()?)?);
        }
        Ok(())
    }
}
