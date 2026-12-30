//! Public workflow lookup only. No query text or cue terms in the report.
use super::{events, fixture, Args, Public, Replay, WorkflowConfig};
use anyhow::{ensure, Result};
use serde_json::json;
use std::io::{BufWriter, Write};
use std::time::Instant;

pub(crate) fn measure(args: &Args, replay: &Replay) -> Result<()> {
    let root = tempfile::tempdir()?;
    let (brain, ctx) = fixture(&replay.history, root.path())?;
    let start = Instant::now();
    let index = brain.workflow_index_with(
        Public,
        &ctx,
        "observation",
        "action",
        WorkflowConfig::labeled(),
    )?;
    let build_ns = start.elapsed().as_nanos();
    let mut rows = Vec::new();
    for q in &replay.queries {
        let mut cursor = index.cursor();
        cursor.extend(&events(q)?)?;
        if let Some(comparison) = cursor.compare() {
            for branch in comparison
                .branches
                .iter()
                .filter(|b| b.weight > 0.0)
                .take(3)
            {
                let witness = &branch.witnesses[0];
                let key = &witness.next.memory.key;
                let start = Instant::now();
                let cues = cursor.explain(key);
                let ns = start.elapsed().as_nanos();
                let cues = cues.expect("supported witness");
                let sum: f64 = cues.iter().map(|cue| cue.contribution).sum();
                ensure!((sum - witness.similarity).abs() < 1e-9);
                let proof = blake3::hash(format!("{cues:?}").as_bytes());
                rows.push(json!({"key":q.key,"witness":key,"ns":ns,
                    "cases":comparison.episodes,"proof":proof.to_hex().to_string()}));
            }
        }
        // Replay::open rejects query keys that occur anywhere in the history.
        let start = Instant::now();
        let miss = cursor.explain(&q.key);
        let ns = start.elapsed().as_nanos();
        ensure!(miss.is_none());
        rows.push(json!({"key":q.key,"witness":null,"ns":ns}));
    }
    let mut writer = BufWriter::new(std::fs::File::create_new(&args.output)?);
    writeln!(
        writer,
        "{}",
        json!({"build_ns":build_ns,"queries":replay.queries.len()})
    )?;
    for row in rows {
        writeln!(writer, "{row}")?;
    }
    writer.flush()?;
    Ok(())
}
