//! The prepared SQLite path must return the full, ordered result of the
//! general scorer, even when most postings belong to interchangeable rows.
use rusqlite::Connection;
use spectral_recognition::{
    RecognitionConfig, RecognitionEngine, RecognitionScope, SqliteRecognitionStore, Verdict,
};
use std::collections::HashSet;

type Engine = RecognitionEngine<SqliteRecognitionStore>;
const COMMON: &str = "Checked the ferry connection from Halifax to Dartmouth before rehearsal";

/// The feature tables' ID column in this file's layout.
fn id_column(e: &Engine) -> &'static str {
    if e.store().keyed() {
        "memory_key"
    } else {
        "memory_id"
    }
}

fn compare(e: &Engine, scope: &RecognitionScope, ids: &HashSet<String>, query: &str) {
    let expected = e.recognize_in(query, Some(ids)).unwrap();
    let actual = e.recognize_prepared(query, scope).unwrap();
    assert_eq!(
        serde_json::to_vec(&actual).unwrap(),
        serde_json::to_vec(&expected).unwrap(),
        "{query:?} in scope of {}",
        ids.len()
    );
}

/// Text IDs, 16-hex IDs that a keyed file stores as integers, or a mix with
/// digits-only text. SQLite returns every key before every text ID, which
/// the prepared path must undo.
fn visit_id(naming: usize, i: usize) -> String {
    let hex = format!(
        "{:016x}",
        (i as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15)
    );
    match (naming, i % 3) {
        (0, _) => format!("visit-{i}"),
        (1, _) | (_, 0) => hex,
        (_, 1) => format!("visit-{i}"),
        // Digits only: text, never a key, in either layout.
        _ => format!("{}", 100_000 + i),
    }
}

#[test]
fn identical_results_across_overlapping_groups_limits_and_channels() {
    for naming in 0..3 {
        let [text, keyed] =
            [true, false].map(|text_layout| overlapping_groups(naming, text_layout));
        assert!(text == keyed, "naming {naming}: the layouts disagree");
    }
}

fn overlapping_groups(naming: usize, text_layout: bool) -> Vec<Vec<u8>> {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("recognition.db");
    if text_layout {
        SqliteRecognitionStore::create_text_layout(&db).unwrap();
    }
    let mut writer = Engine::new(
        SqliteRecognitionStore::open(&db).unwrap(),
        Default::default(),
    );
    assert_eq!(writer.store().keyed(), !text_layout);
    let mut probes = Vec::new();
    for i in (0..96).rev() {
        let line = format!(
            "Project-{} discovery call with Robin before {} rehearsal at terminal-{}",
            i % 3,
            if i % 2 == 0 { "violin" } else { "guitar" },
            i % 5
        );
        if i % 9 == 0 {
            probes.push(line.clone());
        }
        writer.enroll(&visit_id(naming, i), &line).unwrap();
    }
    // Lexically last, but its extra features distinguish it from the crowd.
    let special = "Project-1 discovery call with Robin before violin rehearsal at terminal-2 via the express shuttle";
    writer.enroll("zz-last", special).unwrap();
    probes.extend(
        [
            special,
            "violin rehearsal",
            "rehearsal at terminal-2",
            "unknown",
            "",
            "Project-2 discovery call with Robin",
        ]
        .map(String::from),
    );
    let ids: HashSet<_> = (0..96)
        .filter(|i| i % 7 != 0)
        .map(|i| visit_id(naming, i))
        .chain(["zz-last".to_string()])
        .collect();
    let scope = ids
        .iter()
        .cloned()
        .chain(["zz-last".to_string()])
        .collect::<RecognitionScope>();
    assert_eq!(scope.len(), ids.len());
    let mut results = Vec::new();
    for (traces, evidence, weight) in [
        (5, 12, 3.0),
        (0, 0, 3.0),
        (1, 1, 3.0),
        (3, 7, 0.0),
        (32, 2, 3.0),
        (2, 35, 3.0),
    ] {
        let mut cfg = RecognitionConfig::default();
        cfg.score.max_traces = traces;
        cfg.score.max_evidence = evidence;
        cfg.minhash.weight = weight;
        let reader = Engine::new(SqliteRecognitionStore::open_read_only(&db).unwrap(), cfg);
        assert_eq!(reader.store().keyed(), !text_layout);
        for q in probes.iter().chain(probes.iter().rev()) {
            compare(&reader, &scope, &ids, q);
            results
                .push(serde_json::to_vec(&reader.recognize_prepared(q, &scope).unwrap()).unwrap());
        }
    }
    results
}

#[test]
fn equal_sized_scopes_and_local_and_external_edits_invalidate_all_channels() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("index.db");
    let mut writer = Engine::new(
        SqliteRecognitionStore::open(&db).unwrap(),
        Default::default(),
    );
    let reader = Engine::new(
        SqliteRecognitionStore::open_read_only(&db).unwrap(),
        Default::default(),
    );
    let mut sets = Vec::new();
    for prefix in ["a", "b"] {
        let ids: HashSet<_> = (0..20).map(|i| format!("{prefix}-{i:02}")).collect();
        for id in &ids {
            writer.enroll(id, COMMON).unwrap();
        }
        sets.push((ids.iter().cloned().collect::<RecognitionScope>(), ids));
    }
    for (scope, ids) in sets.iter().chain(sets.iter().rev()) {
        for e in [&reader, &writer] {
            compare(e, scope, ids, COMMON);
            compare(e, scope, ids, COMMON);
        }
    }
    let (scope, ids) = &sets[0];
    assert_eq!(
        reader.recognize_prepared(COMMON, scope).unwrap().verdict,
        Verdict::Familiar
    );
    // Same scope object, same id, different revision. Recheck the actual
    // voters before and after the write on both open connections.
    writer
        .enroll_versioned("a-00", "Rescheduled a studio session at noon", "revised")
        .unwrap();
    writer.forget("a-01").unwrap();
    for e in [&reader, &writer] {
        compare(e, scope, ids, COMMON);
        compare(e, scope, ids, "Rescheduled a studio session at noon");
        let hit = e.recognize_prepared(COMMON, scope).unwrap();
        assert_eq!(hit.traces[0].memory_id, "a-02");
    }
    // Retain a matching band without its signature. It cannot vote.
    let raw = Connection::open(&db).unwrap();
    let column = id_column(&writer);
    raw.execute(
        &format!("DELETE FROM recognition_minhash_sig WHERE {column} = 'a-02'"),
        [],
    )
    .unwrap();
    compare(&reader, scope, ids, COMMON);
    // A noncanonical stored label requires the uncompressed evidence path.
    raw.execute(
        &format!(
            "UPDATE recognition_pairs SET label='different stored label' WHERE {column}='a-03'"
        ),
        [],
    )
    .unwrap();
    compare(&reader, scope, ids, COMMON);
}

#[test]
fn a_small_display_limit_cannot_hide_an_equal_runner_up() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = RecognitionConfig::default();
    config.score.max_traces = 1;
    config.score.max_evidence = 0;
    config.score.discriminative_margin = true;
    let mut engine = Engine::new(
        SqliteRecognitionStore::open(&dir.path().join("sidecar.db")).unwrap(),
        config,
    );
    let ids: HashSet<_> = (0..50).map(|i| i.to_string()).collect();
    for id in &ids {
        engine.enroll(id, COMMON).unwrap();
    }
    let scope = ids.iter().cloned().collect();
    compare(&engine, &scope, &ids, COMMON);
    let r = engine.recognize_prepared(COMMON, &scope).unwrap();
    assert_eq!(r.verdict, Verdict::Familiar);
    assert_eq!(r.traces.len(), 1);
    assert!(r.evidence.is_empty());
}

#[test]
fn writable_upgrade_drops_only_duplicate_indexes_and_preserves_results() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("index.db");
    let mut e = Engine::new(
        SqliteRecognitionStore::open(&path).unwrap(),
        Default::default(),
    );
    e.enroll("ferry", COMMON).unwrap();
    let expected = serde_json::to_vec(&e.recognize(COMMON).unwrap()).unwrap();
    drop(e);
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE INDEX idx_rec_pairs_hash ON recognition_pairs(hash);
         CREATE INDEX idx_rec_grams_hash ON recognition_grams(hash);
         CREATE INDEX idx_rec_minhash_band ON recognition_minhash_bands(band_hash);",
    )
    .unwrap();
    let count = || {
        db.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type='index' AND name LIKE 'idx_rec_%'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    let ro = Engine::new(
        SqliteRecognitionStore::open_read_only(&path).unwrap(),
        Default::default(),
    );
    assert_eq!(
        serde_json::to_vec(&ro.recognize(COMMON).unwrap()).unwrap(),
        expected
    );
    assert_eq!(count(), 6);
    drop(ro);
    let mut e = Engine::new(
        SqliteRecognitionStore::open(&path).unwrap(),
        Default::default(),
    );
    assert_eq!(count(), 3);
    for (table, column) in [
        ("recognition_pairs", "hash"),
        ("recognition_grams", "hash"),
        ("recognition_minhash_bands", "band_hash"),
    ] {
        let plan: String = db
            .query_row(
                &format!(
                    "EXPLAIN QUERY PLAN SELECT {} FROM {table} WHERE {column}=0",
                    id_column(&e)
                ),
                [],
                |r| r.get(3),
            )
            .unwrap();
        assert!(plan.contains("USING PRIMARY KEY"), "{plan}");
    }
    assert_eq!(
        serde_json::to_vec(&e.recognize(COMMON).unwrap()).unwrap(),
        expected
    );
    assert!(e.forget("ferry").unwrap());
    assert_eq!(e.recognize(COMMON).unwrap().verdict, Verdict::Novel);
}

#[test]
fn long_repeated_documents_survive_cache_eviction() {
    // More than 512 shared shingles forces eviction while the query is
    // still consuming earlier lists. A late distinctive feature must win.
    let dir = tempfile::tempdir().unwrap();
    let mut engine = Engine::new(
        SqliteRecognitionStore::open(&dir.path().join("index.db")).unwrap(),
        Default::default(),
    );
    let body = (0..550)
        .map(|i| format!("task-{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let ids: HashSet<_> = (0..18).map(|i| format!("copy-{i:02}")).collect();
    for id in &ids {
        engine.enroll(id, &format!("{body} {id}")).unwrap();
    }
    let scope = ids.iter().cloned().collect();
    for id in ["copy-17", "copy-01", "copy-17"] {
        let q = format!("{body} {id}");
        compare(&engine, &scope, &ids, &q);
        let r = engine.recognize_prepared(&q, &scope).unwrap();
        assert_eq!(r.traces[0].memory_id, id);
    }
}

#[test]
fn rotating_scopes_preserve_all_votes_after_sorted_insertions_and_removals() {
    for naming in 0..3 {
        rotating_scopes(naming);
    }
}

fn rotating_scopes(naming: usize) {
    let dir = tempfile::tempdir().unwrap();
    let mut engine = Engine::new(
        SqliteRecognitionStore::open(&dir.path().join("sidecar.db")).unwrap(),
        Default::default(),
    );
    let other = "Purchased a bright yellow garden umbrella in a cafe by the market";
    let mut sets: [HashSet<String>; 4] = Default::default();
    for i in 0..128 {
        let id = visit_id(naming, i);
        engine
            .enroll_versioned(&id, if i % 2 == 0 { COMMON } else { other }, "old")
            .unwrap();
        for set in &mut sets[(i % 3)..] {
            set.insert(id.clone());
        }
    }
    let mut scopes: [RecognitionScope; 4] =
        std::array::from_fn(|i| sets[i].iter().cloned().collect());
    for (scope, ids) in scopes.iter().zip(&sets) {
        compare(&engine, scope, ids, COMMON);
        compare(&engine, scope, ids, other);
    }
    // New and known IDs, as text and as hex on either side of the others.
    let (first, second) = (visit_id(naming, 0), visit_id(naming, 15));
    for (i, (id, query, minimum)) in [
        ("a", COMMON, 0),
        ("m-067x", other, 2),
        ("z", COMMON, 1),
        (&first, other, 3),
        ("m-067x", COMMON, 0),
        ("0000000000000001", COMMON, 1),
        ("a", "unrelated", 4),
        (&second, COMMON, 1),
        ("ffffffffffffff00", other, 0),
        ("0000000000000001", other, 2),
        ("m-067x", other, 3),
    ]
    .into_iter()
    .enumerate()
    {
        // A second owner must retain its own ID order even if its postings
        // were just transferred to the modified projection.
        let snapshot = scopes[3].clone();
        let snapshot_ids = sets[3].clone();
        let before = engine.store().revision().unwrap();
        engine
            .enroll_versioned(id, query, &format!("v{i}"))
            .unwrap();
        let after = engine.store().revision().unwrap();
        assert_eq!(
            engine.store().single_replacement(before, after).unwrap().0,
            id
        );
        engine.store().update_scopes(
            id.into(),
            scopes
                .iter_mut()
                .enumerate()
                .map(|(level, view)| (view, level >= minimum)),
            before,
            after,
        );
        for (level, (scope, ids)) in scopes.iter().zip(&mut sets).enumerate() {
            if level >= minimum {
                ids.insert(id.to_string());
            } else {
                ids.remove(id);
            }
            for q in [COMMON, other, "ferry connection", "the market", query] {
                compare(&engine, scope, ids, q);
            }
        }
        compare(&engine, &snapshot, &snapshot_ids, COMMON);
        compare(&engine, &snapshot, &snapshot_ids, other);
    }
    let before = engine.store().revision().unwrap();
    engine.enroll_versioned("one", COMMON, "one").unwrap();
    engine.enroll_versioned("two", COMMON, "two").unwrap();
    let after = engine.store().revision().unwrap();
    assert!(engine.store().single_replacement(before, after).is_none());
}

#[test]
fn alternating_exclusions_preserve_frequencies_ties_and_cached_postings() {
    let dir = tempfile::tempdir().unwrap();
    let mut engine = Engine::new(
        SqliteRecognitionStore::open(&dir.path().join("recognition.db")).unwrap(),
        Default::default(),
    );
    let mut ids = HashSet::new();
    for i in 0..64 {
        let id = format!("visit-{i:02}");
        engine
            .enroll(
                &id,
                if i % 5 == 0 {
                    "Ferry schedule for Halifax"
                } else {
                    COMMON
                },
            )
            .unwrap();
        ids.insert(id);
    }
    let scope: RecognitionScope = ids.iter().cloned().collect();
    for range in [0..0, 0..48, 16..64, 0..64, 1..63, 0..0] {
        let excluded: HashSet<_> = range
            .map(|i| format!("visit-{i:02}"))
            .chain(["other-visibility".to_owned()])
            .collect();
        let visible = ids.difference(&excluded).cloned().collect();
        for query in [COMMON, "Ferry schedule for Halifax", "rehearsal", "unseen"] {
            let actual = engine
                .recognize_prepared_excluding(query, &scope, &excluded)
                .unwrap();
            let expected = engine.recognize_in(query, Some(&visible)).unwrap();
            assert_eq!(
                serde_json::to_vec(&actual).unwrap(),
                serde_json::to_vec(&expected).unwrap()
            );
        }
    }
}

#[test]
fn label_collision_fallback_keeps_the_active_session_excluded() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("recognition.db");
    let mut engine = Engine::new(
        SqliteRecognitionStore::open(&db).unwrap(),
        Default::default(),
    );
    for id in ["earlier", "active"] {
        engine.enroll(id, COMMON).unwrap();
    }
    // A different stored label for an existing hash forces the general path.
    let changed = Connection::open(&db)
        .unwrap()
        .execute(
            &format!(
                "UPDATE recognition_pairs SET label = 'other' WHERE {} = 'active'",
                id_column(&engine)
            ),
            [],
        )
        .unwrap();
    assert!(changed > 0);
    let scope = ["earlier".to_owned(), "active".to_owned()]
        .into_iter()
        .collect();
    let expected = engine
        .recognize_in(COMMON, Some(&HashSet::from(["earlier".to_owned()])))
        .unwrap();
    let actual = engine
        .recognize_prepared_excluding(COMMON, &scope, &HashSet::from(["active".to_owned()]))
        .unwrap();
    assert_eq!(
        serde_json::to_vec(&actual).unwrap(),
        serde_json::to_vec(&expected).unwrap()
    );
}

#[test]
fn batch_masks_cross_word_boundaries_without_changing_evidence_or_order() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = RecognitionConfig::default();
    config.score.max_traces = 1;
    config.score.max_evidence = 3;
    let mut engine = Engine::new(
        SqliteRecognitionStore::open(&dir.path().join("recognition.db")).unwrap(),
        config,
    );
    let mut ids = HashSet::new();
    let rare = "Rainwater collected in the cistern behind the piano";
    for i in 0..131 {
        let id = format!("item-{i:03}");
        engine
            .enroll(&id, if i == 64 { rare } else { COMMON })
            .unwrap();
        ids.insert(id);
    }
    let scope: RecognitionScope = ids.iter().cloned().collect();
    let probes = [COMMON, rare, "", "the cistern", COMMON];
    for positions in [
        vec![],
        vec![0, 63, 64, 65, 127, 128, 130, 500],
        (0..131).filter(|&i| i != 64).collect(),
        (0..131).collect(),
        vec![500],
    ] {
        let excluded = positions
            .into_iter()
            .map(|i| format!("item-{i:03}"))
            .collect::<HashSet<_>>();
        let allowed = ids.difference(&excluded).cloned().collect();
        let got = engine
            .recognize_prepared_batch_excluding(&probes, &scope, &excluded)
            .unwrap();
        let reference: Vec<_> = probes
            .iter()
            .map(|q| engine.recognize_in(q, Some(&allowed)).unwrap())
            .collect();
        assert_eq!(
            serde_json::to_vec(&got).unwrap(),
            serde_json::to_vec(&reference).unwrap()
        );
    }
    assert!(engine
        .recognize_prepared_batch_excluding(&[], &scope, &ids)
        .unwrap()
        .is_empty());
}
