//! Label-blind reader for scripts/notes_turns.py. Saves every document of one
//! collection as an ordinary note in a new brain, then asks each query twice
//! through a plain turn: with the default policy and with conversation search.
//! Prints one JSON line per query with the delivered keys in order.
//!
//! cargo run --release -p spectral --example notes_turns -- scifact.json > out.jsonl
//!
//! With `own-episodes` as a second argument, each note gets its own episode
//! ID, so no two notes count as one conversation.
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::json;
use spectral::{Brain, RememberOpts, TurnPolicyVersion, TurnRequest, Visibility};
use std::io::Write;
use std::time::Instant;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Collection {
    /// ID, title and text, in the order they are saved.
    documents: Vec<(String, String, String)>,
    /// ID and text.
    queries: Vec<(String, String)>,
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let own = match args.get(1).map(String::as_str) {
        None => false,
        Some("own-episodes") => true,
        Some(other) => anyhow::bail!("unknown option {other}"),
    };
    let path = args
        .first()
        .context("usage: notes_turns collection.json [own-episodes]")?;
    let data: Collection = serde_json::from_slice(&std::fs::read(path)?)?;
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    let visibility = Visibility::Private;
    for (id, title, text) in &data.documents {
        let note = format!("{title}\n\n{text}");
        let episode_id = own.then(|| id.clone());
        let opts = RememberOpts {
            visibility,
            episode_id,
            ..Default::default()
        };
        brain.remember_with(id, &note, opts)?;
    }
    let mut out = std::io::stdout().lock();
    for (id, query) in &data.queries {
        let mut line = json!({ "q": id });
        let mut ms = Vec::new();
        for (name, policy) in [
            ("v1", TurnPolicyVersion::V1),
            ("v2", TurnPolicyVersion::ConversationsV2),
        ] {
            let request = TurnRequest {
                policy,
                ..TurnRequest::query(query, visibility)
            };
            let start = Instant::now();
            let turn = brain.turn(&request)?;
            ms.push(start.elapsed().as_secs_f64() * 1e3);
            ensure!(turn.receipt.policy == policy, "policy changed");
            let keys: Vec<_> = turn.hits.iter().map(|h| h.key.as_str()).collect();
            line[name] = json!(keys);
        }
        line["ms"] = json!(ms);
        writeln!(out, "{line}")?;
    }
    Ok(())
}
