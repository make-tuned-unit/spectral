//! Label-blind document search. Report direct offsets and permutations
//! of their routed prefix, so a scorer can check membership independently.
use anyhow::{ensure, Result};
use serde::Deserialize;
use spectral::{
    recognition::content_keys,
    turn::responses::{rank_responses, RESPONSE_DEPTH},
    Brain, DocumentIndex, DocumentRanking, RecognitionContext, RememberOpts, TurnPolicyVersion,
    TurnRequest, Visibility,
};
use std::{
    collections::BTreeMap,
    io::{self, Write},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Collection {
    documents: Vec<(String, String)>,
    queries: Vec<String>,
}

fn literal(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect()
}

// Separate reconstruction of the score, including controls that change
// only the tokenizer or suppress the first-position discounts.
fn weights(keys: &[String], position: bool) -> (BTreeMap<&str, (f64, f64)>, f64) {
    let mut terms = BTreeMap::new();
    for (i, key) in keys.iter().enumerate() {
        let early = if position {
            64.0 / (64 + i) as f64
        } else {
            1.0
        };
        terms.entry(key.as_str()).or_insert((0.0_f64, early)).0 += 1.0;
    }
    let mut norm = 0.0;
    for (f, _) in terms.values_mut() {
        *f = f.ln() + 1.0;
        norm += *f * *f;
    }
    (terms, norm.sqrt().max(1.0))
}

fn control(
    query: &str,
    bodies: &[&str],
    tokenize: fn(&str) -> Vec<String>,
    position: bool,
    gain: f64,
) -> Vec<(usize, f64)> {
    let q = tokenize(query);
    let (probe, norm) = weights(&q, position);
    let mut scores: Vec<_> = bodies
        .iter()
        .enumerate()
        .map(|(i, body)| {
            let keys = tokenize(body);
            let (terms, n) = weights(&keys, position);
            let overlap: f64 = probe
                .iter()
                .filter_map(|(key, (f, u))| terms.get(key).map(|(_, v)| f * u * v))
                .sum();
            let base = 24.0 / (24 + i) as f64 * (1.0 + 64.0 / (64 + keys.len()) as f64);
            (i, base + gain * overlap / (n * norm))
        })
        .collect();
    scores.sort_by(|a, b| b.1.total_cmp(&a.1));
    scores
}

// Exercise the real reader and its durable receipts, with no document IDs,
// corpus-specific metadata or labels. The scorer checks each delivered prefix.
fn live(
    input: Collection,
    keys: &[String],
    model: Option<spectral::turn::associations::AssociationModel>,
    training: Option<Vec<(String, Vec<usize>)>>,
    mode: &std::ffi::OsStr,
) -> Result<()> {
    let timed = mode == "--title-times";
    let recurring = mode == "--recurring-live";
    let scaled = mode == "--title-compare-v2";
    let joint = mode == "--title-cues-live";
    let cost = mode == "--title-cue-cost";
    let stages = mode == "--title-stages";
    let compare = scaled || mode == "--title-compare";
    let folder = tempfile::tempdir()?;
    {
        let writer = Brain::open(folder.path())?;
        let created_at = Some("2025-01-01T00:00:00Z".parse()?);
        for (key, (title, body)) in keys.iter().zip(&input.documents) {
            ensure!(!title.contains('\n'), "ambiguous title boundary");
            let row = writer.remember_with(
                key,
                &format!("{title}\n{body}"),
                RememberOpts {
                    visibility: Visibility::Public,
                    created_at,
                    ..Default::default()
                },
            )?;
            ensure!(row.derivation_warnings.is_empty());
        }
    }
    let reader = Brain::open(folder.path())?;
    let index = reader.document_index(Visibility::Public)?;
    let use_titles = training.is_some();
    let mut reviews = Vec::new();
    for (i, (question, sources)) in training.unwrap_or_default().iter().enumerate() {
        ensure!(
            sources.iter().all(|&j| j < keys.len()),
            "invalid review offset"
        );
        reviews.push(
            index.review(
                &format!("{i:020}"),
                question,
                Visibility::Public,
                sources
                    .iter()
                    .map(|&j| (keys[j].as_str(), spectral::ReviewJudgment::Relevant)),
            )?,
        );
    }
    let now = "2025-01-02T00:00:00Z".parse()?;
    let ledger = rusqlite::Connection::open_with_flags(
        folder.path().join("memory.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let mut saved = ledger.prepare(
        "SELECT m.rank,m.memory_id,m.memory_key,m.outcome,e.policy
         FROM turn_members m JOIN turn_events e USING(occurrence_id)
         WHERE m.occurrence_id=?1 ORDER BY m.rank",
    )?;
    let build = std::time::Instant::now();
    let prepared = if compare || joint || cost || stages {
        Some(spectral::turn::title_reviews::PreparedReviews::new(
            &index, &reviews,
        )?)
    } else {
        None
    };
    let build_ns = build.elapsed().as_nanos();
    let start = std::time::Instant::now();
    let cue_index = (cost || stages).then(|| {
        spectral::turn::recurring::CueIndex::new(
            input
                .documents
                .iter()
                .map(|(title, body)| (title.as_str(), body.as_str())),
        )
    });
    let cue_ns = start.elapsed().as_nanos();
    let count = if cost || stages {
        6
    } else if joint {
        3
    } else if compare || recurring {
        2
    } else if timed {
        4
    } else {
        1
    };
    let expected = input.queries.len() * count;
    for (number, query) in input.queries.into_iter().enumerate() {
        let request = TurnRequest::query(&query, Visibility::Public)
            .with_context(RecognitionContext::empty().with_now(now));
        let mut timings = Vec::new();
        let mut laps = Vec::new();
        let mut previous = None;
        let mut previous_local = None;
        let mut reads = Vec::new();
        let mut reused = false;
        let mut branches = (false, false);
        for visit in 0..count {
            let method = if stages {
                // Reverse the second triplet to balance positions per query.
                let order = [
                    [7, 9, 11],
                    [11, 9, 7],
                    [9, 11, 7],
                    [7, 11, 9],
                    [11, 7, 9],
                    [9, 7, 11],
                ][number % 6];
                order[visit.min(5 - visit)]
            } else if cost {
                // Balance both visit position and immediate predecessor.
                [5, 6, 10, 7, 9, 11][(number + [0, 1, 5, 2, 4, 3][visit]) % 6]
            } else if joint {
                // Exercise each permutation before repeating the sequence.
                [
                    [7, 8, 9],
                    [9, 8, 7],
                    [8, 9, 7],
                    [7, 9, 8],
                    [9, 7, 8],
                    [8, 7, 9],
                ][number % 6][visit]
            } else if recurring {
                5 + (number + visit) % 2
            } else if compare {
                3 + (number + visit) % 2
            } else if timed {
                [[0, 1, 3, 2], [1, 2, 0, 3], [2, 3, 1, 0], [3, 0, 2, 1]][number % 4][visit]
            } else if use_titles {
                3
            } else if model.is_some() {
                1
            } else {
                0
            };
            let start = std::time::Instant::now();
            let plan = reader.prepare_turn(&request);
            let plan = if matches!(method, 10 | 11) {
                plan.with_cue_index(cue_index.as_ref().unwrap())
            } else {
                plan
            };
            let (plan, policy) = match (method, &model) {
                (7, Some(model)) => (
                    plan.with_prepared_title_reviews_v2(prepared.as_ref().unwrap(), model, 100),
                    TurnPolicyVersion::TitleReviewsV2,
                ),
                (8, Some(model)) => (
                    plan.with_reviewed_cues(&index, &reviews, model, 100),
                    TurnPolicyVersion::ReviewedCuesV1,
                ),
                (9 | 11, Some(model)) => (
                    plan.with_prepared_reviewed_cues(prepared.as_ref().unwrap(), model, 100),
                    TurnPolicyVersion::ReviewedCuesV1,
                ),
                (5, _) => (
                    plan.with_responses(&index, 100),
                    TurnPolicyVersion::ResponsesV1,
                ),
                (6 | 10, _) => (
                    plan.with_recurring_cues(&index, 100),
                    TurnPolicyVersion::RecurringCuesV1,
                ),
                (4, Some(model)) if scaled => (
                    plan.with_prepared_title_reviews_v2(prepared.as_ref().unwrap(), model, 100),
                    TurnPolicyVersion::TitleReviewsV2,
                ),
                (3, Some(model)) if scaled => (
                    plan.with_title_reviews_v2(&index, &reviews, model, 100),
                    TurnPolicyVersion::TitleReviewsV2,
                ),
                (4, Some(model)) => (
                    plan.with_prepared_title_reviews(prepared.as_ref().unwrap(), model, 11),
                    TurnPolicyVersion::TitleReviewsV1,
                ),
                (3, Some(model)) => (
                    plan.with_title_reviews(&index, &reviews, model, 11),
                    TurnPolicyVersion::TitleReviewsV1,
                ),
                (2, _) if DocumentRanking::for_query(&query) == DocumentRanking::Passage => (
                    plan.with_reviewed_index(&index, &reviews, 11),
                    TurnPolicyVersion::ReviewedV1,
                ),
                (1, Some(model)) => (
                    plan.with_associated_documents(&index, model, 11),
                    TurnPolicyVersion::AssociationsV1,
                ),
                _ => (
                    plan.with_responses(&index, 11),
                    TurnPolicyVersion::ResponsesV1,
                ),
            };
            let (result, phases) = if stages {
                let (turn, times) = plan.deliver_timed()?;
                (turn, Some(times))
            } else {
                (plan.deliver()?, None)
            };
            let elapsed = start.elapsed().as_nanos();
            if let Some(times) = phases {
                ensure!(times.total().as_nanos() <= elapsed);
                ensure!(
                    result.reused_document_index
                        && result.reused_reviews
                            == (result.routed_ranking == Some(DocumentRanking::Passage))
                );
                laps.push((
                    [
                        times.evidence,
                        times.recognition,
                        times.receipt,
                        times.ledger,
                    ]
                    .map(|duration| duration.as_nanos()),
                    result.indexed_cue_sources,
                ));
            }
            if method >= 3 {
                ensure!(result.routed_ranking == Some(DocumentRanking::for_query(&query)));
            }
            if method == 4 || method == 9 {
                reused = result.reused_reviews;
            }
            if method == 9 {
                branches = (result.title_review.is_some(), result.recurring.is_some());
            }
            if (joint || stages || (cost && matches!(method, 7 | 9 | 11)))
                && result.routed_ranking == Some(DocumentRanking::Passage)
            {
                ensure!(
                    result.reused_reviews == (method != 8),
                    "unexpected prepared path"
                );
                for hit in &result.turn.hits {
                    ensure!(
                        result.ranks.iter().any(|row| row.key == hit.key),
                        "missing original source"
                    );
                }
            }
            let receipt = &result.turn.receipt;
            ensure!(receipt.policy == policy);
            ensure!(receipt.delivered.len() == result.turn.hits.len());
            let mut offsets = Vec::new();
            let mut members = saved.query([&receipt.id])?;
            for (rank, (hit, entry)) in result.turn.hits.iter().zip(&receipt.delivered).enumerate()
            {
                ensure!(hit.id == entry.id && hit.key == entry.key && rank == entry.rank);
                let row = members
                    .next()?
                    .ok_or_else(|| anyhow::anyhow!("missing member"))?;
                ensure!(
                    row.get::<_, usize>(0)? == rank
                        && row.get_ref(1)?.as_str()? == hit.id
                        && row.get_ref(2)?.as_str()? == hit.key
                        && row.get_ref(3)?.as_str()? == "unreported"
                        && row.get_ref(4)?.as_str()? == receipt.policy.as_str()
                );
                offsets.push(hit.key.parse::<usize>()?);
            }
            ensure!(members.next()?.is_none());
            if cost {
                ensure!(result.reused_document_index, "unexpected document rebuild");
                let extra = result.recurring.as_ref().map_or(0, |trace| {
                    trace.ranks.iter().filter(|r| r.direct.is_none()).count()
                });
                reads.push((result.indexed_cue_sources, extra));
            }
            if stages
                || compare
                || (joint && method >= 8)
                || (cost && matches!(method, 6 | 9 | 10 | 11))
            {
                let slot = if matches!(method, 6 | 10) || (stages && method == 7) {
                    &mut previous_local
                } else {
                    &mut previous
                };
                let trace = (
                    result.ranks,
                    result.title_review,
                    result.recurring,
                    result.response_ranks,
                    result.routed_ranking,
                    result.reused_document_index,
                );
                if let Some(other) = slot.as_ref() {
                    ensure!(&trace == other, "prepared trace differs");
                    if !stages {
                        *slot = None;
                    }
                } else {
                    *slot = Some(trace);
                }
            }
            if timed || compare || recurring || joint || cost || stages {
                timings.push((method, elapsed, offsets));
            } else {
                println!("{}", serde_json::to_string(&offsets)?);
            }
        }
        if stages {
            println!("{}", serde_json::to_string(&(laps, timings))?);
        } else if cost {
            ensure!(previous.is_none() && previous_local.is_none());
            println!(
                "{}",
                serde_json::to_string(&(build_ns, cue_ns, reads, timings))?
            );
        } else if joint {
            println!(
                "{}",
                serde_json::to_string(&(build_ns, reused, branches, timings))?
            );
        } else if compare {
            println!("{}", serde_json::to_string(&(build_ns, reused, timings))?);
        } else if timed || recurring {
            println!("{}", serde_json::to_string(&timings)?);
        }
    }
    let events: usize = ledger.query_row("SELECT count(*) FROM turn_events", [], |r| r.get(0))?;
    ensure!(events == expected && reader.count_retrieval_events()? == 0);
    Ok(())
}

fn main() -> Result<()> {
    let input: Collection = serde_json::from_reader(io::stdin().lock())?;
    let keys: Vec<_> = (0..input.documents.len())
        .map(|i| format!("{i:020}"))
        .collect();
    let mut args = std::env::args_os().skip(1);
    if let Some(mode) = args.next() {
        if mode == "--recurring-live" {
            ensure!(args.next().is_none(), "unexpected arguments");
            return live(input, &keys, None, None, &mode);
        }
        ensure!(
            mode == "--live"
                || mode == "--title-live"
                || mode == "--title-times"
                || mode == "--title-compare-v2"
                || mode == "--title-cues-live"
                || mode == "--title-cue-cost"
                || mode == "--title-stages"
                || mode == "--title-compare",
            "unexpected replay mode"
        );
        let model = args
            .next()
            .map(|p| spectral::turn::associations::AssociationModel::from_bytes(&std::fs::read(p)?))
            .transpose()?;
        let training = if mode != "--live" {
            ensure!(model.is_some(), "missing title profile");
            let path = args
                .next()
                .ok_or_else(|| anyhow::anyhow!("missing training reviews"))?;
            Some(serde_json::from_slice(&std::fs::read(path)?)?)
        } else {
            None
        };
        ensure!(args.next().is_none(), "extra arguments");
        return live(input, &keys, model, training, &mode);
    }
    let index = DocumentIndex::build(
        keys.iter()
            .zip(&input.documents)
            .map(|(k, (t, b))| (k.as_str(), t.as_str(), b.as_str())),
    )?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    for q in input.queries {
        let mut direct = Vec::new();
        for method in [
            DocumentRanking::Bm25,
            DocumentRanking::TfIdf,
            DocumentRanking::Passage,
        ] {
            direct.push(
                index
                    .search(&q, 101, method)?
                    .into_iter()
                    .map(|h| h.key.parse::<usize>())
                    .collect::<Result<Vec<_>, _>>()?,
            );
        }
        let mut orders = Vec::new();
        if DocumentRanking::for_query(&q) == DocumentRanking::TfIdf {
            let bodies: Vec<_> = direct[1]
                .iter()
                .take(RESPONSE_DEPTH)
                .map(|&i| input.documents[i].1.as_str())
                .collect();
            let selected = rank_responses(&q, &bodies);
            let expected = control(&q, &bodies, content_keys, true, 6.);
            ensure!(selected.len() == expected.len());
            for (vote, (i, s)) in selected.iter().zip(expected) {
                ensure!(vote.original_rank == i + 1 && (vote.score - s).abs() < 1e-12);
            }
            for arm in [
                control(&q, &bodies, content_keys, false, 0.),
                control(&q, &bodies, literal, true, 6.),
                control(&q, &bodies, content_keys, false, 2.),
                control(&q, &bodies, content_keys, false, 6.),
            ] {
                orders.push(arm.into_iter().map(|(i, _)| i).collect::<Vec<_>>());
            }
            orders.push(selected.into_iter().map(|s| s.original_rank - 1).collect());
        }
        serde_json::to_writer(&mut out, &(direct, orders))?;
        writeln!(out)?;
    }
    out.flush()?;
    Ok(())
}
