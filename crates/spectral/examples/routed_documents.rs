//! Query-only routing follow-up. The scorer owns IDs and judgments.
use anyhow::Result;
use serde::Deserialize;
use serde_json::json;
use spectral::{DocumentIndex, DocumentRanking};
use std::io::{self, Write};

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
    let index = DocumentIndex::build(
        keys.iter()
            .zip(&input.documents)
            .map(|(k, (t, b))| (k.as_str(), t.as_str(), b.as_str())),
    )?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    for query in input.queries {
        let ranking = DocumentRanking::for_query(&query);
        let method = match ranking {
            DocumentRanking::Passage => "passage",
            DocumentRanking::TfIdf => "tfidf",
            DocumentRanking::Bm25 => "bm25",
        };
        let offsets: Vec<_> = index
            .search(&query, 101, ranking)?
            .into_iter()
            .map(|hit| hit.key.parse::<usize>())
            .collect::<Result<_, _>>()?;
        writeln!(out, "{}", json!({"route":method,"offsets":offsets}))?;
    }
    out.flush()?;
    Ok(())
}
