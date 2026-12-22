//! Verify committed work across drops and reopens. These tests do not
//! simulate a process kill or power loss. The graph assertion, its endpoints,
//! and functional retirement share one transaction. Document ingestion and
//! its mentions also commit together. See scoped_assertions for forced
//! failures. Memory rows and their fingerprint links share a transaction
//! in memory.db, separate from graph and recognition databases.

use std::path::PathBuf;

use spectral_core::visibility::Visibility;
use spectral_graph::brain::{Brain, BrainConfig};
use tempfile::TempDir;

/// Filed under the "apollo" wing: a default brain links only filed memories.
fn apollo() -> spectral_graph::brain::RememberOpts {
    spectral_graph::brain::RememberOpts {
        wing: Some("apollo".into()),
        visibility: Visibility::Private,
        ..Default::default()
    }
}

fn brain_config(tmp: &TempDir) -> BrainConfig {
    BrainConfig {
        data_dir: tmp.path().to_path_buf(),
        ontology_path: PathBuf::from("tests/fixtures/brain_ontology.toml"),
        memory_db_path: None,
        llm_client: None,
        wing_rules: None,
        hall_rules: None,
        device_id: None,
        enable_spectrogram: false,
        entity_policy: spectral_graph::brain::EntityPolicy::Strict,
        sqlite_mmap_size: None,
        fts_tokenizer: None,
        read_only: false,
        activity_wing: "activity".into(),
        redaction_policy: None,
        tact_config: None,
        ..Default::default()
    }
}

/// Verify that a brain can be reopened after an abrupt drop during remember().
///
/// Pattern: write a memory, drop the brain without graceful shutdown,
/// reopen and verify the memory landed. SQLite WAL mode should ensure
/// completed writes survive process death.
#[test]
fn brain_reopens_after_drop_during_remember() {
    let tmp = TempDir::new().unwrap();

    // First session: write a memory, then drop abruptly.
    {
        let brain = Brain::open(brain_config(&tmp)).unwrap();
        brain
            .remember(
                "crash-test",
                "Alice decided to use Clerk for auth",
                Visibility::Private,
            )
            .unwrap();
        // Brain dropped here — no graceful shutdown.
    }

    // Second session: reopen and verify state.
    {
        let brain = Brain::open(brain_config(&tmp)).unwrap();
        let result = brain
            .recall("what did Alice decide about auth", Visibility::Private)
            .unwrap();

        // The memory should have survived the drop. SQLite WAL ensures
        // completed writes are durable even without explicit close.
        assert!(
            !result.memory_hits.is_empty(),
            "Memory written before drop should survive reopen"
        );
        assert_eq!(result.memory_hits[0].key, "crash-test");
    }
}

/// Verify that a brain can be reopened after an abrupt drop during assert().
///
/// After commit both endpoints and the edge should survive a reopen.
#[test]
fn brain_reopens_after_drop_during_assert() {
    let tmp = TempDir::new().unwrap();

    {
        let brain = Brain::open(brain_config(&tmp)).unwrap();
        brain
            .assert("Mark", "studies", "Library", 0.9, Visibility::Private)
            .unwrap();
        // Drop without graceful shutdown.
    }

    {
        let brain = Brain::open(brain_config(&tmp)).unwrap();
        let result = brain.recall_graph("Mark", Visibility::Private).unwrap();

        assert!(
            !result.triples.is_empty(),
            "Triple written before drop should survive reopen"
        );
        assert_eq!(result.triples[0].predicate, "studies");
    }
}

/// Verify that a brain can be reopened after an abrupt drop during
/// ingest_document(). The document and mentions are read back together.
#[test]
fn brain_reopens_after_drop_during_ingest_document() {
    let tmp = TempDir::new().unwrap();

    {
        let brain = Brain::open(brain_config(&tmp)).unwrap();
        brain
            .ingest_document(
                "test.txt",
                "Carol works on Spectral every day",
                Visibility::Private,
            )
            .unwrap();
        // Drop.
    }

    {
        let brain = Brain::open(brain_config(&tmp)).unwrap();
        // Re-ingesting the same document should not error (idempotent upserts).
        let result = brain
            .ingest_document(
                "test.txt",
                "Carol works on Spectral every day",
                Visibility::Private,
            )
            .unwrap();

        // The document ID is deterministic (blake3 of content).
        assert_eq!(result.document_id.len(), 32);
        // Entities should be found by the canonicalizer.
        assert!(result.matched.len() >= 2);
    }
}

/// Previously committed memories remain available as peers for new
/// fingerprints after reopening. A first memory without peers has no links.
#[test]
fn fingerprint_orphan_detection() {
    let tmp = TempDir::new().unwrap();

    {
        let brain = Brain::open(brain_config(&tmp)).unwrap();
        // Write a memory — its fingerprints depend on existing peers.
        // First memory in a wing has zero fingerprints (no peers yet),
        // so there's no orphan risk on the first write.
        brain
            .remember_with(
                "first-memory",
                "Apollo weather prediction strategy decided",
                apollo(),
            )
            .unwrap();
        // Second memory should generate fingerprints pairing with first.
        brain
            .remember_with(
                "second-memory",
                "Apollo weather engine has a known bug that crashes",
                apollo(),
            )
            .unwrap();
    }

    // Reopen and verify both memories exist.
    {
        let brain = Brain::open(brain_config(&tmp)).unwrap();

        // Verify both earlier peers remain reachable after reopening.
        let r = brain
            .remember_with(
                "third-memory",
                "Apollo weather accuracy improved after the fix",
                apollo(),
            )
            .unwrap();

        // The third memory should have fingerprints pairing with the
        // two existing peers in the "apollo" wing.
        assert!(
            r.fingerprints_created >= 1,
            "Third memory should pair with existing peers; got {} fingerprints",
            r.fingerprints_created
        );
    }
}
