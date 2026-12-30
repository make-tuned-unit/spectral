//! Compare delivery and engine contributions on agent_memory's transfer-dev
//! inputs. Scoring labels stay outside this process. See docs/ENGINE_BALANCE.md.
use anyhow::{ensure, Result};
use chrono::{Duration, Utc};
use rusqlite::params;
use serde::Deserialize;
use serde_json::json;
use spectral::{Brain, HarmonyConfig, HarmonyHits, RecognitionContext, Visibility::Public};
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
struct Question {
    key: String,
    text: String,
}
#[derive(Deserialize)]
struct Partition {
    key: String,
    rows: usize,
}

fn records<T: serde::de::DeserializeOwned>(path: &Path) -> Result<impl Iterator<Item = Result<T>>> {
    Ok(BufReader::new(std::fs::File::open(path)?)
        .lines()
        .map(|line| Ok(serde_json::from_str(&line?)?)))
}

fn digest(hits: &HarmonyHits) -> String {
    let mut hash = blake3::Hasher::new();
    for hit in &hits.hits {
        for field in [&hit.key, &hit.content] {
            hash.update(&(field.len() as u64).to_le_bytes());
            hash.update(field.as_bytes());
        }
    }
    hash.update(format!("{:?}{:?}", hits.matches, hits.telemetry).as_bytes());
    hash.finalize().to_hex().to_string()
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let root = std::path::PathBuf::from(args.next().expect("path to transfer-dev/inputs"));
    let repeats: usize = args.next().unwrap_or_else(|| "7".into()).parse()?;
    let stride: usize = args.next().unwrap_or_else(|| "1".into()).parse()?;
    ensure!(repeats > 0 && stride > 0 && args.next().is_none());
    let mut history = records::<Message>(&root.join("history.jsonl"))?;
    let mut questions = records::<Question>(&root.join("queries.jsonl"))?;
    let epoch = "2020-01-01T00:00:00Z".parse::<chrono::DateTime<Utc>>()?;
    let ctx = RecognitionContext::empty().with_now(epoch + Duration::days(30));
    let full = HarmonyConfig::full();
    let conditions = [
        ("full", full.clone()),
        ("lexical", HarmonyConfig::lexical_only()),
        (
            "no_profile",
            HarmonyConfig {
                enable_spectrogram: false,
                ..full.clone()
            },
        ),
        (
            "no_pairs",
            HarmonyConfig {
                enable_constellation: false,
                ..full.clone()
            },
        ),
        (
            "no_acr",
            HarmonyConfig {
                enable_acr: false,
                ..full.clone()
            },
        ),
        (
            "no_concept",
            HarmonyConfig {
                enable_concept_bridge: false,
                ..full.clone()
            },
        ),
        (
            "no_diversity",
            HarmonyConfig {
                enable_episode_diversity: false,
                ..full.clone()
            },
        ),
    ];
    for (i, part) in records::<Partition>(&root.join("partitions.jsonl"))?.enumerate() {
        let part = part?;
        let question = questions.next().expect("question")?;
        ensure!(part.key == question.key);
        let rows = history
            .by_ref()
            .take(part.rows)
            .collect::<Result<Vec<_>>>()?;
        ensure!(rows.len() == part.rows);
        if i % stride != 0 {
            continue;
        }
        let dir = tempfile::tempdir()?;
        let brain = Brain::open(dir.path())?;
        {
            let mut db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
            let tx = db.transaction()?;
            let mut insert = tx.prepare(
                "INSERT INTO memories(id,key,content,episode_id,created_at,updated_at,visibility)
                 VALUES (?1,?1,?2,?3,?4,?4,'public')",
            )?;
            for (j, row) in rows.iter().enumerate() {
                let time = (epoch + Duration::seconds(j as i64)).to_rfc3339();
                insert.execute(params![row.key, row.text, row.episode, time])?;
            }
            drop(insert);
            tx.commit()?;
        }
        let start = Instant::now();
        let idx = brain.conversation_index(Public, &ctx)?;
        let build_ns = start.elapsed().as_nanos();
        let run = |config| {
            brain.harmony_search(Some(&idx), &question.text, Public, &ctx, config, 6, 6000)
        };
        let start = Instant::now();
        let first = run(&full)?;
        let first_ns = start.elapsed().as_nanos();
        let mut times = Vec::new();
        for _ in 0..repeats {
            let start = Instant::now();
            let warm = run(&full)?;
            times.push(start.elapsed().as_nanos());
            ensure!(
                warm.reused_index
                    && warm.matches == first.matches
                    && warm.telemetry == first.telemetry
            );
        }
        let mut methods = serde_json::Map::new();
        for (name, config) in &conditions {
            let found = run(config)?;
            ensure!(found.reused_index && found.hits.len() <= 6);
            if *name == "full" {
                ensure!(digest(&found) == digest(&first));
            }
            let keys: Vec<_> = found.hits.iter().map(|h| &h.key).collect();
            let active: Vec<_> = found
                .matches
                .iter()
                .map(|m| {
                    [
                        m.spectrogram_score > 0.0,
                        m.constellation_score > 0.0,
                        m.acr_score > 0.0,
                        m.concept_score > 0.0,
                    ]
                })
                .collect();
            methods.insert(
                (*name).into(),
                json!({"keys":keys,"digest":digest(&found),"active":active}),
            );
        }
        println!(
            "{}",
            json!({"case":question.key,"rows":part.rows,"build_ns":build_ns,"first_ns":first_ns,"warm_ns":times,"methods":methods})
        );
    }
    ensure!(history.next().is_none() && questions.next().is_none());
    Ok(())
}
