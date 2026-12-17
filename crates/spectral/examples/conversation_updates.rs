//! Check and time index updates on real histories, in the format read by
//! conversation_replay. Save the last messages one at a time, as a running
//! agent would. After each one, the updated index must answer every question
//! exactly as a fresh index does.
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::json;
use spectral::{Brain, ConversationIndex, RecognitionContext, RememberOpts, Visibility};
use std::io::{self, BufRead};
use std::time::Instant;

#[derive(Deserialize)]
struct Session {
    start: DateTime<Utc>,
    texts: Vec<String>,
}

#[derive(Deserialize)]
struct History {
    sessions: Vec<Session>,
    questions: Vec<String>,
}

fn millis<T>(times: &mut Vec<f64>, work: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let out = work();
    times.push(start.elapsed().as_secs_f64() * 1e3);
    out
}

fn median(mut times: Vec<f64>) -> f64 {
    times.sort_by(f64::total_cmp);
    times[times.len() / 2]
}

fn same(a: &ConversationIndex, b: &ConversationIndex, questions: &[String]) -> Result<()> {
    for q in questions {
        ensure!(
            a.search(q, usize::MAX, usize::MAX)? == b.search(q, usize::MAX, usize::MAX)?
                && a.conversations(q, usize::MAX)? == b.conversations(q, usize::MAX)?,
            "an updated index differs from a fresh one"
        );
    }
    Ok(())
}

fn main() -> Result<()> {
    let usage = "usage: conversation_updates MESSAGES < histories.jsonl";
    let arrivals: usize = std::env::args().nth(1).context(usage)?.parse()?;
    ensure!(arrivals > 0, usage);
    for line in io::stdin().lock().lines() {
        let data: History = serde_json::from_str(&line?)?;
        let dir = tempfile::tempdir()?;
        let brain = Brain::open(dir.path())?;
        let mut messages = Vec::new();
        for (session, s) in data.sessions.iter().enumerate() {
            for (i, text) in s.texts.iter().enumerate() {
                messages.push((session, s.start + Duration::seconds(i as i64), text));
            }
        }
        let save = |i: usize| {
            let (session, at, text) = messages[i];
            let opts = RememberOpts {
                visibility: Visibility::Public,
                episode_id: Some(format!("{session:06}")),
                created_at: Some(at),
                ..Default::default()
            };
            brain.remember_with(&format!("m{i:06}"), text, opts)
        };
        let clock = |i: usize| {
            let end = messages[..=i].iter().map(|m| m.1).max();
            RecognitionContext::empty().with_now(end.expect("not empty") + Duration::seconds(1))
        };
        ensure!(messages.len() > arrivals, "too few messages");
        let first = messages.len() - arrivals;
        for i in 0..first {
            save(i)?;
        }
        let mut index = brain.conversation_index(Visibility::Public, &clock(first - 1))?;
        let (mut update, mut fresh, mut stale, mut ready) = (vec![], vec![], vec![], vec![]);
        let question = data.questions.first().context("no questions")?;
        for i in first..messages.len() {
            save(i)?;
            let now = clock(i);
            let ask = |index: &ConversationIndex| {
                brain.recall_conversation(question, Visibility::Public, &now, Some(index), 40, 6000)
            };
            ensure!(!millis(&mut stale, || ask(&index))?.reused_index);
            let changes = millis(&mut update, || {
                brain.refresh_conversation_index(&mut index, &now)
            })?;
            ensure!((changes.added, changes.removed) == (1, 0), "{changes:?}");
            ensure!(millis(&mut ready, || ask(&index))?.reused_index);
            let built = millis(&mut fresh, || {
                brain.conversation_index(Visibility::Public, &now)
            })?;
            same(&index, &built, &data.questions)?;
        }
        // Forget the newest messages again. Both indexes must agree.
        for i in (first..messages.len()).step_by(7) {
            brain.forget(&format!("m{i:06}"))?;
            let now = clock(messages.len() - 1);
            let changes = brain.refresh_conversation_index(&mut index, &now)?;
            ensure!((changes.added, changes.removed) == (0, 1), "{changes:?}");
            let built = brain.conversation_index(Visibility::Public, &now)?;
            same(&index, &built, &data.questions)?;
        }
        println!(
            "{}",
            json!({"messages": messages.len(), "arrivals": arrivals, "median_ms": {
                "fresh_index": median(fresh), "update": median(update),
                "search_with_old_index": median(stale), "search_with_ready_index": median(ready)}})
        );
    }
    Ok(())
}
