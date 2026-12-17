//! A save signs the row stored under its own key-derived ID, and leaves a
//! row imported under another ID with its author's signature.
use spectral_core::visibility::Visibility;
use spectral_graph::brain::{Brain, BrainConfig};
use spectral_ingest::{Memory, MemoryStore};
use tempfile::TempDir;

fn signer(dir: &TempDir, key: &str) -> (Vec<u8>, Vec<u8>) {
    let db = rusqlite::Connection::open(dir.path().join("memory.db")).unwrap();
    let sql = "SELECT source_brain_id, signature FROM memories WHERE key = ?1";
    db.query_row(sql, [key], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
}

#[test]
fn a_save_keeps_an_imported_rows_author() {
    let dir = TempDir::new().unwrap();
    let text = "The ferry to Lisbon leaves at nine.";
    {
        let store = spectral_ingest::sqlite_store::SqliteStore::open(&dir.path().join("memory.db"));
        let imported = Memory {
            id: "imported-elsewhere".into(),
            key: "ferry".into(),
            content: text.into(),
            wing: Some("general".into()),
            hall: Some("fact".into()),
            signal_score: 0.8,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: Some("2026-01-01T00:00:00+00:00".into()),
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: Some([7; 32]),
            signature: Some(vec![1; 64]),
        };
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime
            .block_on(store.unwrap().write(&imported, &[]))
            .unwrap();
    }
    let ontology = dir.path().join("ontology.toml");
    std::fs::write(&ontology, "version = 1\n").unwrap();
    let config = BrainConfig {
        data_dir: dir.path().into(),
        ontology_path: ontology,
        ..Default::default()
    };
    let brain = Brain::open(config).unwrap();
    let author = (vec![7; 32], vec![1; 64]);

    // The same text again, and then new text: neither re-signs it.
    brain.remember("ferry", text, Visibility::Private).unwrap();
    assert_eq!(signer(&dir, "ferry"), author);
    brain
        .remember("ferry", "It leaves at ten now.", Visibility::Private)
        .unwrap();
    assert_eq!(signer(&dir, "ferry"), author);

    // A row of this brain's own is signed by it.
    brain.remember("own", text, Visibility::Private).unwrap();
    let (brain_id, signature) = signer(&dir, "own");
    assert_eq!(brain_id, brain.brain_id().as_bytes().to_vec());
    assert_eq!(signature.len(), 64);
}
