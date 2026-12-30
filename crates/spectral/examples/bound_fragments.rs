//! Driven by scripts/check_bound_fragments.py. The source labels stay in
//! the Python evaluator. Only benchmark-generated integer keys leave Rust.
#[path = "bound_fragments/reference.rs"]
mod reference;
use anyhow::{ensure, Result};
use chrono::{Duration, Utc};
use reference::{Path, Reference};
use rusqlite::params;
use serde::Deserialize;
use serde_json::json;
use spectral::{
    Brain, EpisodeIndex, FragmentLocation, ParameterRule, RecognitionContext, Visibility::Public,
};
use std::time::Instant;

#[derive(Deserialize)]
struct Fixture {
    history: Vec<Vec<String>>,
    queries: Vec<[String; 3]>,
}

fn position(key: &str) -> (usize, usize) {
    let (ep, row) = key.split_once('/').unwrap();
    (ep.parse().unwrap(), row.parse().unwrap())
}

fn endpoints(paths: &[Path]) -> Vec<(usize, usize)> {
    let mut keys: Vec<_> = paths.iter().map(|p| (p[0], p[3])).collect();
    keys.dedup();
    keys
}

fn engine(index: &EpisodeIndex, texts: [&str; 3]) -> Vec<Path> {
    let mut paths = Vec::new();
    if let Some(found) = index.replay_pattern_fragments(&texts, 1) {
        for end in found.episodes.iter().flat_map(|run| &run.endings) {
            for path in end.paths() {
                let mut hits = path.matched().map(|m| position(&m.key));
                let (i, a) = hits.next().unwrap();
                let (j, b) = hits.next().unwrap();
                let (k, c) = hits.next().unwrap();
                assert!(i == j && j == k && hits.next().is_none());
                paths.push([i, a, b, c]);
            }
        }
    }
    paths.sort_unstable_by_key(|p| (p[0], p[3], p[1], p[2]));
    paths
}

fn stream(index: &EpisodeIndex, texts: [&str; 3]) -> Vec<Path> {
    let mut paths = Vec::new();
    index.visit_pattern_fragment_paths(&texts, 1, |path| {
        let mut hits = path.matched().map(|m| position(&m.key));
        let (i, a) = hits.next().unwrap();
        let (j, b) = hits.next().unwrap();
        let (k, c) = hits.next().unwrap();
        assert!(i == j && j == k && hits.next().is_none());
        paths.push([i, a, b, c]);
        true
    });
    paths.sort_unstable_by_key(|p| (p[0], p[3], p[1], p[2]));
    paths
}

fn baseline(index: &EpisodeIndex, texts: [&str; 3]) -> Vec<(usize, usize)> {
    let mut keys = Vec::new();
    if let Some(old) = index.replay_fragments(&texts, 1) {
        keys.extend(
            old.episodes
                .iter()
                .flat_map(|run| &run.endings)
                .map(|e| position(&e.last().key)),
        );
    }
    if let Some(old) = index.replay_patterns(&texts, 1, ParameterRule::OneToOne) {
        keys.extend(
            old.episodes
                .iter()
                .flat_map(|run| &run.endings)
                .map(|e| position(&e.last().key)),
        );
    }
    keys.sort_unstable();
    keys.dedup();
    keys
}

fn main() -> Result<()> {
    let data: Fixture = serde_json::from_reader(std::io::stdin().lock())?;
    let root = tempfile::tempdir()?;
    let brain = Brain::open(root.path())?;
    let epoch = "2020-01-01T00:00:00Z".parse::<chrono::DateTime<Utc>>()?;
    // Load only the primary rows needed for an ordered catalogue.
    {
        let mut conn = rusqlite::Connection::open(root.path().join("memory.db"))?;
        let tx = conn.transaction()?;
        let mut insert=tx.prepare("INSERT INTO memories(id,key,content,episode_id,created_at,updated_at,visibility) VALUES (?1,?1,?2,?3,?4,?4,'public')")?;
        for (i, run) in data.history.iter().enumerate() {
            for (j, text) in run.iter().enumerate() {
                let at = (epoch + Duration::seconds(j as i64)).to_rfc3339();
                insert.execute(params![format!("{i}/{j}"), text, format!("{i:08}"), at])?;
            }
        }
        drop(insert);
        tx.commit()?;
    }
    let started = Instant::now();
    let ctx = RecognitionContext::empty()
        .with_session("probe")
        .with_now(epoch + Duration::days(30));
    let index = brain.episode_index(Public, &ctx)?;
    let first = &data.queries[0];
    let _ = engine(&index, [&first[0], &first[1], &first[2]]);
    let setup = started.elapsed();
    let started = Instant::now();
    let reference = Reference::new(&data.history);
    eprintln!(
        "Preparation from SQLite with first lookup {setup:?}, control from strings {:?}",
        started.elapsed()
    );
    let mut times: [Vec<u128>; 4] = Default::default();
    for (q, [a, b, c]) in data.queries.iter().enumerate() {
        let texts = [a.as_str(), b.as_str(), c.as_str()];
        let mut answers: [Vec<Path>; 3] = Default::default();
        for arm in [q % 3, (q + 1) % 3, (q + 2) % 3] {
            let started = Instant::now();
            answers[arm] = match arm {
                0 => engine(&index, texts),
                1 => reference.indexed(texts),
                _ => stream(&index, texts),
            };
            times[arm].push(started.elapsed().as_nanos());
        }
        let started = Instant::now();
        let (expected, loose) = reference.scan(texts);
        times[3].push(started.elapsed().as_nanos());
        ensure!(
            answers.iter().all(|a| *a == expected),
            "path mismatch at {q}"
        );
        let keys = endpoints(&expected);
        let short = match index.pattern_fragment_location(&texts, 1) {
            None => vec![],
            Some(FragmentLocation::Unique(one)) => {
                vec![position(&one.unique_ending().unwrap().last().key)]
            }
            Some(FragmentLocation::Ambiguous([x, y])) => vec![position(&x.key), position(&y.key)],
        };
        ensure!(
            keys.starts_with(&short) && short.len() == keys.len().min(2),
            "location mismatch at {q}"
        );
        println!(
            "{}",
            json!([baseline(&index, texts), endpoints(&loose), keys])
        );
    }
    for (name, mut samples) in ["Spectral full", "indexed", "Spectral stream", "scan"]
        .into_iter()
        .zip(times)
    {
        samples.sort_unstable();
        eprintln!(
            "{name} median {} ns, p95 {} ns",
            samples[samples.len() / 2],
            samples[(95 * samples.len()).div_ceil(100) - 1]
        );
    }
    Ok(())
}
