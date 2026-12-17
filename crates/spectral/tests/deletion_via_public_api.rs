//! Deletion guarantees, proven through the PUBLIC facade.
//!
//! `docs/DELETION_GUARANTEES.md` states its claims in terms of `Brain::forget()`
//! and `Brain::vacuum()`. A reader takes that to mean `spectral::Brain` — the
//! only surface the consumer (Permagent) uses. The deep proof suite
//! (`spectral-graph/tests/deletion_guarantees.rs`, claims D1–D5) exercises the
//! *inner* `spectral_graph::brain::Brain`, so until now nothing pinned that the
//! documented erasure path was reachable at all from the public API — and
//! `vacuum` in fact was not exposed there.
//!
//! This file is the facade-level gate for that boundary. It deliberately does
//! not duplicate D1–D5; it asserts only that the erasure sequence the doc
//! promises is callable on `spectral::Brain` and physically erases.

use std::path::PathBuf;

use spectral::{Brain, Error, RecallTopKConfig, TurnRequest, Visibility};
use tempfile::TempDir;

/// Unique, all-lowercase sentinel — lowercase-only so every substrate
/// transform that lowercases (FTS tokenizers, recognition feature extraction)
/// preserves the exact byte sequence.
const SENTINEL: &str = "sentinelpub3wq8m2z";

fn db_files(dir: &std::path::Path) -> Vec<PathBuf> {
    ["memory.db", "recognition.db", "graph.sqlite"]
        .iter()
        .flat_map(|base| {
            ["", "-wal", "-shm"]
                .iter()
                .map(move |suf| dir.join(format!("{base}{suf}")))
        })
        .filter(|p| p.exists())
        .collect()
}

fn files_containing_sentinel(files: &[PathBuf]) -> Vec<PathBuf> {
    let needle = SENTINEL.as_bytes();
    files
        .iter()
        .filter(|p| {
            std::fs::read(p)
                .unwrap()
                .windows(needle.len())
                .any(|w| w == needle)
        })
        .cloned()
        .collect()
}

/// The documented erasure path — `forget` then `vacuum` — must be reachable on
/// `spectral::Brain` and must physically remove the bytes.
#[test]
fn public_forget_then_vacuum_physically_erases() {
    let tmp = TempDir::new().unwrap();
    let brain = Brain::open(tmp.path()).unwrap();

    let content = format!(
        "quarterly retention memo {SENTINEL} lists the shredding schedule for tape backups"
    );
    brain
        .remember("pub-victim", &content, Visibility::Private)
        .unwrap();
    brain
        .remember(
            "pub-bystander",
            "the tape backup cabinet was reorganised",
            Visibility::Private,
        )
        .unwrap();

    let report = brain.forget("pub-victim").unwrap();
    assert!(
        report.fully_forgotten(),
        "public forget must report full deletion across substrates"
    );

    // Pre-vacuum the bytes are EXPECTED to persist — this is the boundary the
    // doc draws, and it proves the scan can find the needle at all.
    let dirty = files_containing_sentinel(&db_files(tmp.path()));
    assert!(
        !dirty.is_empty(),
        "logically-deleted bytes should persist pre-vacuum (else this scan proves nothing)"
    );

    brain.vacuum().unwrap();
    drop(brain);

    let residue = files_containing_sentinel(&db_files(tmp.path()));
    assert!(
        residue.is_empty(),
        "sentinel bytes must be physically absent after public forget + vacuum; found in {residue:?}"
    );

    // Compaction must not damage unrelated memories.
    let brain = Brain::open(tmp.path()).unwrap();
    let hits = brain
        .recall_topk_fts(
            "tape backup cabinet",
            &RecallTopKConfig::default(),
            Visibility::Private,
        )
        .unwrap();
    assert!(
        hits.iter().any(|h| h.key == "pub-bystander"),
        "vacuum must not damage other memories"
    );
}

/// `vacuum` is safe to call with nothing to erase, and idempotent — the doc
/// presents it as a maintenance operation, not a one-shot.
#[test]
fn public_vacuum_is_safe_and_idempotent() {
    let tmp = TempDir::new().unwrap();
    let brain = Brain::open(tmp.path()).unwrap();
    brain
        .remember(
            "keep-me",
            "an ordinary retained memory",
            Visibility::Private,
        )
        .unwrap();

    brain.vacuum().unwrap();
    brain.vacuum().unwrap();

    let hits = brain
        .recall_topk_fts(
            "ordinary retained memory",
            &RecallTopKConfig::default(),
            Visibility::Private,
        )
        .unwrap();
    assert!(
        hits.iter().any(|h| h.key == "keep-me"),
        "repeated vacuum must preserve live memories"
    );
}

/// Spectral's own open indexes and readers must not block erasure. Only a
/// transaction that stays open can, and then the caller has to be told.
#[test]
fn public_vacuum_works_beside_open_indexes_and_reports_a_stuck_reader() {
    let tmp = TempDir::new().unwrap();
    let brain = Brain::open(tmp.path()).unwrap();
    let content = format!("the tape shredding memo {SENTINEL} names the courier");
    for (key, text) in [
        ("pub-victim", content.as_str()),
        ("pub-bystander", "the tape cabinet was moved"),
    ] {
        brain.remember(key, text, Visibility::Private).unwrap();
    }

    let replica = Brain::builder()
        .data_dir(tmp.path())
        .ontology_path(tmp.path().join("ontology.toml"))
        .read_only(true)
        .build()
        .unwrap();
    let index = brain.document_index(Visibility::Private).unwrap();
    let request = TurnRequest::query("tape memo", Visibility::Private);
    for _ in 0..2 {
        let turn = brain
            .prepare_turn(&request)
            .with_recurring_cues(&index, 2)
            .deliver()
            .unwrap();
        assert!(!turn.turn.hits.is_empty());
    }
    assert!(!replica
        .recall_topk_fts(
            "tape memo",
            &RecallTopKConfig::default(),
            Visibility::Private
        )
        .unwrap()
        .is_empty());

    assert!(brain.forget("pub-victim").unwrap().fully_forgotten());
    brain.vacuum().unwrap();
    let every_file: Vec<PathBuf> = std::fs::read_dir(tmp.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file())
        .collect();
    assert_eq!(
        files_containing_sentinel(&every_file),
        Vec::<PathBuf>::new()
    );

    let reader = rusqlite::Connection::open(tmp.path().join("memory.db")).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    reader
        .query_row("SELECT count(*) FROM memories", [], |_| Ok(()))
        .unwrap();
    brain
        .remember("pub-later", "a later note", Visibility::Private)
        .unwrap();
    match brain.vacuum() {
        Err(Error::VacuumBlocked { databases }) => assert_eq!(databases, ["memory.db"]),
        other => panic!("an open read should be reported, got {other:?}"),
    }
    drop(reader);
    brain.vacuum().unwrap();
}
