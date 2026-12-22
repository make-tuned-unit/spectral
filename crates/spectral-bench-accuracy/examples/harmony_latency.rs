//! Offline paired benchmark of full Harmony retrieval, excluding fixture writes,
//! rendering and model calls. Compare the digest per question before comparing
//! latency. It includes ordered content, scores, layer witnesses and telemetry.
use anyhow::{ensure, Context, Result};
use clap::Parser;
use spectral::RecognitionContext;
use spectral_bench_accuracy::{
    dataset::load_dataset,
    ingest::{ingest_question, IngestStrategy},
    retrieval::parse_question_date_pub,
};
use spectral_core::visibility::Visibility;
use spectral_graph::brain::{HarmonyConfig, HarmonyHits};
use std::{path::PathBuf, time::Instant};

#[derive(Parser)]
struct Args {
    /// LongMemEval shard(s). Only one shard is loaded at a time.
    #[arg(required = true)]
    datasets: Vec<PathBuf>,
    #[arg(long, default_value_t = 7)]
    repeats: usize,
    #[arg(long, default_value_t = 40)]
    max_results: usize,
    #[arg(long, default_value_t = 200_000)]
    max_bytes: usize,
}

// Debug includes the nested witnesses. Compare builds of the same result schema.
fn digests(result: &HarmonyHits) -> (String, String) {
    let mut hash = blake3::Hasher::new();
    for hit in &result.hits {
        for field in [&hit.key, &hit.content] {
            hash.update(&(field.len() as u64).to_le_bytes());
            hash.update(field.as_bytes());
        }
    }
    let delivery = hash.finalize().to_hex().to_string();
    hash.update(format!("{:?}{:?}", result.matches, result.telemetry).as_bytes());
    (delivery, hash.finalize().to_hex().to_string())
}

fn main() -> Result<()> {
    let args = Args::parse();
    ensure!(args.repeats > 0 && args.max_results > 0 && args.max_bytes > 0);
    let config = HarmonyConfig::full();
    let mut unstable = 0;
    for path in args.datasets {
        for q in load_dataset(&path)? {
            let dir = tempfile::tempdir()?;
            let brain = ingest_question(&q, dir.path(), IngestStrategy::PerTurnLabeled)?;
            let now = q
                .question_date
                .as_deref()
                .and_then(parse_question_date_pub)
                .and_then(|d| d.date_naive().and_hms_opt(23, 59, 59))
                .context("expected a LongMemEval question date")?
                .and_utc();
            let ctx = RecognitionContext::empty().with_now(now);
            let measure = || -> Result<_> {
                let start = Instant::now();
                let result = brain.harmony_hits(
                    None,
                    &q.question,
                    Visibility::Private,
                    &ctx,
                    &config,
                    args.max_results,
                    args.max_bytes,
                )?;
                Ok((start.elapsed().as_nanos() as u64, result))
            };
            let (first_ns, first) = measure()?;
            let (delivery, trace) = digests(&first);
            let mut deliveries = std::collections::BTreeSet::from([delivery]);
            let mut traces = std::collections::BTreeSet::from([trace]);
            let mut warm_ns = Vec::with_capacity(args.repeats);
            for _ in 0..args.repeats {
                let (ns, warm) = measure()?;
                ensure!(warm.reused_index, "rebuilt index for {}", q.question_id);
                let (delivery, trace) = digests(&warm);
                deliveries.insert(delivery);
                if traces.insert(trace) && traces.len() == 2 {
                    if let Some((a, b)) = first
                        .matches
                        .iter()
                        .zip(&warm.matches)
                        .find(|(a, b)| a != b)
                    {
                        eprintln!(
                            "{}: first differing match: {:?} vs {:?}",
                            q.question_id, a, b
                        );
                    }
                }
                warm_ns.push(ns);
            }
            unstable += usize::from(traces.len() != 1);
            println!(
                "{}",
                serde_json::json!({
                    "question_id": q.question_id,
                    "turns": q.haystack_sessions.iter().map(Vec::len).sum::<usize>(),
                    "hits": first.hits.len(),
                    "deliveries": deliveries, "traces": traces,
                    "first_ns": first_ns, "warm_ns": warm_ns,
                })
            );
        }
    }
    ensure!(unstable == 0, "{unstable} inconsistent result traces");
    Ok(())
}
