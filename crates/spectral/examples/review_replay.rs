//! Read only question texts, source texts and TRAIN relevance offsets.
//! The scorer keeps original IDs and evaluation judgments outside this process.
use anyhow::{ensure, Result};
use serde::Deserialize;
use serde_json::json;
use spectral::{DocumentIndex, ReviewJudgment::Relevant, Visibility::Public};
use std::io::{self, Write};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Collection {
    documents: Vec<(String, String)>,
    queries: Vec<String>,
    reviews: Vec<(String, Vec<usize>)>,
}

fn main() -> Result<()> {
    let input: Collection = serde_json::from_reader(io::stdin().lock())?;
    let keys: Vec<_> = (0..input.documents.len())
        .map(|i| format!("{i:020}"))
        .collect();
    let index = DocumentIndex::build(
        keys.iter()
            .zip(&input.documents)
            .map(|(key, (title, body))| (key.as_str(), title.as_str(), body.as_str())),
    )?;
    let mut reviews = Vec::new();
    for (i, (question, sources)) in input.reviews.iter().enumerate() {
        ensure!(
            sources.iter().all(|&idx| idx < keys.len()),
            "bad source offset"
        );
        reviews.push(index.review(
            &format!("{i:020}"),
            question,
            Public,
            sources.iter().map(|&idx| (keys[idx].as_str(), Relevant)),
        )?);
    }
    let reviewed = index.with_reviews(&reviews)?;
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    for query in &input.queries {
        let hits = reviewed.search(query, usize::MAX)?;
        // Keep one extra position for the scorer's self-match exclusion.
        let mut nearest = Vec::new();
        let mut passage = Vec::new();
        let mut trace = Vec::new();
        for (i, h) in hits.iter().enumerate() {
            let doc = h.key.parse::<usize>()?;
            passage.push((h.passage_rank, doc));
            let bonus = h.support.first().map_or(0.0, |s| s.similarity.powi(2));
            nearest.push((h.passage_score * (1.0 + bonus), doc));
            if i < 101 {
                let sources = h
                    .support
                    .iter()
                    .map(|s| Ok((s.review_id.parse::<usize>()?, s.similarity)))
                    .collect::<Result<Vec<_>>>()?;
                trace.push((doc, h.passage_rank, h.passage_score, h.score, sources));
            }
        }
        passage.sort_unstable();
        nearest.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let output = json!({
            "passage":passage.iter().take(101).map(|p| p.1).collect::<Vec<_>>(),
            "nearest":nearest.iter().take(101).map(|p| p.1).collect::<Vec<_>>(),
            "trace":trace
        });
        writeln!(stdout, "{output}")?;
    }
    Ok(())
}
