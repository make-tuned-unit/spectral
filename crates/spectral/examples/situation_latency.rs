//! Run with cargo run --release -p spectral --example situation_latency -- 50000 200
//! Synthetic data only. The oracle compares the complete answer before and
//! after inserting irrelevant committed reports for the very same memory.
use anyhow::{ensure, Result};
use rusqlite::Connection;
use spectral::{
    Brain, MemoryOutcome::Used, RecognitionContext, SituationOutcome, TurnRequest,
    Visibility::Public,
};
use std::time::Instant;

const STEPS: &[&str] = &["Opened the monthly ledger", "Export stopped at row 219"];

fn time_reads(
    brain: &Brain,
    ctx: &RecognitionContext,
    expected: &[SituationOutcome],
    samples: usize,
) -> Result<(u128, u128)> {
    let mut times = Vec::with_capacity(samples);
    for i in 0..samples + 8 {
        let start = Instant::now();
        let evidence = brain.situation_outcomes(STEPS, Public, ctx)?;
        let elapsed = start.elapsed().as_nanos();
        ensure!(
            evidence == expected,
            "unrelated evidence changed the answer"
        );
        if i >= 8 {
            times.push(elapsed);
        }
    }
    times.sort_unstable();
    Ok((times[samples / 2], times[(samples * 95).div_ceil(100) - 1]))
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let noise: usize = args
        .next()
        .map(|s| s.parse())
        .transpose()?
        .unwrap_or(50_000);
    let samples: usize = args.next().map(|s| s.parse()).transpose()?.unwrap_or(200);
    ensure!(noise > 0 && samples > 0);
    let tmp = tempfile::tempdir()?;
    let brain = Brain::open(tmp.path())?;
    brain.remember("notes", "Cobalt export recovery steps", Public)?;
    for s in ["first", "second"] {
        let req = TurnRequest::query("cobalt export recovery", Public)
            .with_observations(STEPS)
            .with_context(RecognitionContext::empty().with_session(s));
        let turn = brain.turn_in_situation(&req)?;
        brain.record_turn_outcome(&turn.receipt, &[("notes", Used)])?;
    }
    let ctx = RecognitionContext::empty().with_session("now");
    let expected = brain.situation_outcomes(STEPS, Public, &ctx)?;
    ensure!(expected.len() == 1 && expected[0].used_sessions == 2);
    let base = time_reads(&brain, &ctx, &expected, samples)?;
    let mut db = Connection::open(tmp.path().join("memory.db"))?;
    let tx = db.transaction()?;
    tx.execute(
        "WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<?1)
         INSERT INTO turn_events (occurrence_id, delivery_digest, session_id, policy, delivered_at, committed_at)
         SELECT 'other-'||n, 'fixture', 'other-'||n, 'fixture', e.delivered_at, e.committed_at
         FROM seq CROSS JOIN turn_events e WHERE e.session_id='first'",[noise])?;
    let written=tx.execute(
        "INSERT INTO turn_members (occurrence_id, rank, memory_id, memory_key, outcome, delivered_hash, scope_rank, situation_hash)
         SELECT e.occurrence_id, 0, m.id, m.key, 'used', m.content_hash, 3, CAST(printf('%032d', e.rowid) AS BLOB)
         FROM turn_events e CROSS JOIN memories m WHERE e.policy='fixture' AND m.key='notes'",[])?;
    ensure!(written == noise);
    tx.commit()?;
    let large = time_reads(&brain, &ctx, &expected, samples)?;
    println!("Warm lookup time in microseconds ({samples} samples each)");
    for (n, (p50, p95)) in [(0, base), (noise, large)] {
        println!(
            "{n:>7} unrelated reports   median {:.1}   p95 {:.1}",
            p50 as f64 / 1e3,
            p95 as f64 / 1e3
        );
    }
    Ok(())
}
