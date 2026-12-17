//! Measure cited delivery on a fresh public episode, accepting one query index per line.
//! Emit timings and source positions only. Keep diagnostics outside the delivery timer.
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::json;
use spectral::{
    turn::passages::{PassageModel, PassagePacking},
    Brain, CalendarMode, RecognitionContext, RememberOpts, TurnRequest, Visibility,
};
use spectral_ingest::sqlite_store::SqliteStore;
use std::{
    collections::HashMap,
    fs,
    io::{self, BufRead, Write},
    time::Instant,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Meeting {
    start: DateTime<Utc>,
    texts: Vec<String>,
    questions: Vec<String>,
}

fn main() -> Result<()> {
    let path = std::env::args_os().nth(1).context("passage_timing MODEL")?;
    let model = PassageModel::from_bytes(&fs::read(path)?).context("invalid model")?;
    let mut commands = io::stdin().lock().lines();
    let input: Meeting = serde_json::from_str(&commands.next().context("missing meeting")??)?;
    let dir = tempfile::tempdir()?;
    let mut ids = HashMap::new();
    {
        let writer = Brain::open(dir.path())?;
        for (i, text) in input.texts.iter().enumerate() {
            let key = blake3::hash(&i.to_le_bytes()).to_hex().to_string();
            let saved = writer.remember_with(
                &key,
                text,
                RememberOpts {
                    visibility: Visibility::Public,
                    episode_id: Some("s0".into()),
                    created_at: Some(input.start + Duration::seconds(i as i64)),
                    ..Default::default()
                },
            )?;
            ensure!(
                saved.derivation_warnings.is_empty() && ids.insert(saved.memory_id, i).is_none()
            );
        }
    }
    let brain = Brain::open(dir.path())?;
    let store = SqliteStore::open(&dir.path().join("memory.db"))?;
    let ctx = RecognitionContext::empty()
        .with_now(input.start + Duration::seconds(input.texts.len() as i64));
    println!("ready");
    io::stdout().flush()?;
    for line in commands {
        let i: usize = line?.parse()?;
        let q = input.questions.get(i).context("unknown question")?;
        let request = TurnRequest::query(q, Visibility::Public).with_context(ctx.clone());
        let start = Instant::now();
        let (ev, block) = brain
            .prepare_turn(&request)
            .with_passages(&model, PassagePacking::Spread)
            .deliver_cited_dialogue(40, 6000, CalendarMode::WithHints)?;
        let total = start.elapsed().as_nanos();

        // Independent repeats on the same episode. These are warm diagnostics
        // and cannot be added together to estimate the full delivery time.
        let start = Instant::now();
        let windows = store.dialogue_windows(&ev.turn.hits, Visibility::Public, ctx.now)?;
        let read = start.elapsed().as_nanos();
        let start = Instant::now();
        let check = model.select(q, &windows, 40, 6000, PassagePacking::Spread);
        let rank = start.elapsed().as_nanos();
        ensure!(check == ev.dialogue);
        let mut selected = Vec::new();
        for (j, t) in ev.dialogue.iter().enumerate() {
            let n = j + 1;
            let pos = ids[&t.memory.id];
            ensure!(input.texts[pos] == t.memory.content);
            ensure!(block.source(n) == Some(&t.memory) && block.via(n) == t.via.as_deref());
            let via = if let Some(anchor) = &t.via {
                ensure!(block.feedback_key(n).is_none());
                ensure!(ev.turn.hits.iter().any(|hit| &hit.id == anchor));
                Some(ids[anchor])
            } else {
                ensure!(ev.turn.receipt.delivered_key(&t.memory.key));
                ensure!(block.feedback_key(n) == Some(t.memory.key.as_str()));
                None
            };
            selected.push((pos, via));
        }
        println!("{}", json!([selected, [total, read, rank]]));
        io::stdout().flush()?;
    }
    ensure!(brain.count_retrieval_events()? == 0);
    Ok(())
}
