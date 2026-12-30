//! Offline companion to scripts/check_workflow_windows.py. Only the anonymous
//! event labels and their roles enter the temporary fixture. The evaluator
//! retains the answers and never sends them to the workflow reader.
use anyhow::{ensure, Result};
use chrono::{Duration, Utc};
use rusqlite::params;
use serde::Deserialize;
use serde_json::json;
use spectral::{
    Brain, RecognitionContext, Visibility::Public, WorkflowComparison, WorkflowConfig,
    WorkflowEvent,
};
use std::io::{self, BufRead};

type Event = (bool, String);

#[derive(Deserialize)]
struct Probe {
    events: Vec<Event>,
    window: [String; 3],
}

// Control for how much the last cue alone explains. Include unfinished runs.
fn last_only<'a>(past: &WorkflowComparison<'a>, last: &str) -> Option<&'a str> {
    let matches = |steps: &[spectral::RoutineEpisodeStep]| {
        steps.last().is_some_and(|s| s.memory.content == last)
    };
    let mut total = past.unfinished.iter().filter(|u| matches(u)).count();
    let mut best = (0, None);
    for branch in &past.branches {
        let count = branch.witnesses.iter().filter(|w| matches(w.prior)).count();
        total += count;
        if count > best.0 {
            best = (count, Some(branch.action));
        }
    }
    best.1.filter(|_| best.0 >= 2 && best.0 > total / 2)
}

fn main() -> Result<()> {
    let mut input = io::stdin().lock().lines();
    let runs: usize = input.next().expect("expected a case count")?.parse()?;
    let root = tempfile::tempdir()?;
    let brain = Brain::open(root.path())?;
    let epoch = "2000-01-01T00:00:00Z".parse::<chrono::DateTime<Utc>>()?;
    // Bulk-load the fixture into a disposable database. Use event order for
    // the synthetic clock, including ties resolved by the data preparation.
    {
        let mut conn = rusqlite::Connection::open(root.path().join("memory.db"))?;
        let tx = conn.transaction()?;
        let mut insert = tx.prepare(
            "INSERT INTO memories(id,key,content,wing,episode_id,created_at,updated_at,visibility)
             VALUES (?1,?1,?2,?3,?4,?5,?5,'public')",
        )?;
        for i in 0..runs {
            let events: Vec<Event> = serde_json::from_str(&input.next().expect("expected case")?)?;
            for (j, (act, text)) in events.iter().enumerate() {
                let at = epoch + Duration::seconds(j as i64);
                insert.execute(params![
                    format!("{i}-{j}"),
                    text,
                    if *act { "act" } else { "obs" },
                    i.to_string(),
                    at.to_rfc3339()
                ])?;
            }
        }
        drop(insert);
        tx.commit()?;
    }
    let probes = input
        .map(|s| Ok(serde_json::from_str::<Probe>(&s?)?))
        .collect::<Result<Vec<_>>>()?;
    let ctx = RecognitionContext::empty()
        .with_session("test")
        .with_now(epoch + Duration::days(365));
    for config in [WorkflowConfig::default(), WorkflowConfig::latest_action()] {
        let index = brain.workflow_index_with(Public, &ctx, "obs", "act", config)?;
        ensure!(index.episodes() == runs, "lost runs during import");
        for probe in &probes {
            let events = probe
                .events
                .iter()
                .map(|(act, text)| {
                    if *act {
                        WorkflowEvent::Action(text)
                    } else {
                        WorkflowEvent::Observation(text)
                    }
                })
                .collect::<Vec<_>>();
            let Some(past) = index.compare(&events)? else {
                println!("null");
                continue;
            };
            let [a, b, c] = &probe.window;
            let window = [a.as_str(), b.as_str(), c.as_str()];
            let joint = past.replay(&window, 1).expect("valid window");
            let last = joint.windows[0].majority.map(|m| m.action);
            ensure!(last == last_only(&past, window[2]), "final cue mismatch");
            let full = joint.windows.last().unwrap();
            ensure!(
                full.episodes == joint.episodes()
                    && full.unfinished == joint.unfinished.len()
                    && full.majority.map(|m| (m.action, m.votes))
                        == joint.majority().map(|b| (b.action, b.witnesses.len())),
                "window mismatch"
            );
            println!(
                "{}",
                json!([
                    joint.workflow_leader,
                    joint.workflow_majority,
                    last,
                    joint.majority().map(|b| b.action),
                    joint.considered,
                    joint.episodes()
                ])
            );
        }
    }
    Ok(())
}
