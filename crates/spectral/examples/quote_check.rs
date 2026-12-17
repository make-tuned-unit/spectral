//! Check one reader answer against one delivered message. See scripts/scene_score.py.
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use spectral::{
    extraction::{citation::CitationModel, Selection, SpanModel},
    quotation::DialogueLine,
    turn::ReplyRanking,
    Brain, CalendarMode, RecognitionContext, RememberOpts, TurnRequest, Visibility,
};
use std::collections::HashMap;
use std::io::{self, BufRead};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    content: String,
    reply: String,
    finished: bool,
}

fn check(line: DialogueLine<'_>, reply: &str, finished: bool) -> Value {
    let reply = reply.trim();
    if !finished {
        return json!({"kind":"unfinished"});
    }
    if reply.is_empty() || reply == "UNKNOWN" {
        return json!({"kind":"abstained"});
    }
    let (kind, hit) = if reply == "SPEAKER" || reply == line.speaker().text {
        ("speaker", line.speaker())
    } else if let Some(hit) = line.quote(reply) {
        ("statement", hit)
    } else {
        return json!({"kind":"unmatched"});
    };
    json!({"kind": kind, "span": hit.span})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scene {
    start: DateTime<Utc>,
    texts: Vec<String>,
    questions: Vec<Question>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    question: String,
    replies: [Option<Answer>; 2],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    reply: String,
    finished: bool,
}

// Rebuild the same single-session scenes as evidence_replay. Do not pass
// expected positions or reference answers into the live turn.
fn replay(
    scene: Scene,
    model: Option<&SpanModel>,
    selector: Option<&CitationModel>,
) -> Result<Value> {
    let dir = tempfile::tempdir()?;
    let mut positions = HashMap::new();
    {
        let writer = Brain::open(dir.path())?;
        for (i, text) in scene.texts.iter().enumerate() {
            let key = blake3::hash(&i.to_le_bytes()).to_hex().to_string();
            let saved = writer.remember_with(
                &key,
                text,
                RememberOpts {
                    visibility: Visibility::Public,
                    episode_id: Some("s0".into()),
                    created_at: Some(scene.start + Duration::seconds(i as i64)),
                    ..Default::default()
                },
            )?;
            ensure!(saved.derivation_warnings.is_empty());
            ensure!(positions.insert(saved.memory_id, i).is_none());
        }
    }
    let brain = Brain::open(dir.path())?;
    let now = scene.start + Duration::seconds(scene.texts.len() as i64);
    let ctx = RecognitionContext::empty().with_now(now);
    let mut rows = Vec::new();
    for q in scene.questions {
        let request = TurnRequest::query(&q.question, Visibility::Public).with_context(ctx.clone());
        if let Some(selector) = selector {
            ensure!(
                q.replies.iter().all(Option::is_none),
                "unexpected reader reply"
            );
            let (turn, block) = brain
                .prepare_turn(&request)
                .with_reply_ranking(ReplyRanking::LocalIdf)
                .deliver_cited_dialogue(6, 6000, CalendarMode::WithHints)?;
            let mut order = Vec::new();
            let mut neighbors = Vec::new();
            for (i, t) in turn.dialogue.iter().enumerate() {
                ensure!(block.source(i + 1) == Some(&t.memory));
                let position = positions.get(&t.memory.id).context("unexpected source")?;
                ensure!(scene.texts[*position] == t.memory.content);
                ensure!(block.via(i + 1) == t.via.as_deref());
                ensure!(block.feedback_key(i + 1).is_none() == t.via.is_some());
                neighbors.push(t.via.is_some());
                order.push(*position);
            }
            let selected =
                block.choose_span(&q.question, selector, model.context("missing reader")?);
            let output = if let Some(v) = selected {
                let source = block.source(v.number).context("unknown citation")?;
                let p = &v.prediction;
                ensure!(source.content.get(p.quote.span.clone()) == Some(p.quote.text));
                let choice = match p.selection {
                    Selection::Speaker => (0, 0),
                    Selection::Words { first, last } => (first, last),
                };
                json!({"number":v.number, "share":v.source_ppm(),
                    "answer":{"choice":choice,"mass":p.mass_ppm(),"span":p.quote.span}})
            } else {
                Value::Null
            };
            rows.push(json!({"order":order,"neighbors":neighbors,"selected":output}));
            continue;
        }
        let mut pair = Vec::new();
        for (mode, result) in [ReplyRanking::Combined, ReplyRanking::LocalIdf]
            .into_iter()
            .zip(q.replies)
        {
            let (_, block) = brain
                .prepare_turn(&request)
                .with_reply_ranking(mode)
                .deliver_cited_dialogue(6, 6000, CalendarMode::WithHints)?;
            let Some(source) = block.source(1) else {
                ensure!(result.is_none());
                pair.push(Value::Null);
                continue;
            };
            let index = positions.get(&source.id).context("unexpected source")?;
            ensure!(scene.texts[*index] == source.content);
            ensure!(block.via(1).is_none() || block.feedback_key(1).is_none());
            if let Some(model) = model {
                ensure!(result.is_none(), "unexpected reader reply");
                let selected = block.predict_span(&q.question, 1, model).map(|p| {
                    let choice = match p.selection {
                        Selection::Speaker => (0, 0),
                        Selection::Words { first, last } => (first, last),
                    };
                    json!({"choice": choice, "span": p.quote.span, "mass": p.mass_ppm()})
                });
                pair.push(json!([index, selected]));
                continue;
            }
            let line = block.dialogue_line(1).context("unlabelled statement")?;
            let answer = result.context("missing reader reply")?;
            pair.push(json!([index, check(line, &answer.reply, answer.finished)]));
        }
        rows.push(Value::Array(pair));
    }
    ensure!(brain.count_retrieval_events()? == 0);
    Ok(json!(rows))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    content: String,
    first: usize,
    last: usize,
}

fn selection(input: Choice) -> Result<Value> {
    let line = DialogueLine::parse(&input.content).context("missing speaker")?;
    let hit = if (input.first, input.last) == (0, 0) {
        Some(line.speaker())
    } else {
        line.words(input.first, input.last)
    };
    Ok(json!({"numbered":line.numbered_statement(),"span":hit.map(|h|h.span)}))
}

fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let mut selector = None;
    let model = match args.as_slice() {
        [flag, lookup, path] if flag == "--live-selector" => {
            selector = Some(
                CitationModel::from_bytes(&std::fs::read(lookup)?).context("invalid selector")?,
            );
            Some(SpanModel::from_bytes(&std::fs::read(path)?).context("invalid model")?)
        }
        [flag, path] if flag == "--live-model" => {
            Some(SpanModel::from_bytes(&std::fs::read(path)?).context("invalid model")?)
        }
        [] => None,
        [flag] if flag == "--live" || flag == "--words" => None,
        _ => anyhow::bail!(
            "usage: quote_check [--live|--words|--live-model MODEL|--live-selector SELECTOR MODEL]"
        ),
    };
    for line in io::stdin().lock().lines() {
        let raw = line?;
        let result = if args == ["--live"] || model.is_some() {
            replay(
                serde_json::from_str(&raw)?,
                model.as_ref(),
                selector.as_ref(),
            )?
        } else if args == ["--words"] {
            selection(serde_json::from_str(&raw)?)?
        } else {
            let input: Proposal = serde_json::from_str(&raw)?;
            let source = DialogueLine::parse(&input.content).context("expected a speaker label")?;
            check(source, &input.reply, input.finished)
        };
        println!("{result}");
    }
    Ok(())
}
