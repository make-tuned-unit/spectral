use spectral::{Brain, DocumentIndex, DocumentRanking::*, Visibility};
use tempfile::tempdir;

#[test]
fn query_routing_counts_substantive_statements_before_search() {
    let for_query = spectral::DocumentRanking::for_query;
    for clue in [
        "",
        "One sentence.",
        "Why? Find the lock",
        "What changed in v3.2 today?",
        "3.14. One clue",
    ] {
        assert_eq!(for_query(clue), Passage, "{clue}");
    }
    for document in [
        "Lock held. Try recovery",
        "What changed? Check logs!",
        "First step\nSecond step",
        "Prix réduit; année record",
    ] {
        assert_eq!(for_query(document), TfIdf, "{document}");
    }
}

#[test]
fn empty_duplicate_and_opaque_keys() -> anyhow::Result<()> {
    assert!(DocumentIndex::build([("a", "", ""), ("a", "", "x")]).is_err());
    assert!(DocumentIndex::build([])?
        .search("a", 1, Passage)?
        .is_empty());
    let index = DocumentIndex::build([("secret", "", "yellow"), ("b", "", "")])?;
    for mode in [Bm25, TfIdf, Passage] {
        assert!(index.search("secret", 10, mode)?.is_empty());
        assert!(index.search("yellow", 0, mode)?.is_empty());
        assert!(index.search(" ... !!! ", 10, mode)?.is_empty());
    }
    Ok(())
}

#[test]
fn passage_uses_title_cooccurrence_and_partial_matches() -> anyhow::Result<()> {
    let index = DocumentIndex::build([
        ("scattered", "", "solar. wind."),
        ("together", "", "solar wind."),
        ("title", "solar wind", ""),
    ])?;
    let keys = |mode| -> anyhow::Result<Vec<_>> {
        Ok(index
            .search("solar wind", 3, mode)?
            .into_iter()
            .map(|h| h.key)
            .collect())
    };
    assert_eq!(keys(Bm25)?, ["scattered", "title", "together"]);
    assert_eq!(keys(Passage)?, ["title", "together", "scattered"]);
    assert!(index.search("solarwind", 3, Bm25)?.is_empty());
    assert_eq!(index.search("solarwind", 3, Passage)?.len(), 3);
    Ok(())
}

#[test]
fn numeric_reference_and_ties_are_stable() -> anyhow::Result<()> {
    let mut rows = [
        ("z", "", "café cats"),
        ("b", "", "café cats"),
        ("a", "", "dogs run"),
    ];
    let first = DocumentIndex::build(rows)?;
    rows.reverse();
    let second = DocumentIndex::build(rows)?;
    for mode in [Bm25, TfIdf, Passage] {
        let hits = first.search("CAFE cat", 5, mode)?;
        assert_eq!(hits, second.search("CAFE cat", 5, mode)?);
        assert_eq!(hits[0].key, "b");
        assert_eq!(hits[0].score, hits[1].score);
        assert_eq!(first.search("CAFE cat", 1, mode)?, hits[..1]);
    }
    let expected = 2.0 * (4.0_f64 / 2.5).ln();
    assert!((first.search("CAFE cat", 1, Bm25)?[0].score - expected).abs() < 1e-10);
    assert!((first.search("CAFE cat", 1, TfIdf)?[0].score - 1.0).abs() < 1e-10);
    Ok(())
}

#[test]
fn clearance_and_validity_filter_before_scoring() -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let brain = Brain::open(tmp.path())?;
    brain.remember("visible", "solar wind\nobserved today", Visibility::Public)?;
    let before = brain.document_index(Visibility::Public)?;
    brain.remember("hidden", "solar wind hidden", Visibility::Private)?;
    brain.remember("expired", "solar wind expired", Visibility::Public)?;
    brain.remember("future", "solar wind future", Visibility::Public)?;
    let db = rusqlite::Connection::open(tmp.path().join("memory.db"))?;
    db.execute(
        "UPDATE memories SET valid_to='2001-01-01' WHERE key='expired'",
        [],
    )?;
    db.execute(
        "UPDATE memories SET valid_from='2999-01-01' WHERE key='future'",
        [],
    )?;
    let public = brain.document_index(Visibility::Public)?;
    let private = brain.document_index(Visibility::Private)?;
    let direct = DocumentIndex::build([("visible", "solar wind", "observed today")])?;
    for mode in [Bm25, TfIdf, Passage] {
        let hits = public.search("solar wind", 10, mode)?;
        assert_eq!(hits, direct.search("solar wind", 10, mode)?);
        assert_eq!(hits, before.search("solar wind", 10, mode)?);
        assert_eq!(private.search("solar wind", 10, mode)?.len(), 2);
    }
    Ok(())
}

fn same_scores(a: &DocumentIndex, b: &DocumentIndex) -> anyhow::Result<()> {
    for query in [
        "solar wind",
        "Which ferry leaves Lisbon on Friday?",
        "The garden plan changed. Who moved the ferry?",
        "café naïve v2.3",
        "words nobody wrote",
    ] {
        for mode in [Bm25, TfIdf, Passage] {
            let bits = |i: &DocumentIndex| -> anyhow::Result<Vec<(String, u64)>> {
                Ok(i.search(query, 50, mode)?
                    .into_iter()
                    .map(|h| (h.key.to_owned(), h.score.to_bits()))
                    .collect())
            };
            assert_eq!(bits(a)?, bits(b)?, "{query} {mode:?}");
        }
    }
    Ok(())
}

#[test]
fn a_refreshed_index_equals_a_new_one() -> anyhow::Result<()> {
    use spectral::{DocumentChanges, TurnRequest};
    let tmp = tempdir()?;
    let brain = Brain::open(tmp.path())?;
    let save = |key: &str, text: &str| brain.remember(key, text, Visibility::Team);
    save(
        "ferry",
        "Ferry times\nThe Lisbon ferry leaves on Friday. Book early!",
    )?;
    save("garden", "The garden plan is set; seeds go in on Monday.")?;
    save("only", "Solar wind observed today")?;
    save("cafe", "café naïve v2.3 build")?;
    let mut index = brain.document_index(Visibility::Team)?;

    // New, edited with more sentences, forgotten, expired, not yet valid,
    // hidden from this audience, and the last holder of "solar" gone.
    save("new", "Who moved the ferry? The garden crew did.")?;
    save(
        "garden",
        "Garden plan\nChanged. Seeds wait. The ferry carries them; Friday.",
    )?;
    brain.forget("only")?;
    save("expired", "solar wind expired")?;
    save("future", "solar wind future")?;
    brain.remember("hidden", "solar wind hidden", Visibility::Private)?;
    let db = rusqlite::Connection::open(tmp.path().join("memory.db"))?;
    db.execute(
        "UPDATE memories SET valid_to='2001-01-01' WHERE key='expired'",
        [],
    )?;
    db.execute(
        "UPDATE memories SET valid_from='2999-01-01' WHERE key='future'",
        [],
    )?;

    // A turn given the stale index updates a copy of it, and delivers and
    // ranks exactly what a new index would.
    let fresh = brain.document_index(Visibility::Team)?;
    let routed = |i: &DocumentIndex| -> anyhow::Result<(bool, Vec<String>)> {
        let request = TurnRequest::query("Which ferry leaves on Friday?", Visibility::Team);
        let result = brain
            .prepare_turn(&request)
            .with_routed_documents(i, 3)
            .deliver()?;
        let keys = result.turn.hits.iter().map(|h| h.key.clone()).collect();
        Ok((result.reused_document_index, keys))
    };
    assert_eq!(routed(&index)?, (false, routed(&fresh)?.1));
    let review = fresh.review(
        "r1",
        "Which ferry leaves on Friday?",
        Visibility::Team,
        [("garden", spectral::ReviewJudgment::Relevant)],
    )?;
    let reviewed = |i: &DocumentIndex| -> anyhow::Result<(bool, Vec<spectral::SourceRank>)> {
        let request = TurnRequest::query("Who carries the seeds on the ferry?", Visibility::Team);
        let result = brain
            .prepare_turn(&request)
            .with_reviewed_index(i, std::slice::from_ref(&review), 3)
            .deliver()?;
        Ok((result.reused_document_index, result.ranks))
    };
    let (reused, ranks) = reviewed(&index)?;
    assert!(!reused && !ranks.is_empty());
    assert_eq!(ranks, reviewed(&fresh)?.1);

    let changes = brain.refresh_document_index(&mut index)?;
    let expected = DocumentChanges {
        added: 2,
        removed: 2,
        kept: 2,
    };
    assert_eq!(changes, expected);
    same_scores(&index, &fresh)?;
    assert_eq!(reviewed(&index)?, (true, ranks));
    assert!(index.search("solar", 5, Bm25)?.is_empty());

    // A turn reuses the refreshed index and delivers what a new one would.
    let ask = |i: &DocumentIndex| -> anyhow::Result<(bool, Vec<String>)> {
        let request = TurnRequest::query("Which ferry leaves on Friday?", Visibility::Team);
        let result = brain
            .prepare_turn(&request)
            .with_routed_documents(i, 3)
            .deliver()?;
        let keys = result.turn.hits.iter().map(|h| h.key.clone()).collect();
        Ok((result.reused_document_index, keys))
    };
    let (reused, keys) = ask(&index)?;
    assert!(reused);
    assert_eq!(keys, ask(&fresh)?.1);

    // Nothing changed, so nothing is read again.
    let unchanged = DocumentChanges {
        added: 0,
        removed: 0,
        kept: 4,
    };
    assert_eq!(brain.refresh_document_index(&mut index)?, unchanged);
    Ok(())
}

/// The stored hash stands for the text. An edit made outside Spectral that
/// keeps the hash is not seen, and clearing the hash makes it read again.
#[test]
fn a_refresh_reads_text_only_when_its_hash_changes() -> anyhow::Result<()> {
    use spectral::DocumentChanges;
    let tmp = tempdir()?;
    let brain = Brain::open(tmp.path())?;
    brain.remember("a", "The café ferry leaves at nine.", Visibility::Private)?;
    brain.remember("b", "Garden plan for Monday.", Visibility::Private)?;
    let mut index = brain.document_index(Visibility::Private)?;
    let db = rusqlite::Connection::open(tmp.path().join("memory.db"))?;
    db.execute(
        "UPDATE memories SET content='Solar wind.' WHERE key='a'",
        [],
    )?;
    let kept = DocumentChanges {
        added: 0,
        removed: 0,
        kept: 2,
    };
    assert_eq!(brain.refresh_document_index(&mut index)?, kept);
    assert_eq!(index.search("ferry", 5, Bm25)?.len(), 1);
    assert!(index.search("solar", 5, Bm25)?.is_empty());

    db.execute("UPDATE memories SET content_hash=NULL WHERE key='a'", [])?;
    let reread = DocumentChanges {
        added: 1,
        removed: 1,
        kept: 1,
    };
    assert_eq!(brain.refresh_document_index(&mut index)?, reread);
    same_scores(&index, &brain.document_index(Visibility::Private)?)?;
    assert_eq!(index.search("solar", 5, Bm25)?.len(), 1);
    Ok(())
}

#[test]
fn bulk_refresh_preserves_current_public_scores_across_all_rankers() -> anyhow::Result<()> {
    use spectral::{DocumentChanges, TurnRequest};
    let tmp = tempdir()?;
    let brain = Brain::open(tmp.path())?;
    let save = |prefix: &str, i: usize, word: &str| {
        brain.remember(
            &format!("{prefix}-{i}"),
            &format!("{prefix} ferry {i}\nCafé on Friday! {word} {i}. Ferry {word}."),
            Visibility::Public,
        )
    };
    for i in 0..36 {
        save("stable", i, "Lisbon")?;
        save("changing", i, "obsolete")?;
        save("expires", i, "obsolete")?;
    }
    let mut index = brain.document_index(Visibility::Public)?;
    assert_eq!(index.search("obsolete", 200, TfIdf)?.len(), 72);
    for i in 0..36 {
        save("changing", i, "renewed")?;
    }
    for i in 0..6 {
        brain.forget(&format!("stable-{i}"))?;
        save("incoming", i, "renewed")?;
    }
    brain.remember("hidden", "Ferry obsolete. Friday.", Visibility::Private)?;
    let conn = rusqlite::Connection::open(tmp.path().join("memory.db"))?;
    assert_eq!(
        conn.execute(
            "UPDATE memories SET valid_to='2001-01-01' WHERE key LIKE 'expires-%'",
            []
        )?,
        36
    );
    let read = |i: &DocumentIndex| -> anyhow::Result<_> {
        let request = TurnRequest::query("Which ferry was renewed on Friday?", Visibility::Public);
        let answer = brain
            .prepare_turn(&request)
            .with_routed_documents(i, 12)
            .deliver()?;
        Ok((
            answer.reused_document_index,
            answer
                .turn
                .hits
                .into_iter()
                .map(|h| h.key)
                .collect::<Vec<_>>(),
        ))
    };
    let fresh = brain.document_index(Visibility::Public)?;
    let expected = read(&fresh)?.1;
    assert!(!expected.is_empty());
    assert_eq!(read(&index)?, (false, expected.clone()));
    assert_eq!(
        brain.refresh_document_index(&mut index)?,
        DocumentChanges {
            kept: 30,
            removed: 78,
            added: 42,
        }
    );
    for mode in [Bm25, TfIdf, Passage] {
        assert!(index.search("obsolete", 200, mode)?.is_empty());
        for q in [
            "ferry",
            "Café Friday renewed",
            "Lisbon",
            "renewed ferry unknown",
        ] {
            let bits = |i: &DocumentIndex| -> anyhow::Result<_> {
                Ok(i.search(q, 200, mode)?
                    .into_iter()
                    .map(|h| (h.key.to_owned(), h.score.to_bits()))
                    .collect::<Vec<_>>())
            };
            assert_eq!(bits(&index)?, bits(&fresh)?);
        }
    }
    assert_eq!(read(&index)?, (true, expected));
    assert_eq!(
        brain.refresh_document_index(&mut index)?,
        DocumentChanges {
            kept: 72,
            ..Default::default()
        }
    );
    Ok(())
}
