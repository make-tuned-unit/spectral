//! A hidden relationship cannot move a visible node or suppress a public fact.
use chrono::Utc;
use spectral_core::visibility::Visibility::{Org, Private, Public, Team};
use spectral_graph::{
    brain::{Brain, BrainConfig},
    graph_store::GraphStore,
};
use tempfile::TempDir;

fn open(dir: &TempDir) -> anyhow::Result<Brain> {
    let file = dir.path().join("ontology.toml");
    if !file.exists() {
        let mut definition = String::from("version = 1\n");
        for name in ["Oak", "Pine", "Elm", "Beech", "Spruce"] {
            definition.push_str(&format!(
                "[[entity]]\ntype = \"tree\"\ncanonical = {:?}\naliases = [{:?}]\nvisibility = \"private\"\n",name.to_ascii_lowercase(),name));
        }
        definition.push_str(
            r#"
[[predicate]]
name = "near"
domain = ["tree"]
range = ["tree"]

[[predicate]]
name = "partner"
domain = ["tree"]
range = ["tree"]
single_valued = true
"#,
        );
        std::fs::write(&file, definition)?;
    }
    Ok(Brain::open(BrainConfig {
        data_dir: dir.path().into(),
        ontology_path: file,
        ..Default::default()
    })?)
}

#[test]
fn private_claims_do_not_move_either_public_endpoint_or_its_documents() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let b = open(&dir)?;
    let text = "Oak and Pine";
    let claim = b.assert("Oak", "near", "Pine", 0.9, Public)?;
    b.ingest_document("public catalog", text, Public)?;
    let before = b.recall_graph("Oak", Public)?;
    let clock = Utc::now();
    assert_eq!(before.triples.len(), 1);
    assert_eq!(before.neighborhood.documents.len(), 1);
    b.assert("Oak", "near", "Elm", 1.0, Private)?;
    b.assert("Beech", "near", "Pine", 1.0, Team)?;
    b.ingest_document("restricted filename", text, Private)?;
    drop(b);
    let b = open(&dir)?;
    for hood in [
        b.recall_graph("Oak", Public)?,
        b.recall_graph_at("Oak", Public, clock)?,
    ] {
        assert_eq!(hood.triples.len(), 1);
        assert_eq!(hood.triples[0].to, claim.object.entity_id);
        assert_eq!(hood.neighborhood.entities.len(), 2);
        assert_eq!(hood.neighborhood.documents.len(), 1);
        assert_eq!(hood.neighborhood.documents[0].source, "public catalog");
        for (a, b) in hood
            .neighborhood
            .entities
            .iter()
            .zip(&before.neighborhood.entities)
        {
            assert_eq!(
                (a.id, a.created_at, a.updated_at, a.visibility),
                (b.id, b.created_at, b.updated_at, b.visibility)
            );
        }
    }
    assert_eq!(b.recall_graph("Oak", Private)?.triples.len(), 3);
    Ok(())
}

#[test]
fn a_new_public_origin_cannot_publish_private_descriptions_or_move_old_evidence(
) -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let b = open(&dir)?;
    let c = b.assert("Oak", "near", "Beech", 0.8, Private)?;
    b.set_entity_description(&c.subject.entity_id, "private location")?;
    b.ingest_document("private notes", "Oak", Private)?;
    let then = Utc::now();
    b.assert("Oak", "near", "Elm", 0.8, Public)?;
    b.ingest_document("open notes", "Oak", Public)?;
    let view = b.recall_graph("Oak", Public)?;
    assert_eq!(view.triples.len(), 1);
    assert!(view
        .neighborhood
        .entities
        .iter()
        .all(|e| e.description.is_none()));
    assert_eq!(view.neighborhood.documents[0].source, "open notes");
    assert!(b
        .recall_graph_at("Oak", Public, then)?
        .seed_entities
        .is_empty());
    let older = b.recall_graph_at("Oak", Private, then)?;
    assert_eq!(older.triples.len(), 1);
    assert_eq!(older.neighborhood.documents[0].source, "private notes");
    assert_eq!(
        older.neighborhood.entities[0].description.as_deref(),
        Some("private location")
    );
    drop(b);
    let readonly = GraphStore::open_read_only(&dir.path().join("graph.sqlite"))?;
    let view = readonly.neighborhood_scoped(&c.subject.entity_id, 2, Public, Utc::now())?;
    assert_eq!(view.triples.len(), 1);
    assert_eq!(view.documents[0].source, "open notes");
    assert!(view.entities.iter().all(|e| e.description.is_none()));
    Ok(())
}

#[test]
fn one_current_object_per_audience_including_reverse_traversal() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let b = open(&dir)?;
    let mut history = Vec::new();
    for (scope, object) in [
        (Public, "Pine"),
        (Org, "Beech"),
        (Team, "Elm"),
        (Private, "Spruce"),
        (Team, "Spruce"),
        (Org, "Pine"),
        (Public, "Pine"),
    ] {
        let claim = b.assert("Oak", "partner", object, 1.0, scope)?;
        history.push((scope, claim.object.entity_id, Utc::now()));
        for s in [Private, Team, Org, Public] {
            let expected = history
                .iter()
                .rev()
                .find(|(v, _, _)| v.allows(s))
                .unwrap()
                .1;
            let actual = b.recall_graph("Oak", s)?;
            assert_eq!(actual.triples.len(), 1, "{s:?} after {scope:?}");
            assert_eq!(actual.triples[0].to, expected, "{s:?} after {scope:?}");
            let incoming = b.store().neighborhood_scoped(&expected, 1, s, Utc::now())?;
            assert_eq!(incoming.triples.len(), 1);
        }
    }
    drop(b);
    let b = open(&dir)?;
    for (i, &(_, _, at)) in history.iter().enumerate() {
        for s in [Private, Team, Org, Public] {
            let pick = history[..=i]
                .iter()
                .rev()
                .find(|(v, _, _)| v.allows(s))
                .unwrap();
            let actual = b.recall_graph_at("Oak", s, at)?;
            assert_eq!(actual.triples.len(), 1, "{i} {s:?}");
            assert_eq!(actual.triples[0].to, pick.1);
        }
    }
    Ok(())
}

#[test]
fn a_failed_edge_or_mention_rolls_back_every_new_origin() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = open(&dir)?;
    brain.assert("Oak", "near", "Beech", 0.7, Private)?;
    let db = rusqlite::Connection::open(dir.path().join("graph.sqlite"))?;
    db.execute_batch(
        "CREATE TRIGGER fail_edge BEFORE INSERT ON triple BEGIN SELECT RAISE(ABORT,'fixture edge failure'); END;
         CREATE TRIGGER fail_mention BEFORE INSERT ON mention BEGIN SELECT RAISE(ABORT,'fixture mention failure'); END;",
    )?;
    assert!(brain.assert("Oak", "near", "Elm", 1.0, Public).is_err());
    assert!(brain
        .ingest_document("test document", "Oak and Pine", Public)
        .is_err());
    drop(brain);
    let brain = open(&dir)?;
    for name in ["Oak", "Elm", "Pine"] {
        assert!(brain.recall_graph(name, Public)?.seed_entities.is_empty());
    }
    assert_eq!(brain.recall_graph("Oak", Private)?.triples.len(), 1);
    for table in [
        "entity_origin",
        "document",
        "mention",
        "document_origin",
        "mention_origin",
    ] {
        let n: i64 = db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?;
        assert_eq!(n, 0, "{table}");
    }
    Ok(())
}

#[test]
fn read_only_pre_origin_database_is_not_migrated() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = open(&dir)?;
    let old = brain.assert("Oak", "near", "Pine", 1.0, Public)?;
    brain.ingest_document("catalog", "Oak", Public)?;
    drop(brain);
    let path = dir.path().join("graph.sqlite");
    let db = rusqlite::Connection::open(&path)?;
    // Recreate the earlier layout inside this disposable fixture only.
    db.execute_batch(
        "DROP TRIGGER entity_clear_origins;
         DROP TRIGGER entity_remove_origins;
         DROP TRIGGER document_clear_origins;
         DROP TRIGGER document_remove_origins;
         DROP TABLE mention_origin;
         DROP TABLE document_origin;
         DROP TABLE entity_origin;",
    )?;
    let catalog = || {
        db.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='entity_origin'",
            [],
            |r| r.get::<_, i64>(0),
        )
    };
    let reader = GraphStore::open_read_only(&path)?;
    let view = reader.neighborhood_scoped(&old.subject.entity_id, 1, Public, Utc::now())?;
    assert_eq!(view.triples.len(), 1);
    assert_eq!(view.documents.len(), 1);
    assert_eq!(catalog()?, 0);
    drop(reader);
    let brain = open(&dir)?;
    assert_eq!(catalog()?, 1);
    brain.assert("Oak", "near", "Elm", 0.8, Private)?;
    assert_eq!(brain.recall_graph("Oak", Public)?.triples.len(), 1);
    Ok(())
}

#[test]
fn a_sourced_replacement_only_retires_the_value_for_readers_who_can_see_it() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let b = open(&dir)?;
    let original = b.assert("Oak", "partner", "Pine", 1.0, Public)?;
    let write = |key: &str, value: &str| -> anyhow::Result<_> {
        let id = b
            .remember_with(
                key,
                "Early observation",
                spectral_graph::brain::RememberOpts {
                    visibility: Public,
                    session_id: Some("here".into()),
                    ..Default::default()
                },
            )?
            .memory_id;
        let claim = b.assert_typed_from(
            &id,
            ("tree", "Oak"),
            "partner",
            ("tree", value),
            0.8,
            Public,
        )?;
        Ok((id, claim))
    };
    let (id, next) = write("seen", "Elm")?;
    assert_eq!(b.triples_from_memory(&id)?.len(), 1);
    assert_eq!(
        b.recall_graph("Oak", Public)?.triples[0].to,
        next.object.entity_id
    );
    let here = spectral_cascade::RecognitionContext::empty().with_session("here");
    for v in [Public, Org, Team, Private] {
        for name in ["Oak", "Pine"] {
            let local = b.recall_graph_in_context(name, v, &here)?;
            assert_eq!(local.triples.len(), 1);
            assert_eq!(local.triples[0].to, original.object.entity_id);
            assert_eq!(local.triple_sources, [None]);
        }
    }
    b.forget("seen")?;
    let after = b.recall_graph("Oak", Private)?;
    assert_eq!(after.triples.len(), 1);
    assert_eq!(after.triples[0].to, original.object.entity_id);
    // Reasserting the same object independently must survive revocation.
    let (_id, claim) = write("second", "Elm")?;
    b.assert("Oak", "partner", "Elm", 1.0, Public)?;
    b.forget("second")?;
    let after = b.recall_graph("Oak", Public)?;
    assert_eq!(after.triples.len(), 1);
    assert_eq!(after.triples[0].to, claim.object.entity_id);
    assert_eq!(after.triple_sources, [None]);
    Ok(())
}
