//! Label-blind reader for scripts/beir_replay.py. Input contains only
//! [title, body] pairs and query text. Output contains only offsets.
use anyhow::Result;
use serde::Deserialize;
use serde_json::json;
use spectral::{DocumentIndex, DocumentRanking};
use std::io::{self, Write};
use std::time::Instant;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Collection {
    documents: Vec<(String, String)>,
    queries: Vec<String>,
}

fn main() -> Result<()> {
    let input: Collection = serde_json::from_reader(io::stdin().lock())?;
    let keys: Vec<_> = (0..input.documents.len())
        .map(|i| format!("{i:020}"))
        .collect();
    let start = Instant::now();
    let index = DocumentIndex::build(
        keys.iter()
            .zip(&input.documents)
            .map(|(k, (t, b))| (k.as_str(), t.as_str(), b.as_str())),
    )?;
    eprintln!("Index built in {:?}", start.elapsed());
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    let mut elapsed = [std::time::Duration::ZERO; 3];
    for query in &input.queries {
        let mut rank = |i: usize, ranking| -> Result<Vec<usize>> {
            let start = Instant::now();
            // Allow the evaluator to remove a document matching the query ID.
            let hits = index.search(query, 101, ranking)?;
            elapsed[i] += start.elapsed();
            Ok(hits.iter().map(|h| h.key.parse().unwrap()).collect())
        };
        let row = json!({
            "bm25": rank(0, DocumentRanking::Bm25)?,
            "tfidf": rank(1, DocumentRanking::TfIdf)?,
            "passage": rank(2, DocumentRanking::Passage)?,
        });
        writeln!(stdout, "{row}")?;
    }
    stdout.flush()?;
    eprintln!(
        "Total search times for {} queries (BM25, TF-IDF, Passage) {:?}",
        input.queries.len(),
        elapsed
    );
    Ok(())
}
