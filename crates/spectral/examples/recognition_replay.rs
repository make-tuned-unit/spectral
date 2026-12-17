//! Replay without questions or labels. One independent pair of ephemeral
//! brains per conversation. See scripts/recognition_clock.py.
use anyhow::{ensure, Result};
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::json;
use spectral::{Brain, RecognitionContext, RememberOpts, TurnRequest, Visibility::Public};
use std::io::{self, Write};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Session {
    start: DateTime<Utc>,
    messages: Vec<String>,
}

fn load(brain: &Brain, index: usize, session: &Session) -> Result<()> {
    let name = format!("s{index}");
    for (j, text) in session.messages.iter().enumerate() {
        let linked = index % 2 == 1;
        brain.remember_with(
            &format!("{name}-{j}"),
            text,
            RememberOpts {
                visibility: Public,
                created_at: Some(session.start + Duration::nanoseconds(j as i64)),
                episode_id: Some(if linked {
                    format!("e{index}")
                } else {
                    name.clone()
                }),
                session_id: linked.then(|| name.clone()),
                ..Default::default()
            },
        )?;
    }
    Ok(())
}

fn replay(sessions: Vec<Session>, out: &mut impl Write) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let all = Brain::open(dir.path().join("full"))?;
    let prefix = Brain::open(dir.path().join("prefix"))?;
    ensure!(sessions
        .windows(2)
        .all(|p| p[0].start + Duration::seconds(1) < p[1].start));
    for (i, session) in sessions.iter().enumerate() {
        load(&all, i, session)?;
    }
    for (i, session) in sessions.iter().enumerate() {
        let ctx = RecognitionContext::empty()
            .with_session(format!("s{i}"))
            .with_now(session.start + Duration::seconds(1));
        let previous = prefix.episode_index(Public, &ctx)?;
        let mut records = Vec::new();
        let mut windows = Vec::new();
        for chunk in session.messages.chunks(16) {
            let cues: Vec<_> = chunk.iter().map(String::as_str).collect();
            let request = TurnRequest {
                query: None,
                observations: &cues,
                visibility: Public,
                context: ctx.clone(),
                policy: Default::default(),
            };
            let use_history = cues.iter().any(|s| *s != cues[0]);
            let plan = all.prepare_turn(&request);
            let delivery = if use_history {
                plan.with_history()
            } else {
                plan
            }
            .deliver()?;
            ensure!(delivery.turn.receipt.delivered.is_empty() && delivery.turn.hits.is_empty());
            ensure!(delivery.turn.recognition.len() == cues.len());
            if use_history {
                let expected = previous.compare(&cues);
                windows.push([delivery.episodes() == expected, expected.is_some()]);
            }
            for (cue, result) in cues.iter().zip(delivery.turn.recognition.iter()) {
                let reference = prefix.recognize_scoped(cue, Public)?;
                let unrestricted = all.recognize_scoped(cue, Public)?;
                let digest = |r| -> Result<String> {
                    Ok(blake3::hash(&serde_json::to_vec(r)?).to_hex().to_string())
                };
                records.push(json!({
                    "prefix":digest(&reference)?, "scoped":digest(result)?,
                    "unrestricted":digest(&unrestricted)?,
                    "same_verdict":result.verdict==reference.verdict,
                    "unrestricted_same_verdict":unrestricted.verdict==reference.verdict
                }));
            }
        }
        writeln!(
            out,
            "{}",
            json!({"session":i,"windows":windows,"records":records})
        )?;
        out.flush()?;
        load(&prefix, i, session)?;
    }
    ensure!(all.count_retrieval_events()? == 0 && prefix.count_retrieval_events()? == 0);
    Ok(())
}

fn main() -> Result<()> {
    let conversations: Vec<Vec<Session>> = serde_json::from_reader(io::stdin().lock())?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    for conversation in conversations {
        replay(conversation, &mut out)?;
    }
    Ok(())
}
