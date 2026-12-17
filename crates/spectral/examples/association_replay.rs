//! Train from titled judgments or search raw text. The prediction input
//! format rejects query IDs, judgments and training examples.
use anyhow::{ensure, Result};
use serde::Deserialize;
use spectral::{
    turn::{
        associations::{AssociationExample, AssociationKeys, AssociationModel, POOL},
        responses::{rank_responses, RESPONSE_DEPTH},
    },
    DocumentIndex, DocumentRanking, Visibility,
};
use std::{
    fs,
    io::{self, Write},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Training {
    titles: Vec<String>,
    examples: Vec<(String, Vec<usize>)>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    documents: Vec<(String, String)>,
    queries: Vec<String>,
}

fn fit(keys: AssociationKeys) -> Result<()> {
    let data: Training = serde_json::from_reader(io::stdin().lock())?;
    let titles = data.titles.iter().map(String::as_str).collect::<Vec<_>>();
    let rows = data
        .examples
        .iter()
        .map(|(question, relevant)| AssociationExample { question, relevant })
        .collect::<Vec<_>>();
    let model = AssociationModel::fit(&titles, &rows, keys, Visibility::Public)?;
    let bytes = model.to_bytes()?;
    ensure!(AssociationModel::from_bytes(&bytes)?.to_bytes()? == bytes);
    io::stdout().lock().write_all(&bytes)?;
    Ok(())
}

fn main() -> Result<()> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    if args.len() == 1 {
        return fit(if args[0] == "--literal" {
            AssociationKeys::Literal
        } else {
            ensure!(args[0] == "--recognition");
            AssociationKeys::Recognition
        });
    }
    ensure!(args.len() == 3, "expected LITERAL SHUFFLED RECOGNITION");
    let profiles = args
        .iter()
        .map(|p| AssociationModel::from_bytes(&fs::read(p)?))
        .collect::<Result<Vec<_>>>()?;
    let data: Search = serde_json::from_reader(io::stdin().lock())?;
    let keys: Vec<_> = (0..data.documents.len())
        .map(|i| format!("{i:020}"))
        .collect();
    let index = DocumentIndex::build(
        keys.iter()
            .zip(&data.documents)
            .map(|(key, (t, b))| (key.as_str(), t.as_str(), b.as_str())),
    )?;
    let search = |query: &str| -> Result<Vec<usize>> {
        Ok(index
            .search(query, POOL, DocumentRanking::for_query(query))?
            .iter()
            .map(|h| h.key.parse())
            .collect::<Result<_, _>>()?)
    };
    let names = |ids: &[usize]| ids.iter().map(|&i| keys[i].as_str()).collect::<Vec<_>>();
    let mut out = io::BufWriter::new(io::stdout().lock());
    for q in data.queries {
        let mut direct = search(&q)?;
        let long = DocumentRanking::for_query(&q) == DocumentRanking::TfIdf;
        if long {
            let bodies = direct
                .iter()
                .take(RESPONSE_DEPTH)
                .map(|&i| data.documents[i].1.as_str())
                .collect::<Vec<_>>();
            let first = direct.clone();
            for (i, hit) in rank_responses(&q, &bodies).iter().enumerate() {
                direct[i] = first[hit.original_rank - 1];
            }
        }
        let mut arms = Vec::new();
        for model in &profiles {
            let suggestion = if long {
                None
            } else {
                model.suggest(&q, Visibility::Public)?
            };
            if let Some(hint) = suggestion {
                let second = search(&hint.terms.join(" "))?;
                let merged = hint.merge(&names(&direct), &names(&second), POOL);
                let results = merged
                    .iter()
                    .map(|hit| {
                        hit.direct
                            .map(|i| direct[i - 1])
                            .unwrap_or_else(|| second[hit.related.unwrap() - 1])
                    })
                    .collect::<Vec<_>>();
                arms.push(Some((
                    hint.similarity,
                    hint.neighbors,
                    hint.terms.len(),
                    second,
                    results,
                )));
            } else {
                arms.push(None);
            }
        }
        serde_json::to_writer(&mut out, &(long, direct, arms))?;
        writeln!(out)?;
    }
    out.flush()?;
    Ok(())
}
