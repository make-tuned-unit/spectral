//! Label-blind reader for scripts/conversation_search.py. Each JSON line
//! holds one history, its questions and the context budgets. It contains no
//! answers, evidence labels, dataset names or original IDs. Only positions
//! in the supplied order leave the temporary brain.
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::json;
use spectral::{
    Brain, ConversationIndex, Embedder, RecognitionContext, RememberOpts, TurnRequest, Visibility,
};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Session {
    start: DateTime<Utc>,
    texts: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    sessions: Vec<Session>,
    questions: Vec<String>,
    /// Pairs of a message limit and a byte limit.
    budgets: Vec<(usize, usize)>,
    /// Little-endian f32 rows for every message, then every question, from
    /// the caller's model. With them, each question is also asked with an
    /// embedder that looks its text up in this file.
    vectors: Option<PathBuf>,
    /// Also ask each question with the date cue on, as `with_dates`.
    #[serde(default)]
    dates: bool,
}

fn table(data: &History, path: &Path) -> Result<impl Embedder> {
    let texts = data.sessions.iter().flat_map(|s| &s.texts);
    let texts: Vec<_> = texts.chain(&data.questions).cloned().collect();
    let bytes = std::fs::read(path)?;
    let size = bytes.len() / texts.len();
    ensure!(
        size >= 4 && size % 4 == 0 && bytes.len() == size * texts.len(),
        "wrong vector file size"
    );
    let row = |row: &[u8]| -> Vec<f32> {
        let values = row.chunks_exact(4);
        values
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect()
    };
    let rows = bytes.chunks_exact(size).map(row);
    let known: HashMap<_, _> = texts.into_iter().zip(rows).collect();
    Ok(move |texts: &[&str]| {
        let find = |text: &&str| known.get(*text).cloned().context("text has no vector");
        texts.iter().map(find).collect()
    })
}

fn millis(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1e3
}

fn replay(data: History) -> Result<serde_json::Value> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    let mut places = HashMap::new();
    let mut end = None;
    let ingest = Instant::now();
    for (session, s) in data.sessions.iter().enumerate() {
        for (i, text) in s.texts.iter().enumerate() {
            let at = s.start + Duration::seconds(i as i64);
            end = end.max(Some(at));
            let slot = places.len();
            let key = blake3::hash(&slot.to_le_bytes()).to_hex().to_string();
            brain.remember_with(
                &key,
                text,
                RememberOpts {
                    visibility: Visibility::Public,
                    // Zero padding keeps equal scores in session order.
                    episode_id: Some(format!("{session:06}")),
                    created_at: Some(at),
                    ..Default::default()
                },
            )?;
            ensure!(places.insert(key, slot).is_none(), "duplicate key");
        }
    }
    let ingest = millis(ingest);
    let ctx =
        RecognitionContext::empty().with_now(end.context("empty history")? + Duration::seconds(1));
    let start = Instant::now();
    let index = brain.conversation_index(Visibility::Public, &ctx)?;
    let build = millis(start);
    let mut first_rule = index.clone();
    first_rule.set_speaker_cue(false);
    let with_dates = data.dates.then(|| {
        let mut dated = index.clone();
        dated.set_date_cue(true);
        dated
    });
    let place = |key: &str| places.get(key).copied().context("unknown message");

    let with_vectors = match &data.vectors {
        Some(path) => {
            let model = Arc::new(table(&data, path)?);
            Some(brain.conversation_index_with(Visibility::Public, &ctx, model)?)
        }
        None => None,
    };

    let mut answers = Vec::new();
    for question in &data.questions {
        let ranks = index.conversations(question, usize::MAX)?;
        let conversations = ranks
            .iter()
            .map(|r| Ok(r.conversation.parse::<usize>()?))
            .collect::<Result<Vec<_>>>()?;
        let mut selected = Vec::new();
        let mut earlier = Vec::new();
        let mut similar = Vec::new();
        let mut dated = Vec::new();
        let mut dialogue = Vec::new();
        let mut times = Vec::new();
        for &(messages, bytes) in &data.budgets {
            let start = Instant::now();
            let found = brain.recall_conversation(
                question,
                Visibility::Public,
                &ctx,
                Some(&index),
                messages,
                bytes,
            )?;
            let conversation_ms = millis(start);
            ensure!(found.reused_index, "index was not reused");
            let hits = found.hits.iter().map(|h| place(&h.key));
            selected.push(hits.collect::<Result<Vec<_>>>()?);
            let find = |index: &ConversationIndex| -> Result<Vec<usize>> {
                let hits = index.search(question, messages, bytes)?;
                hits.iter().map(|h| place(&h.key)).collect()
            };
            earlier.push(find(&first_rule)?);
            if let Some(index) = &with_dates {
                dated.push(find(index)?);
            }
            if let Some(index) = &with_vectors {
                similar.push(find(index)?);
            }

            let start = Instant::now();
            let found =
                brain.recall_dialogue(question, Visibility::Public, &ctx, messages, bytes)?;
            times.push([conversation_ms, millis(start)]);
            let turns = found.iter().map(|t| place(&t.memory.key));
            dialogue.push(turns.collect::<Result<Vec<_>>>()?);
        }
        let mut answer = json!({"conversations": conversations, "selected": selected,
                                "first_rule": earlier, "with_vectors": similar,
                                "dialogue": dialogue, "ms": times});
        if data.dates {
            answer["with_dates"] = json!(dated);
        }
        answers.push(answer);
    }
    // The delivered turn must contain exactly what the search selected.
    if let (Some(question), Some(&(messages, bytes))) =
        (data.questions.first(), data.budgets.first())
    {
        let request = TurnRequest::query(question, Visibility::Public).with_context(ctx.clone());
        let turn = brain
            .prepare_turn(&request)
            .with_conversations(&index, messages, bytes)
            .deliver()?;
        let keys: Vec<_> = turn
            .turn
            .hits
            .iter()
            .map(|h| place(&h.key))
            .collect::<Result<_>>()?;
        ensure!(
            json!(keys) == answers[0]["selected"][0],
            "delivery differs from search"
        );
        ensure!(turn.turn.receipt.delivered.len() == keys.len() && turn.reused_conversation_index);
    }
    Ok(json!({"answers": answers, "ingest_ms": ingest, "index_ms": build}))
}

fn main() -> Result<()> {
    ensure!(
        std::env::args().len() == 1,
        "usage: conversation_replay < histories.jsonl"
    );
    let mut out = io::stdout().lock();
    for (i, line) in io::stdin().lock().lines().enumerate() {
        let data = serde_json::from_str(&line?)?;
        let result = replay(data).with_context(|| format!("history {i}"))?;
        writeln!(out, "{result}")?;
        out.flush()?;
    }
    Ok(())
}
