//! Timed replay of a visible exchange index on the Mem2Act development inputs.
//! No labels are read. Compare each digest before interpreting paired latencies.
use anyhow::{ensure, Result};
use chrono::DateTime;
use serde::Deserialize;
use serde_json::json;
use spectral::Visibility::Public;
use spectral_ingest::document::{
    ConversationIndex, ConversationQuery, ConversationRow, OperationCue,
};
use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::time::Instant;

#[derive(Deserialize)]
struct Message {
    key: String,
    episode: String,
    text: String,
}
#[derive(Deserialize)]
struct Request {
    key: String,
    text: String,
    #[serde(default)]
    events: Vec<(String, String)>,
}

fn load<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Vec<T>> {
    BufReader::new(std::fs::File::open(path)?)
        .lines()
        .map(|line| Ok(serde_json::from_str(&line?)?))
        .collect()
}
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let root = std::path::PathBuf::from(args.next().expect("path to operations-dev/inputs"));
    ensure!(args.next().is_none());
    let messages: Vec<Message> = load(&root.join("history.jsonl"))?;
    let requests: Vec<Request> = load(&root.join("queries.jsonl"))?;
    ensure!(!messages.is_empty() && !requests.is_empty());
    let rows = messages
        .iter()
        .enumerate()
        .map(|(i, m)| ConversationRow {
            key: &m.key,
            text: &m.text,
            conversation: Some(&m.episode),
            at: DateTime::from_timestamp(i as i64, 0),
        })
        .collect();
    let index = ConversationIndex::build_scoped(rows, Public)?;
    let rejected = HashSet::new();
    for (i, q) in requests.iter().enumerate() {
        let cue = if let Some(((kind, name), fields)) = q.events.split_first() {
            ensure!(kind == "operation" && fields.iter().all(|(k, _)| k == "input"));
            let fields: Vec<_> = fields.iter().map(|(_, s)| s.as_str()).collect();
            Some(OperationCue::new(name, &fields).expect("empty operation"))
        } else {
            None
        };
        let search = |linked| {
            let mut query = ConversationQuery::new(&q.text)
                .with_echoed_details()
                .with_exchange_bm25();
            if let Some(op) = &cue {
                query = query.with_operation(op);
            }
            if linked {
                query = query.with_clarifications().with_tool_followups();
            }
            index.exchange_pool(&query, 6, 6000, 128, &rejected)
        };
        if i == 0 {
            search(false)?;
            search(true)?;
        }
        // Alternate the two query plans and keep formatting outside the timer.
        for linked in [i % 2 == 0, i % 2 != 0] {
            let start = Instant::now();
            let hits = search(linked)?;
            let ns = start.elapsed().as_nanos();
            let digest = blake3::hash(format!("{hits:?}").as_bytes());
            let answers = hits.iter().filter(|h| h.clarification.is_some()).count();
            let follow = hits.iter().filter(|h| h.followup.is_some()).count();
            println!(
                "{}",
                json!({"key":q.key,"linked":linked,"ns":ns,"digest":digest.to_hex().to_string(),"hits":hits.len(),"clarification":answers,"followup":follow})
            );
        }
    }
    Ok(())
}
