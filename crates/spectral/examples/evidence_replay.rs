//! Label-blind reader for scripts/evidence_replay.py. One JSON line per
//! conversation, with no question IDs, categories, answers or evidence IDs.
//! Only indices into the original turn list leave the temporary brain.
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::json;
use spectral::turn::ReplyRanking;
use spectral::{
    calendar, Brain, CalendarMode, DatedSource, RecallOptions, RecognitionContext, RememberOpts,
    TurnRequest, Visibility,
};
use std::collections::HashMap;
use std::io::{self, BufRead};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Session {
    start: DateTime<Utc>,
    texts: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Dialogue {
    sessions: Vec<Session>,
    questions: Vec<String>,
}

fn bm25(db: &Connection, terms: &[String]) -> Result<Vec<usize>> {
    let query = terms
        .iter()
        .filter(|s| s.chars().any(char::is_alphanumeric))
        .map(|s| format!("\"{}\"", s.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" OR ");
    if query.is_empty() {
        return Ok(vec![]);
    }
    let mut stmt = db.prepare_cached(
        "SELECT rowid FROM docs WHERE docs MATCH ?1 ORDER BY bm25(docs), rowid LIMIT 40",
    )?;
    let rows = stmt.query_map([query], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Rank,
    Citations,
    Periods,
    Replies,
    CheckReplies,
    CheckLocalIdf,
    Timing { reverse: bool, local: bool },
}

fn check_periods(
    query: &str,
    block: &spectral::CitedContext,
    selected: &[usize],
    originals: &[DatedSource<'_>],
) -> Result<()> {
    for (i, &slot) in selected.iter().enumerate() {
        let original = originals[slot];
        let day = original.date.context("missing session day")?;
        ensure!(
            block.period_for_answer(query, i + 1, day) == original.period_for_answer(query, day),
            "stored period differs from original message"
        );
        let other = day.succ_opt().context("unrepresentable next day")?;
        ensure!(block.period_for_answer(query, i + 1, other).is_none());
        for proposed in [day, other] {
            ensure!(
                block.review_event_date(query, i + 1, proposed)
                    == original.review_event_date(query, proposed),
                "stored event evidence differs from original message"
            );
        }
    }
    Ok(())
}

// Pair each query with itself. Alternate the order to share warm reads.
// Leave validation, serialization and the initial import outside the timer.
fn time_replies(
    brain: &Brain,
    data: &Dialogue,
    ids: &HashMap<String, usize>,
    ctx: &RecognitionContext,
    reverse: bool,
    local: bool,
) -> Result<serde_json::Value> {
    let mut timings = Vec::new();
    for (index, query) in data.questions.iter().enumerate() {
        let request = TurnRequest::query(query, Visibility::Public).with_context(ctx.clone());
        let mut pair = [serde_json::Value::Null, serde_json::Value::Null];
        let mut direct = None;
        let first = (index % 2 == 1) ^ reverse;
        for treatment in [first, !first] {
            let start = std::time::Instant::now();
            let mut plan = brain.prepare_turn(&request);
            if local && treatment {
                plan = plan.with_reply_ranking(ReplyRanking::LocalIdf);
            } else if local || treatment {
                plan = plan.with_reply_ranking(ReplyRanking::Combined);
            }
            let (turn, block) = plan.deliver_cited_dialogue(6, 6000, CalendarMode::WithHints)?;
            let ns = start.elapsed().as_nanos();
            let hits: Vec<_> = turn.turn.hits.iter().map(|hit| &ids[&hit.id]).collect();
            if let Some(previous) = direct.replace(hits.clone()) {
                ensure!(hits == previous, "direct order changed");
            }
            let mut order = Vec::new();
            for (i, t) in turn.dialogue.iter().enumerate() {
                ensure!(block.source(i + 1) == Some(&t.memory));
                order.push(ids[&t.memory.id]);
            }
            pair[usize::from(treatment)] = json!([ns, order]);
        }
        timings.push(pair);
    }
    ensure!(brain.count_retrieval_events()? == 0);
    Ok(json!(timings))
}

// Separate from ranking. This mode exercises real turn deliveries and
// checks the numbered text against the original utterance and session day.
fn cited(
    brain: Brain,
    data: &Dialogue,
    ids: &HashMap<String, usize>,
    ctx: &RecognitionContext,
    mode: Mode,
) -> Result<serde_json::Value> {
    let originals: Vec<_> = data
        .sessions
        .iter()
        .flat_map(|s| {
            s.texts.iter().map(|text| DatedSource {
                date: Some(s.start.date_naive()),
                text,
            })
        })
        .collect();
    let mut orders = Vec::new();
    for query in &data.questions {
        let request = TurnRequest::query(query, Visibility::Public).with_context(ctx.clone());
        let mut plan = brain.prepare_turn(&request);
        if mode == Mode::CheckReplies {
            plan = plan.with_reply_ranking(ReplyRanking::Combined);
        } else if mode == Mode::CheckLocalIdf {
            plan = plan.with_reply_ranking(ReplyRanking::LocalIdf);
        }
        let (evidence, block) = plan.deliver_cited_dialogue(6, 6000, CalendarMode::WithHints)?;
        let mut selected = Vec::new();
        for (i, turn) in evidence.dialogue.iter().enumerate() {
            let number = i + 1;
            ensure!(block.source(number) == Some(&turn.memory));
            ensure!(block.via(number) == turn.via.as_deref());
            if let Some(anchor) = block.via(number) {
                ensure!(block.feedback_key(number).is_none());
                ensure!(evidence.turn.hits.iter().any(|hit| hit.id == anchor));
            } else {
                let key = block.feedback_key(number).context("missing direct key")?;
                ensure!(evidence.turn.receipt.delivered_key(key));
            }
            selected.push(*ids.get(&turn.memory.id).context("unknown cited turn")?);
        }
        let expected: Vec<_> = selected.iter().map(|&i| originals[i]).collect();
        ensure!(
            block.text() == calendar::render(&expected, true),
            "source or date changed"
        );
        if matches!(mode, Mode::CheckReplies | Mode::CheckLocalIdf) {
            let mut lines = Vec::new();
            let offered = block.with_event_times(query);
            for (i, (line, source)) in block.text().lines().zip(&expected).enumerate() {
                let reading = source.event_time(query);
                ensure!(
                    offered.reading(i + 1) == reading.as_ref(),
                    "timing source changed"
                );
                ensure!(
                    offered.selected_time(i + 1)
                        == reading.as_ref().and_then(|r| r.decision.as_deref().ok())
                );
                let suffix = reading.and_then(|r| r.annotation()).unwrap_or_default();
                lines.push(format!("{line}{suffix}"));
            }
            ensure!(offered.text() == lines.join("\n"));
        }
        if mode == Mode::Periods {
            let direct = brain.cited_context(
                &evidence.turn.receipt,
                Visibility::Public,
                6,
                CalendarMode::WithHints,
            )?;
            let balanced = evidence
                .turn
                .hits
                .iter()
                .take(6)
                .map(|hit| ids.get(&hit.id).copied().context("unknown direct hit"))
                .collect::<Result<Vec<_>>>()?;
            let expected: Vec<_> = balanced.iter().map(|&i| originals[i]).collect();
            ensure!(direct.text() == calendar::render(&expected, true));
            check_periods(query, &direct, &balanced, &originals)?;
            check_periods(query, &block, &selected, &originals)?;
            orders.push(json!({"balanced":balanced,"dialogue":selected}));
        } else {
            orders.push(json!(selected));
        }
    }
    ensure!(
        brain.count_retrieval_events()? == 0,
        "citation credited a use"
    );
    Ok(serde_json::Value::Array(orders))
}

fn replay(data: Dialogue, mode: Mode) -> Result<serde_json::Value> {
    let dir = tempfile::tempdir()?;
    let db = Connection::open_in_memory()?;
    db.execute_batch("CREATE VIRTUAL TABLE docs USING fts5(body, tokenize='porter unicode61')")?;
    let mut ids = HashMap::new();
    let mut end = None;
    {
        let writer = Brain::open(dir.path())?;
        let mut insert = db.prepare("INSERT INTO docs(rowid,body) VALUES (?1,?2)")?;
        for (session, s) in data.sessions.iter().enumerate() {
            for (i, text) in s.texts.iter().enumerate() {
                let slot = ids.len();
                let at = s.start + Duration::seconds(i as i64);
                end = end.max(Some(at));
                // No terms from the source's annotated session or turn IDs
                // enter Spectral's key index.
                let key = blake3::hash(&slot.to_le_bytes()).to_hex().to_string();
                let saved = writer.remember_with(
                    &key,
                    text,
                    RememberOpts {
                        visibility: Visibility::Public,
                        episode_id: Some(format!("s{session}")),
                        created_at: Some(at),
                        ..Default::default()
                    },
                )?;
                ensure!(
                    saved.derivation_warnings.is_empty(),
                    "derivation failed at turn {slot}"
                );
                ensure!(
                    ids.insert(saved.memory_id, slot).is_none(),
                    "duplicate memory"
                );
                insert.execute(params![slot, text])?;
            }
        }
    }
    let now = end.context("empty conversation")? + Duration::seconds(1);
    let ctx = RecognitionContext::empty().with_now(now);
    if let Mode::Timing { reverse, local } = mode {
        return time_replies(&Brain::open(dir.path())?, &data, &ids, &ctx, reverse, local);
    }
    if !matches!(mode, Mode::Rank | Mode::Replies) {
        return cited(Brain::open(dir.path())?, &data, &ids, &ctx, mode);
    }
    // No retrieval can reinforce, log or otherwise teach the next one.
    let brain = Brain::builder()
        .data_dir(dir.path())
        .ontology_path(dir.path().join("ontology.toml"))
        .read_only(true)
        .build()?;
    let opts = RecallOptions::new(Visibility::Public).context(ctx.clone());
    let mut ranks = Vec::new();
    for question in data.questions {
        let found = brain.recall_with(&question, &opts)?;
        ensure!(found.total_recognition_token_cost == 0);
        let ranked = found
            .merged_hits
            .iter()
            .map(|hit| ids.get(&hit.id).copied().context("unknown memory"))
            .collect::<Result<Vec<_>>>()?;
        let terms = brain.expand_query_audited(&question).base_terms;
        let pool = brain.recall_dialogue(&question, Visibility::Public, &ctx, 40, 6000)?;
        let positions = |turns: &[spectral::DialogueTurn]| {
            turns
                .iter()
                .map(|turn| {
                    ids.get(&turn.memory.id)
                        .copied()
                        .context("unknown dialogue turn")
                })
                .collect::<Result<Vec<_>>>()
        };
        let mut row =
            json!({"balanced": ranked, "bm25": bm25(&db, &terms)?, "dialogue": positions(&pool)?});
        if mode == Mode::Replies {
            for (name, preference) in [
                ("speaker", ReplyRanking::Speaker),
                ("content", ReplyRanking::Content),
                ("combined", ReplyRanking::Combined),
            ] {
                row[name] = json!(positions(&preference.select(&question, pool.clone(), 6))?);
            }
        }
        ranks.push(row);
    }

    // Use a different API to test exact order, the next record and
    // abstention. The scorer constructs the expected IDs independently.
    let mut probes = Vec::new();
    if mode == Mode::Replies {
        return Ok(serde_json::Value::Array(ranks));
    }
    for s in data.sessions {
        for five in s.texts.chunks_exact(5) {
            let [a, b, c, d] = [0, 1, 2, 3].map(|i| five[i].as_str());
            let lookup = |steps: [&str; 4]| -> Result<Option<Vec<usize>>> {
                brain
                    .recognize_sequence(&steps, Visibility::Public, &ctx, 1)?
                    .map(|seq| {
                        seq.matched
                            .iter()
                            .chain(&seq.following)
                            .map(|m| ids.get(&m.id).copied().context("unknown episode memory"))
                            .collect()
                    })
                    .transpose()
            };
            probes.push(json!([lookup([a, b, c, d])?, lookup([a, c, b, d])?]));
        }
    }
    Ok(json!({"ranks": ranks, "probes": probes}))
}

// Apply the same selector to independently assembled control pools. Indices
// establish observation order within each validated episode.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pool {
    question: String,
    turns: Vec<(u32, String, Option<u32>)>,
}

fn rank_pool(input: Pool, ranking: ReplyRanking) -> Result<Vec<u32>> {
    let turns = input
        .turns
        .into_iter()
        .map(|(index, content, via)| spectral::DialogueTurn {
            memory: spectral::EncounterMemory {
                id: index.to_string(),
                key: index.to_string(),
                content,
                created_at: Some(
                    (DateTime::<Utc>::UNIX_EPOCH + Duration::seconds(index.into())).to_rfc3339(),
                ),
                source: None,
                visibility: "public".into(),
            },
            via: via.map(|v| v.to_string()),
        })
        .collect();
    ranking
        .select(&input.question, turns, 6)
        .into_iter()
        .map(|t| t.memory.id.parse().context("invalid turn index"))
        .collect()
}

fn main() -> Result<()> {
    let mode = match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => Mode::Rank,
        [flag] if flag == "--check-citations" => Mode::Citations,
        [flag] if flag == "--check-periods" => Mode::Periods,
        [flag] if flag == "--replies" => Mode::Replies,
        [flag] if flag == "--check-replies" => Mode::CheckReplies,
        [flag] if flag == "--check-local-idf" => Mode::CheckLocalIdf,
        [flag, rest @ ..] if matches!(flag.as_str(), "--time-replies" | "--time-local-idf")
            && (rest.is_empty() || rest == ["--reverse"]) => Mode::Timing {
                reverse: !rest.is_empty(), local: flag == "--time-local-idf",
            },
        [flag] if matches!(flag.as_str(), "--reply-pools" | "--local-idf-pools") => {
            let ranking = if flag == "--reply-pools" {
                ReplyRanking::Combined
            } else {
                ReplyRanking::LocalIdf
            };
            for line in io::stdin().lock().lines() {
                let indices = rank_pool(serde_json::from_str(&line?)?, ranking)?;
                println!("{}", json!(indices));
            }
            return Ok(());
        }
        _ => anyhow::bail!(
            "usage: evidence_replay [--check-citations|--check-periods|--replies|--check-replies|--check-local-idf|--reply-pools|--local-idf-pools|--time-replies [--reverse]|--time-local-idf [--reverse]]"
        ),
    };
    for (i, line) in io::stdin().lock().lines().enumerate() {
        let data: Dialogue = serde_json::from_str(&line?)?;
        let result = replay(data, mode).with_context(|| format!("conversation {i}"))?;
        println!("{result}");
    }
    Ok(())
}
