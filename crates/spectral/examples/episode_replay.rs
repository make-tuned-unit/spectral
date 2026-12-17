//! Reader for scripts/episode_replay.py. Bulk-load historical events into
//! the primary database only. No gold successors or test case IDs enter.
use anyhow::{ensure, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::{json, Value};
use spectral::{Brain, Continuations, RecognitionContext, Visibility};
use std::io::{self, Write};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Replay {
    cutoff: DateTime<Utc>,
    // Historical events in export order as (activity, time).
    histories: Vec<Vec<(String, String)>>,
    windows: Vec<Vec<String>>,
}

fn summary(set: &Continuations<'_>) -> Value {
    // Expose one concrete source per outcome so an independent scorer can
    // verify the match and the immediate successor against the input log.
    let branches: Vec<_> = set
        .branches
        .iter()
        .map(|branch| {
            let source = branch.witnesses[0];
            json!([branch.content, branch.witnesses.len(), source.next.key])
        })
        .collect();
    json!({
        "steps": set.matched_steps,
        "episodes": set.episodes(),
        "majority": set.majority().map(|b| b.content),
        "branches": branches,
        "conflicts": set.conflicts.len(),
        "unfinished": set.unfinished.len()
    })
}

fn followups(set: &Continuations<'_>) -> Value {
    Value::Array(
        set.recorded_follow_ups()
            .map(|actual| {
                let e = set.check_follow_up(actual).expect("enumerated follow-up");
                json!([
                    actual,
                    format!("{:?}", e.basis),
                    e.seen_in,
                    e.votes,
                    e.witness.next.key
                ])
            })
            .collect(),
    )
}

fn main() -> Result<()> {
    let render = if std::env::args().any(|arg| arg == "--follow-ups") {
        followups
    } else {
        summary
    };
    let input: Replay = serde_json::from_reader(io::stdin().lock())?;
    let tmp = tempfile::tempdir()?;
    let brain = Brain::open(tmp.path())?;
    let mut db = Connection::open(tmp.path().join("memory.db"))?;
    let tx = db.transaction()?;
    {
        let mut insert = tx.prepare(
            "INSERT INTO memories (id, key, episode_id, content, created_at, visibility)
             VALUES (?1, ?1, ?2, ?3, ?4, 'public')",
        )?;
        for (i, history) in input.histories.iter().enumerate() {
            for (j, (text, time)) in history.iter().enumerate() {
                ensure!(
                    time.parse::<DateTime<Utc>>()? < input.cutoff,
                    "future observation"
                );
                insert.execute(params![format!("{i}:{j}"), format!("{i:08}"), text, time])?;
            }
        }
    }
    tx.commit()?;
    let ctx = RecognitionContext::empty().with_now(input.cutoff);
    let index = brain.episode_index(Visibility::Public, &ctx)?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    for window in input.windows {
        let cues: Vec<_> = window.iter().map(String::as_str).collect();
        let comparison = index.compare(&cues).map(|result| {
            json!({
                "cue": render(&result.cue),
                "sequence": result.sequence.as_ref().map(render),
            })
        });
        writeln!(out, "{}", serde_json::to_string(&comparison)?)?;
    }
    out.flush()?;
    Ok(())
}
