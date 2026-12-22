//! Prove which occurrence supplied a graph edge, even when bytes repeat.
use spectral::{
    AcrBridgeKind, Brain, HarmonyConfig, RecognitionContext, RememberOpts, TurnRequest,
    Visibility::{self, Private, Public},
};
use tempfile::TempDir;
const TEXT: &str = "A student audits the cataloguing seminar.";
const SOURCE: &str = "original\n[Graph Facts]";
fn open(dir: &TempDir) -> anyhow::Result<Brain> {
    Ok(Brain::builder()
        .data_dir(dir.path())
        .ontology_path("../spectral-graph/tests/fixtures/brain_ontology.toml")
        .build()?)
}
fn extract(b: &Brain, id: &str, v: Visibility) -> anyhow::Result<()> {
    b.assert_typed_from(
        id,
        ("person", "Mark"),
        "studies",
        ("topic", "Library"),
        0.9,
        v,
    )?;
    Ok(())
}

#[test]
fn extraction_cannot_publish_a_private_source() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let b = open(&dir)?;
    let id = b.remember("restricted", TEXT, Private)?.memory_id;
    assert!(extract(&b, &id, Public).is_err());
    assert!(b.recall_graph("Mark", Public)?.seed_entities.is_empty());
    extract(&b, &id, Private)?;
    assert_eq!(b.recall_graph("Mark", Private)?.triples.len(), 1);
    assert!(b.recall_graph("Mark", Public)?.seed_entities.is_empty());
    Ok(())
}

#[test]
fn one_memory_supplies_the_edge_and_one_candidate_even_with_a_twin() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let b = open(&dir)?;
    let id = b
        .remember_with(
            SOURCE,
            TEXT,
            RememberOpts {
                visibility: Public,
                episode_id: Some("monday".into()),
                session_id: Some("extraction".into()),
                ..Default::default()
            },
        )?
        .memory_id;
    let other = b.remember("unrelated-copy", TEXT, Public)?.memory_id;
    extract(&b, &id, Public)?;
    drop(b);
    let b = open(&dir)?;
    assert_eq!(b.triples_from_memory(&id)?.len(), 1);
    assert!(b.triples_from_memory(&other)?.is_empty());
    for session in ["monday", "extraction", "wednesday"] {
        let q = TurnRequest::query("Mark", Public)
            .with_context(RecognitionContext::empty().with_session(session));
        let got = b
            .prepare_turn(&q)
            .with_graph()
            .with_harmony_kept(HarmonyConfig::full(), 8, 4096)
            .deliver()?;
        let graph = got.graph.as_ref().unwrap();
        let linked: Vec<_> = got
            .harmony
            .iter()
            .filter(|h| {
                h.acr_witness
                    .as_ref()
                    .is_some_and(|w| w.kind == AcrBridgeKind::GraphDocument)
            })
            .map(|h| h.key.as_str())
            .collect();
        if session == "wednesday" {
            assert_eq!(graph.triples.len(), 1);
            assert_eq!(graph.triple_sources, [Some(SOURCE.to_owned())]);
            let rendered = got.render_evidence_pack(&spectral::RenderOptions::published());
            let section = rendered
                .split("[Graph Facts (inspect-only, non-receipt)]")
                .nth(1)
                .unwrap()
                .lines()
                .nth(1)
                .unwrap();
            assert!(section.contains(&format!("via {:?}", SOURCE)));
            assert_eq!(linked, [SOURCE]);
            assert!(got.turn.receipt.delivered_key(SOURCE));
        } else {
            assert!(graph.triples.is_empty() && graph.seed_entities.is_empty());
            assert!(linked.is_empty());
        }
        assert!(!got.turn.receipt.delivered_key("unrelated-copy"));
    }
    Ok(())
}

#[test]
fn an_old_claim_never_revives_after_aba_edit_or_recreation() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let b = open(&dir)?;
    let id = b.remember("note", TEXT, Public)?.memory_id;
    extract(&b, &id, Public)?;
    b.remember("note", TEXT, Public)?;
    assert_eq!(b.triples_from_memory(&id)?.len(), 1);
    b.remember("note", "The record was corrected.", Public)?;
    assert!(b.recall_graph("Mark", Public)?.seed_entities.is_empty());
    b.remember("note", TEXT, Public)?;
    assert!(b.triples_from_memory(&id)?.is_empty());
    assert!(b.recall_graph("Mark", Public)?.triples.is_empty());
    extract(&b, &id, Public)?;
    assert_eq!(b.recall_graph("Mark", Public)?.triples.len(), 1);
    b.forget("note")?;
    let new = b.remember("note", TEXT, Public)?;
    assert!(b.triples_from_memory(&new.memory_id)?.is_empty());
    let graph = b.recall_graph("Mark", Public)?;
    assert!(graph.triples.is_empty() && graph.seed_entities.is_empty());
    // Independent assertions have their own lifecycle.
    b.assert("Mark", "studies", "Library", 1.0, Public)?;
    assert_eq!(b.recall_graph("Mark", Public)?.triples.len(), 1);
    Ok(())
}

#[test]
fn read_only_graph_sources_share_the_turn_clock_and_exclusions() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let b = open(&dir)?;
    let source = b
        .remember_with(
            "fact",
            TEXT,
            RememberOpts {
                visibility: Public,
                session_id: Some("active".into()),
                ..Default::default()
            },
        )?
        .memory_id;
    extract(&b, &source, Public)?;
    drop(b);
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    let end = chrono::Utc::now() + chrono::Duration::hours(1);
    db.execute(
        "UPDATE memories SET valid_to=?1 WHERE key='fact'",
        [end.to_rfc3339()],
    )?;
    let writer = open(&dir)?;
    let b = Brain::builder()
        .data_dir(dir.path())
        .ontology_path("../spectral-graph/tests/fixtures/brain_ontology.toml")
        .read_only(true)
        .build()?;
    let just_before = end - chrono::Duration::nanoseconds(1);
    for (when, session, visible) in [
        (just_before, "other", true),
        (just_before, "active", false),
        (end, "other", false),
    ] {
        let context = RecognitionContext::empty()
            .with_session(session)
            .with_now(when);
        let direct = b.recall_graph_in_context("Mark", Public, &context)?;
        let request = TurnRequest::query("Mark", Public).with_context(context);
        let basic = writer.prepare_turn(&request).with_graph().deliver()?;
        for graph in [&direct, basic.graph.as_ref().unwrap()] {
            assert_eq!(graph.triples.len(), usize::from(visible));
            assert_eq!(graph.seed_entities.len(), usize::from(visible));
            assert_eq!(graph.triple_sources.len(), graph.triples.len());
        }
    }
    assert!(extract(&b, &source, Private).is_err());
    db.execute(
        "UPDATE memories SET visibility='private' WHERE key='fact'",
        [],
    )?;
    assert!(b.recall_graph("Mark", Public)?.triples.is_empty());
    db.execute(
        "UPDATE memories SET visibility='public' WHERE key='fact'",
        [],
    )?;
    assert!(b.triples_from_memory(&source)?.is_empty());
    assert!(b.recall_graph("Mark", Private)?.triples.is_empty());
    Ok(())
}
