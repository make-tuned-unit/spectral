//! Train from reviewed passage memberships or replay a ranked delivery.
//! The prediction path accepts no annotations.
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use spectral::{
    turn::passages::{PassageCues, PassageExample, PassageModel, PassagePacking},
    DialogueTurn, EncounterMemory,
};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, BufRead, Write},
    path::Path,
};

const MODES: [(&str, PassageCues); 3] = [
    ("individual", PassageCues::Individual),
    ("literal", PassageCues::Literal),
    ("neighborhood", PassageCues::Neighborhood),
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Training {
    texts: Vec<String>,
    queries: Vec<Reviewed>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reviewed {
    question: String,
    ranked: Vec<usize>,
    accepted: Vec<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    texts: Vec<String>,
    queries: Vec<Query>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    question: String,
    ranked: Vec<usize>,
    bm25: Vec<usize>,
}

// A meeting has one session with a strictly ordered synthetic clock.
// Construct windows independently of the store for the offline checks.
fn windows(texts: &[String], positions: &[usize]) -> Result<Vec<Vec<DialogueTurn>>> {
    ensure!(
        positions.len() <= 40 && positions.iter().collect::<HashSet<_>>().len() == positions.len()
    );
    positions
        .iter()
        .map(|&i| {
            ensure!(i < texts.len());
            let group = (i.saturating_sub(8)..(i + 9).min(texts.len()))
                .map(|j| {
                    let memory = EncounterMemory {
                        id: j.to_string(),
                        key: j.to_string(),
                        content: texts[j].clone(),
                        created_at: None,
                        source: None,
                        visibility: "public".into(),
                    };
                    DialogueTurn {
                        memory,
                        via: (i != j).then(|| i.to_string()),
                    }
                })
                .collect();
            Ok(group)
        })
        .collect()
}
fn train(cues: PassageCues, passes: usize) -> Result<()> {
    let mut examples = Vec::new();
    for raw in io::stdin().lock().lines() {
        let meeting: Training = serde_json::from_str(&raw?)?;
        for q in meeting.queries {
            ensure!(q.accepted.iter().all(|&i| i < meeting.texts.len()));
            let labels = q.accepted.into_iter().map(|i| i.to_string()).collect();
            if let Some(x) = PassageExample::new(
                &q.question,
                &windows(&meeting.texts, &q.ranked)?,
                &labels,
                cues,
            ) {
                examples.push(x);
            }
        }
    }
    let model = PassageModel::fit(&examples, passes).context("empty fit")?;
    io::stdout().write_all(&model.to_bytes())?;
    Ok(())
}

fn load(folder: &Path, name: &str) -> Result<PassageModel> {
    PassageModel::from_bytes(&fs::read(folder.join(format!("{name}.model")))?)
        .context("invalid model")
}
fn positions(order: Vec<DialogueTurn>) -> Result<Vec<(usize, Option<usize>)>> {
    order
        .into_iter()
        .map(|t| Ok((t.memory.id.parse()?, t.via.map(|v| v.parse()).transpose()?)))
        .collect()
}

fn predict(input: Input, models: &[PassageModel]) -> Result<Value> {
    let mut results = Vec::new();
    for q in input.queries {
        let mut row = serde_json::Map::new();
        let groups = windows(&input.texts, &q.ranked)?;
        for ((name, _), model) in MODES.iter().zip(models) {
            let order = model.select(&q.question, &groups, 40, 6000, PassagePacking::Spread);
            row.insert(name.to_string(), json!(positions(order)?));
        }
        let model = models.last().context("missing neighborhood model")?;
        let raw = model.select(&q.question, &groups, 40, 6000, PassagePacking::Ranked);
        row.insert("ranked".into(), json!(positions(raw)?));
        let bm = windows(&input.texts, &q.bm25)?;
        let reranked = model.select(&q.question, &bm, 40, 6000, PassagePacking::Spread);
        row.insert("bm25_neighborhood".into(), json!(positions(reranked)?));
        results.push(Value::Object(row));
    }
    Ok(Value::Array(results))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Live {
    start: DateTime<Utc>,
    texts: Vec<String>,
    questions: Vec<String>,
}

fn live(input: Live, model: &PassageModel) -> Result<Value> {
    use spectral::{
        Brain, CalendarMode, RecognitionContext, RememberOpts, TurnRequest, Visibility,
    };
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
    let ctx = RecognitionContext::empty()
        .with_now(input.start + Duration::seconds(input.texts.len() as i64));
    let mut results = Vec::new();
    for q in input.questions {
        let request = TurnRequest::query(&q, Visibility::Public).with_context(ctx.clone());
        let mut full = Vec::new();
        for limit in [40, 6] {
            let (ev, block) = brain
                .prepare_turn(&request)
                .with_passages(model, PassagePacking::Spread)
                .deliver_cited_dialogue(limit, 6000, CalendarMode::WithHints)?;
            let mut selected = Vec::new();
            let mut bytes = 0;
            for (j, t) in ev.dialogue.iter().enumerate() {
                let n = j + 1;
                ensure!(block.source(n) == Some(&t.memory) && block.via(n) == t.via.as_deref());
                let position = ids[&t.memory.id];
                ensure!(input.texts[position] == t.memory.content);
                let parent = if let Some(via) = block.via(n) {
                    ensure!(block.feedback_key(n).is_none());
                    ensure!(ev.turn.hits.iter().any(|hit| hit.id == via));
                    Some(ids[via])
                } else {
                    ensure!(
                        ev.turn.receipt.delivered_key(&t.memory.key)
                            && block.feedback_key(n) == Some(t.memory.key.as_str())
                    );
                    None
                };
                bytes += t.memory.content.len() + 1;
                selected.push((position, parent));
            }
            ensure!(bytes <= 6000 && selected.len() <= limit);
            if limit == 40 {
                full = selected;
            } else {
                ensure!(selected == full[..full.len().min(6)]);
            }
        }
        results.push(full);
    }
    ensure!(brain.count_retrieval_events()? == 0);
    Ok(json!(results))
}

fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    match args.as_slice() {
        [cmd, mode, n] if cmd == "--train" => {
            let (_, cues) = MODES
                .into_iter()
                .find(|(name, _)| name == mode)
                .context("unknown cue mode")?;
            train(cues, n.parse()?)
        }
        [cmd, folder] if cmd == "--predict" || cmd == "--live" => {
            let models = MODES
                .iter()
                .map(|(name, _)| load(Path::new(folder), name))
                .collect::<Result<Vec<_>>>()?;
            for line in io::stdin().lock().lines() {
                let s = line?;
                let v = if cmd == "--predict" {
                    predict(serde_json::from_str(&s)?, &models)?
                } else {
                    live(
                        serde_json::from_str(&s)?,
                        models.last().context("no model")?,
                    )?
                };
                println!("{v}");
            }
            Ok(())
        }
        _ => {
            anyhow::bail!("meeting_passages --train CUES EPOCHS | --predict FOLDER | --live FOLDER")
        }
    }
}
