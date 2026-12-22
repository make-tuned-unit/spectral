//! Build, update and query the public document index. Same record generator
//! and query mix at both revisions. Hash the keys and score bits *after* the
//! timed work, including a verification search after each build or edit.
use super::{digest_text, sentence, PROBES, SITES, STEPS};
use anyhow::{bail, ensure, Result};
use serde_json::{json, Value};
use spectral::{DocumentChanges, DocumentIndex, DocumentRanking};
use std::time::Instant;

type Doc = (String, String, String);
fn rows(docs: &[Doc]) -> impl Iterator<Item = (&str, &str, &str)> {
    docs.iter()
        .map(|(k, t, b)| (k.as_str(), t.as_str(), b.as_str()))
}

pub(super) fn replay(n: usize, shape: &str, repeats: usize) -> Result<Value> {
    ensure!((32..=1_000_000).contains(&n) && n.is_multiple_of(STEPS));
    let changes = match shape {
        "docs_build" | "docs_search" | "docs_small" => 0,
        "docs_one" => 1,
        "docs_batch" => n / 8,
        _ => bail!("unknown document workload {shape}"),
    };
    let docs = (0..n)
        .map(|i| {
            let station = SITES[((i / STEPS) * 5 + 1) % SITES.len()];
            (
                format!("k{i}"),
                format!("{station} station survey"),
                format!("{} Reading {i} confirmed.", sentence(i)),
            )
        })
        .collect::<Vec<_>>();
    let mut revised = docs.clone();
    // Uniformly spaced edits, including a new sentence. Every pass starts
    // at the same unmodified snapshot, cloned outside the measurement.
    for i in 0..changes {
        let row = &mut revised[i * (n / changes)];
        row.1.push_str(" correction");
        row.2 = format!(
            "{} Corrected the instrument. {}",
            sentence((i + 1) % n),
            row.2
        );
    }
    let mut input = blake3::Hasher::new();
    for (k, t, b) in rows(&docs).chain(rows(&revised)) {
        for part in [k, t, b] {
            digest_text(&mut input, part);
        }
    }
    let probes = (0..PROBES)
        .map(|i| {
            use DocumentRanking::*;
            let row = (i * 7919 + 17) % n;
            let site = SITES[((row / STEPS) * 5 + 1) % SITES.len()];
            let code = (row * 137 + 23) % 101;
            let q = match i % 4 {
                0 => format!("Which {site} reading used instrument{code}?"),
                1 => format!(
                    "What did we do on survey{} at the station?",
                    row / STEPS * 163 + 41
                ),
                2 => format!("What valve or filter did we inspect near {site}?"),
                _ => "Which survey instrument needed a correction?".into(),
            };
            let mode = [Bm25, TfIdf, Passage][i % 3];
            digest_text(&mut input, &q);
            digest_text(&mut input, &format!("{mode:?}"));
            (q, mode)
        })
        .collect::<Vec<_>>();
    let input = input.finalize().to_hex().to_string();
    let read = matches!(shape, "docs_small" | "docs_search");
    let source = (shape != "docs_build")
        .then(|| DocumentIndex::build(rows(&docs)))
        .transpose()?;
    let mut wall_ns = Vec::with_capacity(repeats);
    let mut reference = None;
    for pass in 0..=repeats {
        let mut current;
        let index;
        let mut measured = 0;
        if read {
            index = source.as_ref().unwrap();
        } else if let Some(base) = &source {
            current = base.clone();
            let begin = Instant::now();
            let got = current.update(rows(&revised))?;
            measured = begin.elapsed().as_nanos();
            ensure!(
                got == DocumentChanges {
                    added: changes,
                    removed: changes,
                    kept: n - changes
                }
            );
            index = &current;
        } else {
            let begin = Instant::now();
            current = DocumentIndex::build(rows(&docs))?;
            measured = begin.elapsed().as_nanos();
            index = &current;
        }
        let mut batch = Vec::with_capacity(PROBES);
        let begin = Instant::now();
        for (q, mode) in &probes {
            batch.push(index.search(q, 12, *mode)?);
        }
        if read {
            measured = begin.elapsed().as_nanos();
        }
        if pass != 0 {
            wall_ns.push(measured as u64);
        }
        let mut delivered = blake3::Hasher::new();
        let mut scores = blake3::Hasher::new();
        let mut lengths = Vec::with_capacity(PROBES);
        for hits in batch {
            ensure!(!hits.is_empty());
            lengths.push(hits.len());
            for h in hits {
                digest_text(&mut delivered, h.key);
                scores.update(&h.score.to_bits().to_le_bytes());
            }
        }
        let answers = json!({"delivered":delivered.finalize().to_hex().as_str(),
            "scores":scores.finalize().to_hex().as_str(),"lengths":lengths});
        if let Some(value) = &reference {
            ensure!(
                value == &answers,
                "different document rankings on pass {pass}"
            );
        } else {
            reference = Some(answers);
        }
    }
    Ok(
        json!({"records":n, "shape":shape, "queries":if read {PROBES} else {1}, "input":input,
        "answers":reference, "wall_ns":wall_ns}),
    )
}
