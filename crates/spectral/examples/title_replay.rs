//! Review titles on a fixed shortlist. Only training offsets cross the
//! boundary. The scorer receives rankings and vote positions, no title text.
use anyhow::{ensure, Result};
use serde::Deserialize;
use spectral::{
    turn::{
        associations::{AssociationModel, POOL},
        recurring::{lookup, merge, CueRule, CueSource},
        responses::{rank_responses, RESPONSE_DEPTH},
        title_reviews::TitleCandidate,
    },
    DocumentIndex, DocumentRanking,
    ReviewJudgment::Relevant,
    SourceRank,
    Visibility::Public,
};
use std::{
    fs,
    io::{self, Write},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Collection {
    documents: Vec<(String, String)>,
    reviews: Vec<(String, Vec<usize>)>,
    queries: Vec<String>,
}

// Run the expansion even on confident queries to measure the always-on
// control. The live reader skips that lookup when title evidence is active.
fn write_cues(
    out: &mut impl Write,
    index: &DocumentIndex,
    documents: &[(String, String)],
    ranks: &[SourceRank],
    q: &str,
    active: bool,
    base: Vec<usize>,
) -> Result<()> {
    let mut proof = vec![None; documents.len()];
    for row in ranks {
        ensure!(
            row.rejection.is_none() && row.situation.is_none(),
            "unexpected negative training data"
        );
        proof[row.key.parse::<usize>()?] = Some((row.passage_rank, row.rank, row.passage_score));
    }
    let sources: Vec<_> = base
        .iter()
        .map(|&d| {
            let (title, body) = &documents[d];
            CueSource {
                title,
                body,
                blocked: false,
            }
        })
        .collect();
    let cues = CueRule::Recognition.suggest(q, &sources);
    let votes: Vec<_> = cues
        .iter()
        .map(|cue| {
            let support = cue
                .votes
                .iter()
                .map(|v| (v.direct_rank, v.in_title, v.body_count))
                .collect::<Vec<_>>();
            (cue.frequency, cue.weight, support)
        })
        .collect();
    let mut related = Vec::new();
    let mut eligible = Vec::new();
    if !cues.is_empty() {
        let terms = lookup(&cues);
        for hit in index.search(&terms, POOL, DocumentRanking::for_query(&terms))? {
            let d = hit.key.parse::<usize>()?;
            related.push((d, proof[d]));
            if proof[d].is_some() {
                eligible.push(d);
            }
        }
    }
    let order = if active {
        base.clone()
    } else {
        let names = |ids: &[usize]| ids.iter().map(|&i| i.to_string()).collect::<Vec<_>>();
        let left = names(&base);
        let right = names(&eligible);
        merge(
            &left.iter().map(String::as_str).collect::<Vec<_>>(),
            &right.iter().map(String::as_str).collect::<Vec<_>>(),
            POOL,
        )
        .iter()
        .map(|r| {
            r.direct
                .map(|i| base[i - 1])
                .unwrap_or_else(|| eligible[r.related.unwrap() - 1])
        })
        .collect()
    };
    serde_json::to_writer(out, &(active, base, votes, related, order))?;
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1).peekable();
    let scaled = args.next_if(|arg| arg == "--scaled").is_some();
    let joint = !scaled && args.next_if(|arg| arg == "--reviewed-cues").is_some();
    let profiles = args
        .map(|p| AssociationModel::from_bytes(&fs::read(p)?))
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        profiles.len() == if scaled || joint { 1 } else { 3 },
        "unexpected profile count"
    );
    let data: Collection = serde_json::from_reader(io::stdin().lock())?;
    let keys: Vec<_> = (0..data.documents.len())
        .map(|i| format!("{i:020}"))
        .collect();
    let index = DocumentIndex::build(
        keys.iter()
            .zip(&data.documents)
            .map(|(k, (t, b))| (k.as_str(), t.as_str(), b.as_str())),
    )?;
    let mut reviews = Vec::new();
    for (i, (q, labels)) in data.reviews.iter().enumerate() {
        ensure!(
            labels.iter().all(|&j| j < keys.len()),
            "invalid review offset"
        );
        reviews.push(index.review(
            &format!("{i:020}"),
            q,
            Public,
            labels.iter().map(|&j| (keys[j].as_str(), Relevant)),
        )?);
    }
    let reviewed = index.with_reviews(&reviews)?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    for q in data.queries {
        let long = DocumentRanking::for_query(&q) == DocumentRanking::TfIdf;
        if scaled || joint {
            let hint = if long {
                None
            } else {
                profiles[0].title_review(&q, Public)?
            };
            if let Some(hint) = hint {
                let mut ranks = reviewed.compare_for_turn(&q, usize::MAX, &[])?;
                // A lower unsupported match can never enter the adjusted pool.
                let mut evidence = Vec::new();
                for row in &ranks {
                    if row.rank <= POOL || row.passage_rank <= POOL || !row.support.is_empty() {
                        let mut support = Vec::new();
                        for w in &row.support {
                            support.push((w.review_id.parse::<usize>()?, w.similarity));
                        }
                        evidence.push((row.key.parse::<usize>()?, row.passage_score, support));
                    }
                }
                hint.scale_support(&mut ranks, if joint { usize::MAX } else { POOL });
                let mut candidates = Vec::new();
                let mut ids = Vec::new();
                for r in ranks.iter().take(POOL) {
                    let i = r.key.parse::<usize>()?;
                    ids.push(i);
                    candidates.push(TitleCandidate {
                        title: &data.documents[i].0,
                        passage_score: r.passage_score,
                        reviewed_score: r.score,
                        vetoed: r.rejection.is_some(),
                    });
                }
                let trace = hint.rank_scaled(&candidates, &ranks);
                let mut matched = vec![Vec::new(); ids.len()];
                let mut order = Vec::new();
                for row in trace.ranks {
                    let i = row.reviewed_rank - 1;
                    matched[i] = row.matched;
                    order.push(ids[i]);
                }
                if joint {
                    write_cues(&mut out, &index, &data.documents, &ranks, &q, true, order)?;
                } else {
                    serde_json::to_writer(&mut out, &(evidence, ids, matched, order))?;
                }
            } else if joint && !long {
                let ranks = reviewed.compare_for_turn(&q, usize::MAX, &[])?;
                let base = ranks
                    .iter()
                    .take(POOL)
                    .map(|row| row.key.parse::<usize>())
                    .collect::<Result<Vec<_>, _>>()?;
                write_cues(&mut out, &index, &data.documents, &ranks, &q, false, base)?;
            } else {
                writeln!(out, "null")?;
                continue;
            }
        } else if long {
            let mut ids = index
                .search(&q, POOL, DocumentRanking::TfIdf)?
                .iter()
                .map(|h| h.key.parse::<usize>())
                .collect::<Result<Vec<_>, _>>()?;
            let first = ids.clone();
            let bodies: Vec<_> = first
                .iter()
                .take(RESPONSE_DEPTH)
                .map(|&i| data.documents[i].1.as_str())
                .collect();
            for (j, hit) in rank_responses(&q, &bodies).iter().enumerate() {
                ids[j] = first[hit.original_rank - 1];
            }
            serde_json::to_writer(&mut out, &(true, ids, ()))?;
        } else {
            let mut base = Vec::new();
            let mut candidates = Vec::new();
            for h in reviewed.search(&q, POOL)? {
                let i = h.key.parse::<usize>()?;
                base.push((i, h.passage_score, h.score));
                candidates.push(TitleCandidate {
                    title: &data.documents[i].0,
                    passage_score: h.passage_score,
                    reviewed_score: h.score,
                    vetoed: h.rejection.is_some(),
                });
            }
            let mut arms = Vec::new();
            for model in &profiles {
                let hint = model.title_review(&q, Public)?;
                arms.push(hint.map(|review| {
                    let trace = review.rank(&candidates);
                    let mut matched = vec![Vec::new(); base.len()];
                    let mut ranked = Vec::with_capacity(base.len());
                    for hit in trace.ranks {
                        let i = hit.reviewed_rank - 1;
                        matched[i] = hit.matched;
                        ranked.push(base[i].0);
                    }
                    (trace.suggestion.similarity, trace.weights, matched, ranked)
                }));
            }
            serde_json::to_writer(&mut out, &(false, base, arms))?;
        }
        writeln!(out)?;
    }
    out.flush()?;
    Ok(())
}
