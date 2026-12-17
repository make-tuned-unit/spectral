use spectral::{
    turn::{
        associations::{AssociationExample, AssociationKeys, AssociationModel},
        title_reviews::{PreparedReviews, TitleCandidate},
    },
    Brain, DocumentRanking, MemoryOutcome, RecognitionContext, RememberOpts,
    ReviewJudgment::{Rejected, Relevant},
    SituationVerdict, TurnPolicyVersion, TurnRequest, Visibility,
    Visibility::{Private, Public},
};

const Q: &str = "plant";
const OBS: &[&str] = &["opened calendar", "watering reminder"];

fn profile(scope: Visibility) -> anyhow::Result<AssociationModel> {
    AssociationModel::fit(
        &["orchard"],
        &[AssociationExample {
            question: Q,
            relevant: &[0],
        }],
        AssociationKeys::Recognition,
        scope,
    )
}

#[test]
fn votes_are_distinct_bounded_and_explain_the_permutation() -> anyhow::Result<()> {
    let model = profile(Public)?;
    assert!(model.title_review("unknown", Public)?.is_none());
    let weak = "plant quartz satellite compass textile violin network";
    assert!(model.suggest(weak, Public)?.is_some());
    assert!(model.title_review(weak, Public)?.is_none());
    let cand = |title, reviewed_score, vetoed| TitleCandidate {
        title,
        passage_score: 2.0,
        reviewed_score,
        vetoed,
    };
    let mut rows = vec![
        cand("orchard", 4., true),
        cand("orchard orchard", 3., false),
        cand("orchards", 3., false),
        cand("orchard", 2., false),
    ];
    for _ in 4..101 {
        rows.push(cand("", 2., false));
    }
    let trace = model.title_review(Q, Public)?.unwrap().rank(&rows);
    assert_eq!(trace.weights, [1.0]);
    assert_eq!(trace.ranks.len(), 100);
    let best = &trace.ranks[0];
    assert_eq!(best.reviewed_rank, 2);
    assert_eq!(best.matched, [0]);
    assert_eq!(
        (best.review_bonus, best.title_bonus, best.score),
        (2., 1., 6.)
    );
    assert_eq!(trace.ranks[1].reviewed_rank, 3);
    assert_eq!(trace.ranks[1].score, best.score);
    let blocked = &trace.ranks[3];
    assert!(blocked.vetoed);
    assert_eq!(blocked.matched, [0]);
    assert_eq!(
        (blocked.review_bonus, blocked.title_bonus, blocked.score),
        (0., 0., 2.)
    );
    Ok(())
}

#[test]
fn scaled_support_rescues_a_weak_direct_match_and_respects_later_feedback() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    for i in 0..102 {
        brain.remember(&format!("direct{i:03}"), "plant\nplant", Public)?;
    }
    brain.remember(
        "remote",
        &format!("orchard\nplant {}", "freight ".repeat(1000)),
        Public,
    )?;
    brain.remember("unrelated", "orchard\nfreight", Public)?;
    let model = profile(Public)?;
    let index = brain.document_index(Public)?;
    let review = index.review(
        "r",
        Q,
        Public,
        [("remote", Relevant), ("unrelated", Relevant)],
    )?;
    let reviews = [review.clone()];
    let prepared = PreparedReviews::new(&index, &reviews)?;
    let query = |session: &str| {
        TurnRequest::query(Q, Public)
            .with_context(RecognitionContext::empty().with_session(session))
            .with_observations(OBS)
    };
    let first = query("one");
    let old = brain
        .prepare_turn(&first)
        .with_prepared_title_reviews(&prepared, &model, 100)
        .deliver()?;
    assert!(!old.turn.receipt.delivered_key("remote"));
    let complete = brain
        .prepare_turn(&first)
        .with_title_reviews_v2(&index, &reviews, &model, 103)
        .deliver()?;
    assert_eq!(complete.turn.hits.len(), 103);
    assert_eq!(complete.title_review.as_ref().unwrap().ranks.len(), 100);
    assert!(!complete.turn.receipt.delivered_key("unrelated"));
    assert_eq!(complete.turn.hits[100].key, "direct099");
    assert!(!complete.reused_reviews);
    let top = brain
        .prepare_turn(&first)
        .with_prepared_title_reviews_v2(&prepared, &model, 1)
        .with_history()
        .with_dialogue(4, 8192)
        .deliver()?;
    assert!(top.reused_reviews && top.reused_document_index);
    assert_eq!(top.turn.receipt.policy.as_str(), "title-reviews-v2");
    assert_eq!(top.turn.hits[0].key, "remote");
    assert_eq!(top.turn.hits.len(), 1);
    assert_eq!(top.ranks[0].passage_rank, 103);
    assert_eq!(top.ranks[0], complete.ranks[0]);
    let winner = &top.ranks[0];
    let direct = top.ranks[1].passage_score;
    assert_eq!(winner.score, 2.0 * winner.passage_score + 2.0 * direct);
    let trace = &top.title_review.as_ref().unwrap().ranks[0];
    assert_eq!(trace.review_bonus, 0.);
    assert_eq!(trace.score, winner.score + 0.5 * direct);
    assert!(brain
        .record_turn_outcome(&top.turn.receipt, &[("direct000", MemoryOutcome::Used)])
        .is_err());
    brain.record_turn_outcome(&top.turn.receipt, &[("remote", MemoryOutcome::Wrong)])?;
    let next = brain
        .prepare_turn(&query("two"))
        .with_prepared_title_reviews_v2(&prepared, &model, 103)
        .with_history()
        .deliver()?;
    let blocked = next.ranks.last().unwrap();
    assert_eq!(blocked.situation, Some(SituationVerdict::Rejected));
    assert_eq!(blocked.key, "remote");
    assert_eq!(blocked.score, blocked.passage_score);
    let negative = index.review("no", Q, Public, [("remote", Rejected)])?;
    let rejected = brain
        .prepare_turn(&first)
        .with_title_reviews_v2(&index, &[review, negative], &model, 1)
        .deliver()?;
    assert_eq!(rejected.turn.hits[0].key, "direct000");
    assert!(rejected.ranks.iter().all(|r| r.key != "remote"));
    Ok(())
}

#[test]
fn scaled_titles_recheck_versions_clearance_clock_and_route() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    brain.remember("a", "plant\nplant", Public)?;
    brain.remember("b", "orchard\nplant", Public)?;
    brain.remember("secret", "orchard\nplant", Private)?;
    let private = brain.document_index(Private)?;
    let private_reviews = [private.review(
        "private",
        Q,
        Private,
        [("secret", Relevant), ("a", Relevant)],
    )?];
    let public = brain.document_index(Public)?;
    let reviews = [public.review("r", Q, Public, [("b", Relevant), ("a", Rejected)])?];
    let prepared = PreparedReviews::new(&public, &reviews)?;
    let model = profile(Public)?;
    let mut q = TurnRequest::query(Q, Public);
    q.policy = TurnPolicyVersion::TitleReviewsV2;
    assert!(brain.turn(&q).is_err());
    let hidden = profile(Private)?;
    for (model, n) in [(&hidden, 2), (&model, 0)] {
        assert!(brain
            .prepare_turn(&q)
            .with_prepared_title_reviews_v2(&prepared, model, n)
            .deliver()
            .is_err());
    }
    let visible = brain
        .prepare_turn(&q)
        .with_prepared_title_reviews_v2(
            &PreparedReviews::new(&private, &private_reviews)?,
            &model,
            2,
        )
        .deliver()?;
    assert!(!visible.reused_reviews && !visible.reused_document_index);
    assert_eq!(visible.ranks.len(), 2);
    assert!(visible
        .ranks
        .iter()
        .all(|r| r.key != "secret" && r.support.is_empty()));
    let reset = brain
        .prepare_turn(&q)
        .with_prepared_title_reviews_v2(&prepared, &hidden, 1)
        .with_reviews(&[], 2)
        .deliver()?;
    assert_eq!(reset.turn.receipt.policy, TurnPolicyVersion::ReviewedV1);
    assert!(!reset.reused_reviews && reset.title_review.is_none());
    let long = TurnRequest::query("A plant is in bloom. What is the watering plan?", Public);
    let response = brain
        .prepare_turn(&long)
        .with_responses(&public, 2)
        .deliver()?;
    let routed = brain
        .prepare_turn(&long)
        .with_prepared_title_reviews_v2(&prepared, &model, 2)
        .deliver()?;
    assert_eq!(routed.response_ranks, response.response_ranks);
    assert_eq!(routed.routed_ranking, Some(DocumentRanking::TfIdf));
    assert!(!routed.reused_reviews && routed.title_review.is_none());
    brain.remember("b", "revised\nplant", Public)?;
    brain.remember_with(
        "future",
        "plant\nplant",
        RememberOpts {
            visibility: Public,
            created_at: Some("2080-01-01T00:00:00Z".parse()?),
            ..Default::default()
        },
    )?;
    // The request retains its original clock. An edit seen after that
    // clock makes the old version unavailable and the new one premature.
    let earlier = brain
        .prepare_turn(&q)
        .with_prepared_title_reviews_v2(&prepared, &model, 2)
        .deliver()?;
    assert_eq!(earlier.ranks.len(), 1);
    assert_eq!(earlier.ranks[0].key, "a");
    let changed = brain
        .prepare_turn(&TurnRequest::query(Q, Public))
        .with_prepared_title_reviews_v2(&prepared, &model, 2)
        .deliver()?;
    assert!(!changed.reused_document_index && !changed.reused_reviews);
    assert_eq!(changed.ranks.len(), 2);
    assert!(changed
        .ranks
        .iter()
        .all(|r| r.support.is_empty() && r.key != "future"));
    assert!(changed
        .title_review
        .unwrap()
        .ranks
        .iter()
        .all(|r| r.matched.is_empty()));
    Ok(())
}

#[test]
fn disputed_titles_never_gain_credit_and_only_delivered_ids_are_reportable() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    brain.remember("a", "freight\nplant", Public)?;
    brain.remember("b", "orchard\nplant", Public)?;
    let index = brain.document_index(Public)?;
    let model = profile(Public)?;
    let query = |id: &str| {
        TurnRequest::query(Q, Public)
            .with_context(RecognitionContext::empty().with_session(id))
            .with_observations(OBS)
    };
    let first = brain
        .prepare_turn(&query("one"))
        .with_title_reviews(&index, &[], &model, 1)
        .with_history()
        .with_graph()
        .deliver()?;
    assert!(first.reused_document_index);
    assert_eq!(first.routed_ranking, Some(DocumentRanking::Passage));
    assert!(first.association.is_none());
    assert_eq!(first.turn.recognition.len(), 2);
    assert_eq!(first.turn.receipt.policy.as_str(), "title-reviews-v1");
    assert_eq!(first.turn.hits.len(), 1);
    assert_eq!(first.turn.hits[0].key, "b");
    assert_eq!(first.turn.receipt.delivered[0].key, "b");
    let trace = first.title_review.unwrap();
    assert_eq!(trace.ranks.len(), 1);
    assert_eq!(trace.ranks[0].reviewed_rank, 2);
    assert_eq!(first.ranks[0].key, "a");
    let receipt = &first.turn.receipt;
    assert!(brain
        .record_turn_outcome(receipt, &[("a", MemoryOutcome::Used)])
        .is_err());
    assert_eq!(brain.count_retrieval_events()?, 0);
    let reviews = [brain.review_turn(receipt, Q, Public, &[("b", Relevant)])?];
    brain.record_turn_outcome(receipt, &[("b", MemoryOutcome::Wrong)])?;
    let prepared = PreparedReviews::new(&index, &reviews)?;
    let second = brain
        .prepare_turn(&query("two"))
        .with_prepared_title_reviews(&prepared, &model, 2)
        .with_history()
        .deliver()?;
    assert!(second.reused_reviews);
    assert_eq!(second.turn.hits[0].key, "a");
    let b = &second.ranks[1];
    assert_eq!(b.situation, Some(SituationVerdict::Rejected));
    assert_eq!(b.support.len(), 1);
    let adjusted = &second.title_review.unwrap().ranks[1];
    assert!(adjusted.vetoed);
    assert_eq!(adjusted.score, b.passage_score);
    let negative = index.review("other", Q, Public, [("b", Rejected)])?;
    let last = brain
        .prepare_turn(&query("three"))
        .with_title_reviews(&index, &[negative], &model, 2)
        .deliver()?;
    assert_eq!(last.turn.hits[0].key, "a");
    assert!(last.title_review.unwrap().ranks[1].vetoed);
    Ok(())
}

#[test]
fn scope_clock_selector_reset_and_long_query_behavior() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    brain.remember("current", "orchard\nplant in bloom", Public)?;
    brain.remember("private", "orchard\nplant in bloom", Private)?;
    let index = brain.document_index(Private)?;
    brain.remember_with(
        "future",
        "orchard\nplant",
        RememberOpts {
            visibility: Public,
            created_at: Some("2080-01-01T00:00:00Z".parse()?),
            ..Default::default()
        },
    )?;
    let model = profile(Public)?;
    let private = profile(Private)?;
    let mut q = TurnRequest::query(Q, Public);
    q.policy = TurnPolicyVersion::TitleReviewsV1;
    assert!(brain.turn(&q).is_err());
    for (profile, n) in [(&private, 2), (&model, 0)] {
        assert!(brain
            .prepare_turn(&q)
            .with_title_reviews(&index, &[], profile, n)
            .deliver()
            .is_err());
    }
    let selected = brain
        .prepare_turn(&q)
        .with_associated_documents(&index, &model, 1)
        .with_prepared_title_reviews(&PreparedReviews::new(&index, &[])?, &model, 10)
        .deliver()?;
    assert!(!selected.reused_reviews);
    assert!(!selected.reused_document_index);
    assert_eq!(selected.turn.hits.len(), 1);
    assert_eq!(selected.turn.hits[0].key, "current");
    assert_eq!(selected.title_review.unwrap().ranks[0].matched, [0]);
    let reset = brain
        .prepare_turn(&q)
        .with_title_reviews(&index, &[], &private, 1)
        .with_reviews(&[], 1)
        .deliver()?;
    assert!(reset.title_review.is_none());
    assert_eq!(reset.turn.receipt.policy, TurnPolicyVersion::ReviewedV1);
    let req = TurnRequest::query("A plant is in bloom. What is the watering plan?", Public);
    let response = brain
        .prepare_turn(&req)
        .with_responses(&index, 3)
        .deliver()?;
    let long = brain
        .prepare_turn(&req)
        .with_title_reviews(&index, &[], &model, 3)
        .deliver()?;
    assert_eq!(long.routed_ranking, Some(DocumentRanking::TfIdf));
    assert_eq!(long.response_ranks, response.response_ranks);
    assert!(long.title_review.is_none());
    assert!(long.ranks.is_empty());
    Ok(())
}

#[test]
fn prepared_evidence_matches_and_stale_titles_cannot_keep_support() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    brain.remember("a", "freight\nplant", Public)?;
    brain.remember("b", "orchard\nplant", Public)?;
    let index = brain.document_index(Public)?;
    let model = profile(Public)?;
    let reviews = [index.review("r", Q, Public, [("b", Relevant), ("a", Rejected)])?];
    let prepared = PreparedReviews::new(&index, &reviews)?;
    let q = TurnRequest::query(Q, Public);
    for limit in [1, 3, 101] {
        let before = brain
            .prepare_turn(&q)
            .with_title_reviews(&index, &reviews, &model, limit)
            .deliver()?;
        let after = brain
            .prepare_turn(&q)
            .with_prepared_title_reviews(&prepared, &model, limit)
            .deliver()?;
        assert_eq!(after.reused_reviews, limit <= 100);
        assert_eq!(after.ranks, before.ranks);
        assert_eq!(after.title_review, before.title_review);
        assert_eq!(after.turn.receipt.delivered[0].key, "b");
        assert_eq!(after.turn.receipt.policy, before.turn.receipt.policy);
    }
    let reset = brain
        .prepare_turn(&q)
        .with_prepared_title_reviews(&prepared, &model, 1)
        .with_reviewed_index(&index, &[], 1)
        .deliver()?;
    assert!(!reset.reused_reviews);
    assert_eq!(reset.turn.hits[0].key, "a");
    brain.remember("b", "revised\nplant", Public)?;
    let fresh = brain
        .prepare_turn(&q)
        .with_prepared_title_reviews(&prepared, &model, 2)
        .deliver()?;
    assert!(!fresh.reused_document_index && !fresh.reused_reviews);
    assert!(fresh.ranks.iter().all(|r| r.support.is_empty()));
    assert!(fresh
        .title_review
        .unwrap()
        .ranks
        .iter()
        .all(|r| r.matched.is_empty()));
    Ok(())
}

#[test]
fn preparation_fetches_a_distant_match_without_rebuilding_reviews() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    for key in ["a", "b", "c", "d", "e"] {
        brain.remember(key, "Station\nfreight", Public)?;
    }
    let index = brain.document_index(Public)?;
    let reviews = [index.review("r", "freight", Public, [("e", Relevant)])?];
    let prepared = PreparedReviews::new(&index, &reviews)?;
    let model = profile(Public)?;
    let q = TurnRequest::query("freight", Public);
    let result = brain
        .prepare_turn(&q)
        .with_prepared_title_reviews(&prepared, &model, 1)
        .deliver()?;
    assert!(result.reused_reviews);
    assert!(result.title_review.is_none());
    assert_eq!(result.turn.hits[0].key, "e");
    assert_eq!(result.ranks[0].passage_rank, 5);
    assert_eq!(result.turn.receipt.delivered.len(), 1);
    Ok(())
}

#[test]
fn multiple_promotions_keep_metadata_and_obey_a_later_dispute() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    for i in 0..208 {
        brain.remember_with(
            &format!("doc{i:03}"),
            "orchard\nplant",
            RememberOpts {
                visibility: Public,
                source: Some(format!("source-{i}")),
                episode_id: Some(format!("episode-{i}")),
                ..Default::default()
            },
        )?;
    }
    let index = brain.document_index(Public)?;
    let reviews = [index.review("r", Q, Public, [("doc205", Relevant), ("doc207", Relevant)])?];
    let prepared = PreparedReviews::new(&index, &reviews)?;
    let model = profile(Public)?;
    let request = |session: &str| {
        TurnRequest::query(Q, Public)
            .with_context(RecognitionContext::empty().with_session(session))
            .with_observations(OBS)
    };
    for (session, feedback) in [
        ("one", Some(MemoryOutcome::Used)),
        ("two", Some(MemoryOutcome::Wrong)),
        ("three", None),
    ] {
        let q = request(session);
        let fresh = brain
            .prepare_turn(&q)
            .with_title_reviews(&index, &reviews, &model, 3)
            .with_history()
            .with_dialogue(4, 512)
            .deliver()?;
        let result = brain
            .prepare_turn(&q)
            .with_prepared_title_reviews(&prepared, &model, 3)
            .with_history()
            .with_dialogue(4, 512)
            .deliver()?;
        assert!(result.reused_reviews);
        assert_eq!(result.ranks, fresh.ranks);
        assert_eq!(result.title_review, fresh.title_review);
        assert_eq!(result.dialogue, fresh.dialogue);
        assert_eq!(
            serde_json::to_value(&result.turn.hits)?,
            serde_json::to_value(&fresh.turn.hits)?
        );
        let receipt = &result.turn.receipt;
        assert_eq!(receipt.delivered.len(), 3);
        if let Some(outcome) = feedback {
            assert_eq!(result.turn.hits[0].source.as_deref(), Some("source-205"));
            assert_eq!(result.turn.hits[1].source.as_deref(), Some("source-207"));
            assert_eq!(result.turn.hits[2].source.as_deref(), Some("source-0"));
            brain.record_turn_outcome(receipt, &[("doc205", outcome)])?;
        } else {
            assert_eq!(result.turn.hits[0].key, "doc207");
            assert!(!receipt.delivered_key("doc205"));
            assert!(result
                .prior_outcomes
                .iter()
                .any(|r| r.memory.key == "doc205" && r.verdict() == SituationVerdict::Contested));
            assert!(brain
                .record_turn_outcome(receipt, &[("doc205", MemoryOutcome::Used)])
                .is_err());
        }
    }
    Ok(())
}
