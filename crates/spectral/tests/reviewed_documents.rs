use spectral::{
    Brain, DocumentIndex,
    DocumentRanking::Passage,
    ReviewJudgment::{Rejected, Relevant},
    Visibility::{Private, Public, Team},
};

fn manuals() -> anyhow::Result<DocumentIndex> {
    DocumentIndex::build([
        ("a", "Cobalt export", "Recovery manual"),
        ("b", "Cobalt export", "Recovery manual"),
        ("c", "Indigo", "Zinc"),
    ])
}

#[test]
fn cite_two_distinct_questions_and_keep_the_original_rank() -> anyhow::Result<()> {
    let db = manuals()?;
    let a = db.review(
        "1",
        "Cobalt export",
        Public,
        [("b", Relevant), ("c", Relevant)],
    )?;
    let retry = db.review("2", "  COBALT   export!", Public, [("b", Relevant)])?;
    let other = db.review("3", "Cobalt export recovery", Public, [("b", Relevant)])?;
    let first = db.with_reviews([&retry, &a, &a])?;
    let rows = first.search("Cobalt export", 10)?;
    assert_eq!(rows.iter().map(|h| h.key).collect::<Vec<_>>(), ["b", "a"]);
    assert_eq!(rows[0].passage_rank, 2);
    assert_eq!(rows[0].support.len(), 1);
    assert_eq!(rows[0].support[0].review_id, "1");
    assert!((rows[0].score - rows[0].passage_score * 2.0).abs() < 1e-10);
    let both = db.with_reviews([&a, &retry, &other])?;
    let top = both.search("Cobalt export", 1)?;
    assert_eq!(top[0].support.len(), 2);
    assert_eq!(top[0].support[1].question, "Cobalt export recovery");
    assert!(top[0].score > rows[0].score);
    assert_eq!(
        top,
        db.with_reviews([&other, &retry, &a])?
            .search("Cobalt export", 1)?
    );
    assert_eq!(top, both.search("Cobalt export", 10)?[..1]);
    Ok(())
}

#[test]
fn conflicting_evidence_blocks_credit_without_erasing_the_direct_match() -> anyhow::Result<()> {
    let db = manuals()?;
    let a = db.review("1", "Cobalt export", Public, [("b", Relevant)])?;
    let b = db.review("2", "Cobalt export manual", Public, [("b", Relevant)])?;
    let c = db.review("3", "Cobalt export", Public, [("b", Rejected)])?;
    let reviewed = db.with_reviews([&a, &b, &c])?;
    let rows = reviewed.search("Cobalt export", 2)?;
    assert_eq!(rows[0].key, "a");
    assert_eq!(rows[1].support.len(), 2);
    assert_eq!(rows[1].score, rows[1].passage_score);
    assert_eq!(rows[1].rejection.unwrap().review_id, "3");
    Ok(())
}

#[test]
fn absence_and_unfamiliar_words_do_not_manufacture_support() -> anyhow::Result<()> {
    let db = manuals()?;
    let a = db.review("1", "Cobalt", Public, [("b", Relevant)])?;
    let reviewed = db.with_reviews([&a])?;
    // With one historical question and five unseen terms, cosine is
    // about 0.255. The sixth takes the same query below the 0.25 cutoff.
    let near = reviewed.search("Cobalt extra unknown unrelated words galore", 1)?;
    let expected = (1.0 + 5.0 * (1.0 + 2.0_f64.ln()).powi(2)).sqrt().recip();
    assert!((near[0].support[0].similarity - expected).abs() < 1e-10);
    for query in [
        "Cobalt extra unknown unrelated words galore mystery",
        "Recovery",
        "...",
        "",
    ] {
        let hits = reviewed.search(query, 100)?;
        let before = db.search(query, 100, Passage)?;
        assert_eq!(hits.len(), before.len());
        for (h, d) in hits.iter().zip(&before) {
            assert_eq!((h.key, h.score), (d.key, d.score));
            assert!(h.support.is_empty());
        }
    }
    assert!(reviewed.search("Cobalt", 0)?.is_empty());
    assert!(db.with_reviews([])?.search("Cobalt", 1)?[0]
        .support
        .is_empty());
    Ok(())
}

#[test]
fn changed_title_boundary_and_deleted_source_lose_credit() -> anyhow::Result<()> {
    let old = DocumentIndex::build([
        ("a", "co", "balt"),
        ("b", "cobalt", ""),
        ("c", "cobalt", ""),
    ])?;
    let r = old.review(
        "r",
        "Cobalt",
        Public,
        [("a", Relevant), ("b", Relevant), ("c", Relevant)],
    )?;
    let new = DocumentIndex::build([("a", "cobalt", ""), ("b", "cobalt", "")])?;
    let reviewed = new.with_reviews([&r])?;
    let rows = reviewed.search("cobalt", 10)?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].key, "b");
    assert!(rows[1].support.is_empty());
    let edited = DocumentIndex::build([("b", "cobalt", "updated")])?;
    assert!(edited.with_reviews([&r])?.search("cobalt", 1)?[0]
        .support
        .is_empty());
    Ok(())
}

#[test]
fn hidden_reviews_have_no_effect_even_on_vocabulary_or_id_conflicts() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    brain.remember("one", "Cobalt export", Public)?;
    let db = brain.document_index(Public)?;
    let r = db.review("record", "Cobalt export", Public, [("one", Relevant)])?;
    let hidden = db.review("record", "Cobalt", Team, [("one", Rejected)])?;
    let private = brain.document_index(Private)?;
    let through_private = private.review("p", "Cobalt export", Public, [("one", Rejected)])?;
    let expected = db.with_reviews([&r])?.search("Cobalt", 1)?;
    let actual = db
        .with_reviews([&hidden, &r, &through_private])?
        .search("Cobalt", 1)?;
    assert_eq!(expected, actual);
    assert!(actual[0].rejection.is_none());
    assert!(private
        .with_reviews([&r, &through_private])?
        .search("Cobalt", 1)?[0]
        .rejection
        .is_some());
    Ok(())
}

#[test]
fn malformed_or_conflicting_reviews_fail() -> anyhow::Result<()> {
    let db = manuals()?;
    for (id, q, key) in [
        (" ", "question", "a"),
        ("id", " ?!", "a"),
        ("id", "q", "absent"),
    ] {
        assert!(db.review(id, q, Public, [(key, Relevant)]).is_err());
    }
    assert!(db.review("1", "cobalt", Public, []).is_err());
    assert!(db
        .review("1", "cobalt", Public, [("a", Relevant), ("a", Rejected)])
        .is_err());
    let r = db.review("1", "cobalt", Public, [("a", Relevant)])?;
    let conflict = db.review("1", "cobalt", Public, [("a", Rejected)])?;
    assert!(db.with_reviews([&r, &conflict]).is_err());
    Ok(())
}

#[test]
fn comparison_recovers_a_displaced_hit_even_beyond_the_saved_ranks() -> anyhow::Result<()> {
    let keys: Vec<_> = (0..151).map(|i| format!("note-{i:03}")).collect();
    let db = DocumentIndex::build(keys.iter().map(|k| (k.as_str(), "Cobalt export", "")))?;
    let r = db.review(
        "prior",
        "Cobalt export",
        Public,
        keys[1..].iter().map(|k| (k.as_str(), Relevant)),
    )?;
    let reviewed = db.with_reviews([&r])?;
    for k in [0, 1, 10, 100, 150, 151, usize::MAX] {
        let mut union = reviewed.compare("cobalt export", k)?;
        assert_eq!(
            union.len(),
            if k == 0 {
                0
            } else {
                k.saturating_add(1).min(151)
            }
        );
        assert_eq!(reviewed.search("cobalt export", k)?, union[..k.min(151)]);
        union.sort_unstable_by_key(|h| h.passage_rank);
        if k > 0 {
            assert_eq!((union[0].rank, union[0].passage_rank), (151, 1));
        }
        let original = db.search("cobalt export", k, Passage)?;
        assert_eq!(
            union
                .iter()
                .take(k)
                .map(|h| (h.key, h.passage_score))
                .collect::<Vec<_>>(),
            original
                .iter()
                .map(|h| (h.key, h.score))
                .collect::<Vec<_>>()
        );
    }
    Ok(())
}
