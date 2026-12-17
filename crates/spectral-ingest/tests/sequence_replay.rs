//! Compare the indexed search with exhaustive alignment on small histories.
#![cfg(feature = "sqlite")]

use rusqlite::{params, Connection};
use spectral_core::visibility::Visibility::Public;
use spectral_ingest::sqlite_store::{
    encounter::{EncounterMemory, SequenceEvidence},
    SqliteStore,
};

// Repeated steps produce competing gaps. Different episodes can share a
// prefix, or offer both a consecutive match and a plausible completion.
const EPISODES: &[&str] = &["abbcda", "acdba", "dbacda"];

#[derive(Debug, PartialEq)]
struct Alignment {
    observed: Vec<String>,
    missing: Option<(usize, String)>,
    following: Vec<String>,
}

fn ids(rows: Vec<EncounterMemory>) -> Vec<String> {
    rows.into_iter().map(|m| m.id).collect()
}

fn actual(evidence: SequenceEvidence) -> Alignment {
    match evidence {
        SequenceEvidence::Consecutive(run) => {
            assert_eq!(run.variant, None);
            Alignment {
                observed: ids(run.matched),
                missing: None,
                following: ids(run.following),
            }
        }
        SequenceEvidence::Completion(run) => Alignment {
            observed: ids(run.matched),
            missing: Some((run.before_observation, run.missing.id)),
            following: ids(run.following),
        },
    }
}

// Try deleting each possible interior record, without hashes or anchor
// probes. Count alignments, even if two deletions produce the same bytes.
fn exhaustive(query: &str) -> Option<Alignment> {
    if query
        .bytes()
        .collect::<std::collections::HashSet<_>>()
        .len()
        < 3
    {
        return None;
    }
    for extra in [0, 1] {
        let mut hits = Vec::new();
        let len = query.len() + extra;
        for episode in EPISODES {
            let id = |i| format!("{episode}-{i}");
            for (start, window) in episode.as_bytes().windows(len).enumerate() {
                // Position zero stands for a consecutive run.
                let gaps = if extra == 0 { 0..1 } else { 1..len - 1 };
                for gap in gaps {
                    let mut bytes = window.to_vec();
                    let mut observed: Vec<_> = (start..start + len).map(id).collect();
                    let missing = (gap != 0).then(|| {
                        bytes.remove(gap);
                        (gap, observed.remove(gap))
                    });
                    if bytes == query.as_bytes() {
                        hits.push(Alignment {
                            observed,
                            missing,
                            following: (start + len..episode.len()).take(2).map(id).collect(),
                        });
                    }
                }
            }
        }
        if !hits.is_empty() {
            return (hits.len() == 1).then(|| hits.pop().unwrap());
        }
    }
    None
}

#[test]
fn all_short_replays_agree_with_exhaustive_alignment() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("memory.db");
    let store = SqliteStore::open(&path)?;
    let db = Connection::open(&path)?;
    for episode in EPISODES {
        // Insert backwards to distinguish observation order from row order.
        for (i, step) in episode.char_indices().rev() {
            let text = step.to_string();
            db.execute(
                "INSERT INTO memories
                 (id, key, episode_id, content, content_hash, created_at, visibility)
                 VALUES (?1, ?1, ?2, ?3, ?4, ?5, 'public')",
                params![
                    format!("{episode}-{i}"),
                    episode,
                    text,
                    blake3::hash(text.as_bytes()).to_hex().as_str(),
                    format!("2026-01-01T00:00:0{i}Z"),
                ],
            )?;
        }
    }
    let before = "2026-01-02T00:00:00Z".parse()?;
    for legacy in [false, true] {
        if legacy {
            db.execute(
                "UPDATE memories SET content_hash=NULL WHERE rowid % 2=0",
                [],
            )?;
        }
        for n in 3..=5 {
            for code in 0..4usize.pow(n) {
                let query: String = (0..n)
                    .map(|i| char::from(b'a' + ((code >> (2 * i)) & 3) as u8))
                    .collect();
                let observations: Vec<_> = (0..query.len()).map(|i| &query[i..=i]).collect();
                let hit = store.sequence_evidence(&observations, Public, before, None, 2, true)?;
                assert_eq!(
                    hit.map(actual),
                    exhaustive(&query),
                    "{query}, legacy={legacy}"
                );
            }
        }
    }
    Ok(())
}
