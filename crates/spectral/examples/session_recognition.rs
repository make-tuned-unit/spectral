//! Scoped observation latency. Compare every timed output with the general
//! fingerprint scorer over independently selected IDs, outside the timer.
//! Run with `cargo run --release -p spectral --no-default-features --example
//! session_recognition -- 1024 120 16` for 120 samples of 16 observations.
//! The default batch has two recorded cues and one entirely new observation.
use anyhow::{ensure, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection};
use spectral::{Brain, RecognitionContext, Verdict, Visibility::Public};
use spectral_recognition::{RecognitionEngine, SqliteRecognitionStore};
use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::time::Instant;

const GROUPS: usize = 8;
const EARLY: &str = "2024-01-01T10:00:00Z";
const LATE: &str = "2024-06-01T10:00:00Z";

fn main() -> Result<()> {
    let mut args: Vec<_> = std::env::args().skip(1).collect();
    let paired = args.last().is_some_and(|s| s == "--paired");
    if paired {
        args.pop();
    }
    ensure!(
        (2..=3).contains(&args.len()),
        "expected <records> <samples> [observations] [--paired]"
    );
    let n: usize = args[0].parse()?;
    let samples: usize = args[1].parse()?;
    let observations: usize = args.get(2).map_or(Ok(3), |s| s.parse())?;
    ensure!((1..=16).contains(&observations));
    ensure!(n >= 128 && n.is_multiple_of(GROUPS * 2) && samples >= GROUPS);
    let root = tempfile::tempdir()?;
    let brain = Brain::open(root.path())?;
    let mut db = Connection::open(root.path().join("memory.db"))?;
    let sidecar = SqliteRecognitionStore::open(&root.path().join("recognition.db"))?;
    let mut oracle = RecognitionEngine::new(sidecar, Default::default());
    let mut content = HashMap::new();
    let mut records = Vec::new();
    let tx = db.transaction()?;
    for i in 0..n {
        let id = format!("item-{i:08}");
        let group = i % GROUPS;
        let text = if i % 3 == 0 {
            format!(
                "Tram {i} passed Ashwood station on the way to depot {}",
                i % 19
            )
        } else {
            format!(
                "Ticket-{i} assigned to project-{} in room-{}",
                i % 83,
                i % 17
            )
        };
        let hash = blake3::hash(text.as_bytes()).to_hex().to_string();
        let when = if i < n / 2 { EARLY } else { LATE };
        let session = format!("session-{group}");
        let episode = if group.is_multiple_of(2) {
            Some(&session)
        } else {
            None
        };
        tx.execute(
            "INSERT INTO memories(id,key,content,content_hash,created_at,episode_id,visibility)
             VALUES (?1,?1,?2,?3,?4,?5,'public')",
            params![id, text, hash, when, episode],
        )?;
        if episode.is_none() {
            tx.execute(
                "INSERT INTO memory_sessions(memory_id,session_id) VALUES (?1,?2)",
                params![id, session],
            )?;
        }
        oracle.enroll_versioned(&id, &text, &hash)?;
        content.insert(id.clone(), text);
        records.push((id, session, when.parse::<DateTime<Utc>>()?));
    }
    tx.commit()?;
    let mut probes = vec![
        content[&records[0].0].as_str(),
        content[&records[n - 1].0].as_str(),
        "A violin concerto from the winter recital",
    ];
    probes.truncate(observations);
    for i in probes.len()..observations {
        // Sample both sides of the time cutoff and vary session membership.
        let position = if i % 2 == 0 { i } else { n / 2 + i };
        probes.push(content[&records[position].0].as_str());
    }
    let mut fixtures = Vec::new();
    for early in [false, true] {
        for group in 0..=GROUPS {
            let session = format!("session-{group}");
            let now = if early { LATE } else { "2025-01-01T00:00:00Z" }.parse()?;
            let allowed: HashSet<_> = records
                .iter()
                .filter(|(_, s, t)| *s != session && *t < now)
                .map(|(id, _, _)| id.clone())
                .collect();
            let mut expected = Vec::new();
            for &probe in &probes {
                let mut r = oracle.recognize_in(probe, Some(&allowed))?;
                if let Verdict::Recognized { memory_id } = &r.verdict {
                    let prior = &content[memory_id];
                    r.check_winner(probe, prior);
                }
                expected.push(r);
            }
            let context = RecognitionContext::empty()
                .with_session(session)
                .with_now(now);
            fixtures.push((context, serde_json::to_vec(&expected)?));
        }
    }
    let labels = ["empty", "fixed", "rotating", "historical"];
    let mut times = labels.map(|_| Vec::with_capacity(samples));
    for i in 0..samples + 16 {
        // The comparison driver runs two independent brains in lockstep.
        // Setup, synchronization and reference checks stay outside the timer.
        if paired && i >= 16 {
            if i == 16 {
                println!("ready");
                io::stdout().flush()?;
            }
            let mut input = String::new();
            io::stdin().read_line(&mut input)?;
            ensure!(input.trim() == (i - 16).to_string(), "wrong round");
        }
        for offset in 0..labels.len() {
            let arm = (i + offset) % labels.len();
            let index = match arm {
                0 => GROUPS,
                1 => 0,
                2 => i % GROUPS,
                _ => GROUPS + 1 + i % GROUPS,
            };
            let (ctx, expected) = &fixtures[index];
            let start = Instant::now();
            let answer = brain.recognize_situation(&probes, Public, ctx, 0)?;
            let elapsed = start.elapsed().as_nanos();
            ensure!(
                serde_json::to_vec(&answer.recognition)? == *expected,
                "diverged from general scorer on {} round {i}",
                labels[arm]
            );
            if i >= 16 {
                times[arm].push(elapsed);
            }
        }
        if paired && i >= 16 {
            let row: [u128; 4] = std::array::from_fn(|j| times[j][i - 16]);
            println!("{}", serde_json::to_string(&row)?);
            io::stdout().flush()?;
        }
    }
    ensure!(brain.count_retrieval_events()? == 0);
    if paired {
        return Ok(());
    }
    for (name, mut data) in labels.into_iter().zip(times) {
        data.sort_unstable();
        println!(
            "{name}  n {n}  samples {samples}  median {} ns  p95 {} ns  observations {observations}",
            data[samples / 2],
            data[(samples * 95).div_ceil(100) - 1]
        );
    }
    Ok(())
}
