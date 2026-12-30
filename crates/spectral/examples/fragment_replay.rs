//! Offline evaluation of shortened observations. Prepare a fixture with
//! scripts/fragment_probes.py and pass its JSON path as the only argument.
use anyhow::{ensure, Result};
use chrono::{Duration, Utc};
use serde::Deserialize;
use spectral::{Brain, FragmentLocation, RecognitionContext, RememberOpts, Visibility::Public};
use std::collections::HashMap;
use std::time::Instant;

#[derive(Deserialize)]
struct Fixture {
    sessions: Vec<Vec<String>>,
    probes: Vec<Probe>,
}

#[derive(Deserialize)]
struct Probe {
    target: String,
    dropped: [String; 3],
    clipped: [String; 3],
    splice: [String; 3],
}

// Deliberately scan every record without using Spectral's candidate index.
fn accepts(record: &[&str], words: &[&str], ordered: bool) -> bool {
    if !ordered {
        return words.iter().all(|word| record.contains(word));
    }
    let mut cursor = 0;
    for word in words {
        while cursor < record.len() && &record[cursor] != word {
            cursor += 1;
        }
        if cursor == record.len() {
            return false;
        }
        cursor += 1;
    }
    true
}

fn exhaustive(
    archive: &[Vec<Vec<&str>>],
    cues: &[&str; 3],
    ordered: bool,
) -> (Vec<String>, Vec<String>) {
    let [a, b, c] = cues.map(|t| t.split_whitespace().collect::<Vec<_>>());
    let mut last = Vec::new();
    let mut joint = Vec::new();
    for (i, rows) in archive.iter().enumerate() {
        for (end, row) in rows.iter().enumerate() {
            if accepts(row, &c, ordered) {
                let key = format!("{i}/{end}");
                if [(2, 1), (3, 1), (3, 2)].iter().any(|&(x, y)| {
                    end >= x
                        && accepts(&rows[end - x], &a, ordered)
                        && accepts(&rows[end - y], &b, ordered)
                }) {
                    joint.push(key.clone());
                }
                last.push(key);
            }
        }
    }
    joint.sort();
    (last, joint)
}

fn single(keys: &[String]) -> Option<&str> {
    if let [one] = keys {
        Some(one)
    } else {
        None
    }
}

// An additional diagnostic after development. Exchange two neighboring
// distinct words without changing the set or counts of words in any probe.
fn swap(cues: &[String; 3]) -> Option<[String; 3]> {
    let mut changed = cues.clone();
    for text in &mut changed[..2] {
        let mut words: Vec<_> = text.split_whitespace().collect();
        if let Some(i) = words.windows(2).position(|pair| pair[0] != pair[1]) {
            words.swap(i, i + 1);
            *text = words.join(" ");
            return Some(changed);
        }
    }
    None
}

fn main() -> Result<()> {
    let path = std::env::args().nth(1).expect("expected fixture path");
    let data: Fixture = serde_json::from_reader(std::fs::File::open(&path)?)?;
    ensure!(!data.probes.is_empty());
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    let now = "2026-01-01T00:00:00Z".parse::<chrono::DateTime<Utc>>()?;
    let context = RecognitionContext::empty()
        .with_now(now)
        .with_session("probe");
    let mut keys = HashMap::new();
    for (i, rows) in data.sessions.iter().enumerate() {
        for (j, text) in rows.iter().enumerate() {
            let key = format!("{i}/{j}");
            let saved = brain.remember_with(
                &key,
                text,
                RememberOpts {
                    visibility: Public,
                    episode_id: Some(format!("prior-{i}")),
                    created_at: Some(now - Duration::seconds((rows.len() - j) as i64)),
                    ..Default::default()
                },
            )?;
            ensure!(saved.derivation_warnings.is_empty());
            ensure!(keys.insert(saved.memory_id, key).is_none());
        }
    }
    let history = brain.episode_index(Public, &context)?;
    let archive = data
        .sessions
        .iter()
        .map(|s| s.iter().map(|r| r.split_whitespace().collect()).collect())
        .collect::<Vec<_>>();
    let first = data.probes[0].dropped.each_ref().map(String::as_str);
    let start = Instant::now();
    std::hint::black_box(history.replay_fragments(&first, 1));
    println!(
        "fixture={path} records={} first_us={}",
        keys.len(),
        start.elapsed().as_micros()
    );
    for arm in ["dropped", "clipped", "splice", "swapped"] {
        let mut counts = [[0; 3]; 5];
        let mut ns = Vec::new();
        for probe in &data.probes {
            let swapped;
            let input = match arm {
                "dropped" => &probe.dropped,
                "clipped" => &probe.clipped,
                "splice" => &probe.splice,
                _ => {
                    let Some(changed) = swap(&probe.clipped) else {
                        continue;
                    };
                    swapped = changed;
                    &swapped
                }
            };
            let cues = input.each_ref().map(String::as_str);
            let start = Instant::now();
            let replay = history.replay_fragments(&cues, 1);
            let location = replay
                .as_ref()
                .and_then(|r| r.unique_ending())
                .map(|end| end.last().key.as_str());
            ns.push(start.elapsed().as_nanos());
            let (last, expected) = exhaustive(&archive, &cues, true);
            let (_, unordered) = exhaustive(&archive, &cues, false);
            let mut actual = replay
                .iter()
                .flat_map(|r| &r.episodes)
                .flat_map(|run| &run.endings)
                .map(|end| end.last().key.clone())
                .collect::<Vec<_>>();
            // Compare witnesses in snapshot order before sorting the complete
            // set for comparison against the independent exhaustive scan.
            match history.fragment_location(&cues, 1) {
                None => ensure!(actual.is_empty()),
                Some(FragmentLocation::Unique(one)) => {
                    ensure!(actual.len() == 1 && replay.as_ref() == Some(&one));
                }
                Some(FragmentLocation::Ambiguous([a, b])) => {
                    ensure!(
                        actual.len() >= 2
                            && a.key == actual[0]
                            && b.key == actual[1]
                            && a.id != b.id
                    );
                }
            }
            actual.sort();
            ensure!(
                actual == expected,
                "ending set disagrees with exhaustive search"
            );
            let exact = history
                .replay(&cues, 1)
                .and_then(|r| r.unique_ending())
                .map(|e| e.last().key.as_str());
            let fingerprint = brain.recognize_situation(&cues[2..], Public, &context, 0)?;
            let trace = fingerprint.recognition[0]
                .traces
                .first()
                .map(|t| keys[&t.memory_id].as_str());
            for (score, choice) in
                counts
                    .iter_mut()
                    .zip([trace, exact, single(&last), single(&unordered), location])
            {
                let bucket = match choice {
                    None => 2,
                    Some(key) if matches!(arm, "clipped" | "dropped") && key == probe.target => 0,
                    _ => 1,
                };
                score[bucket] += 1;
            }
        }
        if ns.is_empty() {
            continue;
        }
        ns.sort_unstable();
        println!(
            "{arm} median_ns={} p95_ns={} counts={counts:?}",
            ns[ns.len() / 2],
            ns[(ns.len() * 95).div_ceil(100) - 1]
        );
    }
    Ok(())
}
