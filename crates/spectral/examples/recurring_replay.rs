//! Check a document-only search. Inputs contain no IDs or judgments.
//! Return offsets and vote counts without exporting the term strings.
use anyhow::{ensure, Result};
use serde::Deserialize;
use spectral::{
    turn::{
        associations::POOL,
        recurring::{lookup, merge, CueIndex, CueRule, CueSource},
        responses::{rank_responses, RESPONSE_DEPTH},
    },
    DocumentIndex, DocumentRanking,
};
use std::io::{self, Write};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Collection {
    documents: Vec<(String, String)>,
    queries: Vec<String>,
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1).peekable();
    let timed = args.next_if(|s| s == "--time-keys").is_some();
    ensure!(args.next().is_none(), "unknown replay mode");
    let input: Collection = serde_json::from_reader(io::stdin().lock())?;
    let prepared = timed.then(|| {
        CueIndex::new(
            input
                .documents
                .iter()
                .map(|(title, body)| (title.as_str(), body.as_str())),
        )
    });
    let keys: Vec<_> = (0..input.documents.len())
        .map(|i| format!("{i:020}"))
        .collect();
    let index = DocumentIndex::build(
        keys.iter()
            .zip(&input.documents)
            .map(|(k, (t, b))| (k.as_str(), t.as_str(), b.as_str())),
    )?;
    let search = |query: &str| -> Result<Vec<usize>> {
        index
            .search(query, POOL, DocumentRanking::for_query(query))?
            .iter()
            .map(|h| Ok(h.key.parse()?))
            .collect()
    };
    let mut out = io::BufWriter::new(io::stdout().lock());
    for (number, query) in input.queries.into_iter().enumerate() {
        let mut direct = search(&query)?;
        let long = DocumentRanking::for_query(&query) == DocumentRanking::TfIdf;
        let mut arms = Vec::new();
        if long {
            if timed {
                writeln!(out, "null")?;
                continue;
            }
            let first = direct.clone();
            let bodies: Vec<_> = first
                .iter()
                .take(RESPONSE_DEPTH)
                .map(|&i| input.documents[i].1.as_str())
                .collect();
            for (j, hit) in rank_responses(&query, &bodies).iter().enumerate() {
                direct[j] = first[hit.original_rank - 1];
            }
        } else {
            let sources: Vec<_> = direct
                .iter()
                .map(|&d| {
                    let (title, body) = &input.documents[d];
                    CueSource {
                        title,
                        body,
                        blocked: false,
                    }
                })
                .collect();
            if let Some(prepared) = &prepared {
                let mut reference = None;
                let mut samples = Vec::new();
                // ABBA then BAAB balances each method at each relative position.
                for j in [0, 1, 1, 0, 1, 0, 0, 1] {
                    let cached = (number + j) % 2 == 1;
                    let start = std::time::Instant::now();
                    let (cues, count) = if cached {
                        prepared.suggest(&query, &sources)
                    } else {
                        (CueRule::Recognition.suggest(&query, &sources), 0)
                    };
                    samples.push((cached, start.elapsed().as_nanos(), count));
                    if let Some(first) = &reference {
                        ensure!(first == &cues, "cue evidence differs");
                    } else {
                        reference = Some(cues);
                    }
                }
                serde_json::to_writer(&mut out, &(&direct, samples))?;
                writeln!(out)?;
                continue;
            }
            let labels = |ids: &[usize]| ids.iter().map(|&i| keys[i].as_str()).collect::<Vec<_>>();
            for rule in [
                CueRule::Literal,
                CueRule::SingleSource,
                CueRule::BodyOnly,
                CueRule::Recognition,
            ] {
                let cues = rule.suggest(&query, &sources);
                let related = if cues.is_empty() {
                    Vec::new()
                } else {
                    search(&lookup(&cues))?
                };
                let votes: Vec<_> = cues
                    .iter()
                    .map(|c| {
                        let support = c
                            .votes
                            .iter()
                            .map(|v| (v.direct_rank, v.in_title, v.body_count))
                            .collect::<Vec<_>>();
                        (c.frequency, c.weight, support)
                    })
                    .collect();
                let order = merge(&labels(&direct), &labels(&related), POOL)
                    .iter()
                    .map(|r| {
                        r.direct
                            .map(|i| direct[i - 1])
                            .unwrap_or_else(|| related[r.related.unwrap() - 1])
                    })
                    .collect::<Vec<_>>();
                ensure!(
                    order.iter().take(2).eq(direct.iter().take(2)),
                    "protected prefix changed"
                );
                arms.push((votes, related, order));
            }
        }
        serde_json::to_writer(&mut out, &(long, direct, arms))?;
        writeln!(out)?;
    }
    out.flush()?;
    Ok(())
}
