use spectral::{
    turn::{
        associations::{AssociationExample, AssociationKeys, AssociationModel},
        recurring::{lookup, CueIndex},
        title_reviews::PreparedReviews,
    },
    Brain, DocumentRanking, MemoryOutcome, RecognitionContext, RememberOpts,
    ReviewJudgment::{Rejected, Relevant},
    TurnPolicyVersion, TurnRequest, Visibility,
    Visibility::{Private, Public},
};

fn profile(question: &str, scope: Visibility) -> anyhow::Result<AssociationModel> {
    AssociationModel::fit(
        &["amber"],
        &[AssociationExample {
            question,
            relevant: &[0],
        }],
        AssociationKeys::Recognition,
        scope,
    )
}

const Q: &str = "quartz";

#[test]
fn distant_promotions_need_original_eligibility_and_survive_audit() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    brain.remember("a", "quartz\namber", Public)?;
    brain.remember("b", "quartz\namber amber", Public)?;
    for i in 0..108 {
        brain.remember(&format!("direct{i:03}"), "quartz\nquartz", Public)?;
    }
    for key in ["remote", "vetoed"] {
        brain.remember(
            key,
            &format!("amber amber amber\nquartz {}", "freight ".repeat(50)),
            Public,
        )?;
    }
    brain.remember("only-amber", "amber\namber amber", Public)?;
    brain.remember("hidden", "amber\namber quartz", Private)?;
    let index = brain.document_index(Public)?;
    let model = profile("orchard", Public)?;
    let reviews = [index.review(
        "r",
        Q,
        Public,
        [("a", Relevant), ("b", Relevant), ("vetoed", Rejected)],
    )?];
    let prepared = PreparedReviews::new(&index, &reviews)?;
    let request = |id: &str| {
        TurnRequest::query(Q, Public)
            .with_context(RecognitionContext::empty().with_session(id))
            .with_observations(&["explore", "minerals"])
    };
    let q = request("one");
    let terms = CueIndex::new([
        ("quartz", "amber"),
        ("quartz", "amber amber"),
        ("quartz", "quartz"),
    ]);
    let baseline = brain
        .prepare_turn(&q)
        .with_prepared_title_reviews_v2(&prepared, &model, 100)
        .deliver()?;
    assert!(!baseline.turn.receipt.delivered_key("remote"));
    let original = brain
        .prepare_turn(&q)
        .with_reviewed_cues(&index, &reviews, &model, 12)
        .with_history()
        .deliver()?;
    let found = brain
        .prepare_turn(&q)
        .with_prepared_reviewed_cues(&prepared, &model, 12)
        .with_cue_index(&terms)
        .with_history()
        .with_dialogue(12, 4096)
        .with_graph()
        .deliver()?;
    assert_eq!(found.turn.receipt.policy.as_str(), "reviewed-cues-v1");
    assert_eq!(found.turn.recognition.len(), 2);
    assert!(found.reused_reviews && found.reused_document_index);
    assert_eq!(found.indexed_cue_sources, 100);
    assert!(!original.reused_reviews && original.reused_document_index);
    assert_eq!(found.ranks, original.ranks);
    assert_eq!(found.recurring, original.recurring);
    assert_eq!(
        serde_json::to_value(&found.turn.hits)?,
        serde_json::to_value(&original.turn.hits)?
    );
    assert!(found.title_review.is_none());
    let trace = found.recurring.unwrap();
    assert_eq!(lookup(&trace.cues), "amber");
    assert_eq!(trace.ranks.len(), 12);
    assert_eq!(found.turn.hits[0].key, baseline.turn.hits[0].key);
    assert_eq!(found.turn.hits[1].key, baseline.turn.hits[1].key);
    let pos = found
        .turn
        .hits
        .iter()
        .position(|h| h.key == "remote")
        .unwrap();
    assert!(trace.ranks[pos].direct.is_none());
    assert!(trace.ranks[pos].related.is_some());
    let proof = found.ranks.iter().find(|r| r.key == "remote").unwrap();
    assert!(proof.passage_rank > 100 && proof.rank > 100);
    let mut expected = baseline.ranks;
    expected.push(proof.clone());
    assert_eq!(found.ranks, expected);
    for key in ["only-amber", "hidden", "vetoed"] {
        assert!(!found.turn.receipt.delivered_key(key));
        assert!(brain
            .record_turn_outcome(&found.turn.receipt, &[(key, MemoryOutcome::Used)])
            .is_err());
    }
    assert_eq!(brain.count_retrieval_events()?, 0);
    brain.record_turn_outcome(&found.turn.receipt, &[("remote", MemoryOutcome::Wrong)])?;
    let later = brain
        .prepare_turn(&request("two"))
        .with_prepared_reviewed_cues(&prepared, &model, 12)
        .with_cue_index(&terms)
        .with_history()
        .deliver()?;
    assert!(!later.turn.receipt.delivered_key("remote"));
    assert!(later.recurring.is_some());
    assert!(!later.ranks.iter().any(|r| r.key == "remote"));
    let deep = brain
        .prepare_turn(&q)
        .with_prepared_reviewed_cues(&prepared, &model, 115)
        .deliver()?;
    assert_eq!(deep.turn.hits.len(), 112);
    let vetoed = deep
        .turn
        .hits
        .iter()
        .position(|h| h.key == "vetoed")
        .unwrap();
    assert!(deep.recurring.unwrap().ranks[vetoed].related.is_none());
    Ok(())
}

#[test]
fn title_confidence_response_route_and_selector_reset() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    for (k, text) in [
        ("a", "quartz\namber"),
        ("b", "quartz\namber amber"),
        ("c", "stone\nquartz"),
    ] {
        brain.remember(k, text, Public)?;
    }
    let index = brain.document_index(Public)?;
    let reviews = [index.review("r", Q, Public, [("c", Relevant)])?];
    let prepared = PreparedReviews::new(&index, &reviews)?;
    let known = profile(Q, Public)?;
    let weak = profile("orchard", Public)?;
    let mut q = TurnRequest::query(Q, Public);
    q.policy = TurnPolicyVersion::ReviewedCuesV1;
    assert!(brain.turn(&q).is_err());
    assert!(brain
        .prepare_turn(&q)
        .with_reviewed_cues(&index, &reviews, &known, 0)
        .deliver()
        .is_err());
    assert!(brain
        .prepare_turn(&q)
        .with_prepared_reviewed_cues(&prepared, &profile(Q, Private)?, 3)
        .deliver()
        .is_err());
    for n in [1, 2, 3, 101] {
        let old = brain
            .prepare_turn(&q)
            .with_title_reviews_v2(&index, &reviews, &known, n)
            .deliver()?;
        let same = brain
            .prepare_turn(&q)
            .with_prepared_reviewed_cues(&prepared, &known, n)
            .deliver()?;
        assert!(same.title_review.is_some() && same.recurring.is_none());
        assert_eq!(old.ranks, same.ranks);
        assert_eq!(old.title_review, same.title_review);
        assert_eq!(
            serde_json::to_value(&old.turn.hits)?,
            serde_json::to_value(&same.turn.hits)?
        );
        let short = brain
            .prepare_turn(&q)
            .with_prepared_reviewed_cues(&prepared, &weak, n)
            .deliver()?;
        assert_eq!(short.recurring.is_some(), n > 2);
        assert_eq!(short.turn.hits[0].key, "c");
    }
    let reset = brain
        .prepare_turn(&q)
        .with_prepared_reviewed_cues(&prepared, &known, 4)
        .with_routed_documents(&index, 3)
        .deliver()?;
    assert_eq!(
        reset.turn.receipt.policy,
        TurnPolicyVersion::RoutedDocumentsV1
    );
    assert!(reset.ranks.is_empty() && reset.recurring.is_none() && reset.title_review.is_none());
    let long = TurnRequest::query(
        "Quartz samples are ready. Which ones contain amber?",
        Public,
    );
    let ordinary = brain
        .prepare_turn(&long)
        .with_responses(&index, 3)
        .deliver()?;
    let result = brain
        .prepare_turn(&long)
        .with_prepared_reviewed_cues(&prepared, &known, 3)
        .deliver()?;
    assert_eq!(result.routed_ranking, Some(DocumentRanking::TfIdf));
    assert_eq!(result.response_ranks, ordinary.response_ranks);
    assert_eq!(
        result.turn.receipt.policy,
        TurnPolicyVersion::ReviewedCuesV1
    );
    assert!(result.recurring.is_none() && result.title_review.is_none() && !result.reused_reviews);
    Ok(())
}

#[test]
fn revisions_and_clearance_are_checked_before_voting() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    for (k, text) in [
        ("a", "quartz\namber"),
        ("b", "quartz\namber amber"),
        ("c", "quartz\nstone"),
    ] {
        brain.remember(k, text, Public)?;
    }
    brain.remember("private", "quartz\namber", Private)?;
    let public = brain.document_index(Public)?;
    let private = brain.document_index(Private)?;
    let model = profile("other fruit", Public)?;
    let reviews = [public.review("old", Q, Public, [("a", Rejected), ("b", Relevant)])?];
    let prepared = PreparedReviews::new(&public, &reviews)?;
    let earlier = TurnRequest::query(Q, Public);
    let blocked = brain
        .prepare_turn(&earlier)
        .with_prepared_reviewed_cues(&prepared, &model, 5)
        .deliver()?;
    assert!(blocked.recurring.is_none());
    assert!(blocked.turn.receipt.delivered_key("a"));
    brain.remember("a", "quartz\namber revised", Public)?;
    brain.remember_with(
        "future",
        "quartz\namber",
        RememberOpts {
            visibility: Public,
            created_at: Some("2080-01-01T00:00:00Z".parse()?),
            ..Default::default()
        },
    )?;
    let before = brain
        .prepare_turn(&earlier)
        .with_prepared_reviewed_cues(&prepared, &model, 5)
        .deliver()?;
    assert_eq!(before.turn.hits.len(), 2);
    assert!(before.recurring.is_none());
    let q = TurnRequest::query(Q, Public);
    for stale in [prepared, PreparedReviews::new(&private, &reviews)?] {
        let now = brain
            .prepare_turn(&q)
            .with_prepared_reviewed_cues(&stale, &model, 5)
            .deliver()?;
        assert!(!now.reused_reviews && !now.reused_document_index);
        assert_eq!(now.turn.hits.len(), 3);
        assert!(!now.turn.receipt.delivered_key("private"));
        assert!(!now.turn.receipt.delivered_key("future"));
        assert!(now.ranks.iter().all(|r| r.rejection.is_none()));
        assert_eq!(lookup(&now.recurring.unwrap().cues), "amber");
    }
    Ok(())
}
