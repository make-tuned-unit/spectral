use spectral::{
    turn::associations::{AssociationExample, AssociationKeys, AssociationModel},
    Brain, DocumentRanking, MemoryOutcome, RecognitionContext, RememberOpts, TurnPolicyVersion,
    TurnRequest, Visibility,
    Visibility::{Private, Public},
};

fn fit(
    keys: AssociationKeys,
    scope: Visibility,
    labels: &[usize],
) -> anyhow::Result<AssociationModel> {
    AssociationModel::fit(
        &["Orchid orchard irrigation", "Night freight schedules"],
        &[AssociationExample {
            question: "orchid",
            relevant: labels,
        }],
        keys,
        scope,
    )
}

#[test]
fn profiles_are_repeatable_scoped_and_validated() -> anyhow::Result<()> {
    let model = fit(AssociationKeys::Recognition, Private, &[0])?;
    assert!(model.suggest("orchid", Public).is_err());
    assert!(model.suggest("quartz", Private)?.is_none());
    let hint = model.suggest("orchid", Private)?.unwrap();
    assert_eq!(hint.neighbors, 1);
    assert_eq!(hint.similarity, 1.0);
    assert_eq!(hint.terms.len(), 2);
    assert!(!hint.terms.contains(&"orchid".to_string()));
    let bytes = model.to_bytes()?;
    assert_eq!(
        bytes,
        fit(AssociationKeys::Recognition, Private, &[0, 0])?.to_bytes()?
    );
    let copy = AssociationModel::from_bytes(&bytes)?;
    assert!(copy.suggest("orchid", Public).is_err());
    assert_eq!(copy.suggest("orchid", Private)?, Some(hint));
    assert!(fit(AssociationKeys::Recognition, Public, &[]).is_err());
    assert!(fit(AssociationKeys::Recognition, Public, &[2]).is_err());
    let data: serde_json::Value = serde_json::from_slice(&bytes)?;
    for (field, bad) in [
        ("question", serde_json::json!({"plain":1})),
        ("concepts", serde_json::json!({"bad\nword":5})),
        ("concepts", serde_json::json!({"word":0})),
        ("source_id", serde_json::json!("id")),
    ] {
        let mut tampered = data.clone();
        tampered["rows"][0][field] = bad;
        assert!(AssociationModel::from_bytes(&serde_json::to_vec(&tampered)?).is_err());
    }
    Ok(())
}

#[test]
fn recognition_transfers_across_inflections_and_merges_unique_keys() -> anyhow::Result<()> {
    let model = fit(AssociationKeys::Recognition, Public, &[0])?;
    let literal = fit(AssociationKeys::Literal, Public, &[0])?;
    assert!(literal.suggest("orchids", Private)?.is_none());
    let hint = model.suggest("orchids", Private)?.unwrap();
    let merged = hint.merge(&["a", "b"], &["c", "b"], 10);
    let positions = merged
        .iter()
        .map(|r| (r.direct, r.related))
        .collect::<Vec<_>>();
    assert_eq!(
        positions,
        [(Some(2), Some(2)), (Some(1), None), (None, Some(1))]
    );
    assert!(hint.merge(&["a"], &["a"], 0).is_empty());
    Ok(())
}

#[test]
fn expansion_uses_one_clock_one_scope_and_one_delivery() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    brain.remember("original", "Orchid\nOrchid bloom", Public)?;
    brain.remember("associated", "Irrigation\nOrchard irrigation", Public)?;
    brain.remember("hidden", "Orchard irrigation\nOrchid", Private)?;
    let index = brain.document_index(Private)?;
    brain.remember_with(
        "future",
        "Orchard irrigation\nOrchid",
        RememberOpts {
            visibility: Public,
            created_at: Some("2080-01-01T00:00:00Z".parse()?),
            ..Default::default()
        },
    )?;
    let model = fit(AssociationKeys::Recognition, Public, &[0])?;
    let req = TurnRequest::query("orchid", Public)
        .with_observations(&["plant order", "watering plan"])
        .with_context(RecognitionContext::empty().with_session("garden"));
    let result = brain
        .prepare_turn(&req)
        .with_associated_documents(&index, &model, 5)
        .with_history()
        .with_graph()
        .deliver()?;
    assert_eq!(result.routed_ranking, Some(DocumentRanking::Passage));
    assert!(!result.reused_document_index);
    assert_eq!(result.turn.recognition.len(), 2);
    let trace = result.association.unwrap();
    assert_eq!(trace.ranks.len(), 2);
    assert_eq!(trace.ranks[1].direct, Some(2));
    assert_eq!(trace.ranks[1].related, Some(1));
    assert_eq!(result.turn.hits[1].key, "associated");
    let receipt = result.turn.receipt;
    assert_eq!(receipt.policy.as_str(), "associations-v1");
    assert_eq!(receipt.delivered.len(), 2);
    assert_eq!(receipt.delivered[1].key, "associated");
    let one = brain
        .prepare_turn(&req)
        .with_associated_documents(&index, &model, 1)
        .deliver()?;
    assert_eq!(one.turn.receipt.delivered.len(), 1);
    assert!(brain
        .record_turn_outcome(&one.turn.receipt, &[("associated", MemoryOutcome::Used)])
        .is_err());
    assert_eq!(brain.count_retrieval_events()?, 0);
    brain.record_turn_outcome(&receipt, &[("associated", MemoryOutcome::Used)])?;
    Ok(())
}

#[test]
fn invalid_plans_fail_and_fallbacks_preserve_response_search() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    brain.remember("orchid", "Orchid\nOrchard irrigation", Public)?;
    let index = brain.document_index(Public)?;
    let private = fit(AssociationKeys::Recognition, Private, &[0])?;
    let model = fit(AssociationKeys::Recognition, Public, &[0])?;
    let mut req = TurnRequest::query("orchid", Public);
    req.policy = TurnPolicyVersion::AssociationsV1;
    assert!(brain.turn(&req).is_err());
    for (profile, limit) in [(&private, 1), (&model, 0)] {
        assert!(brain
            .prepare_turn(&req)
            .with_associated_documents(&index, profile, limit)
            .deliver()
            .is_err());
    }
    let reset = brain
        .prepare_turn(&req)
        .with_associated_documents(&index, &private, 2)
        .with_routed_documents(&index, 1)
        .deliver()?;
    assert!(reset.association.is_none());
    assert_eq!(
        reset.turn.receipt.policy,
        TurnPolicyVersion::RoutedDocumentsV1
    );
    for q in [
        "irrigation",
        "Orchid growers require inspection. Which sensor can report a stale signal?",
    ] {
        let request = TurnRequest::query(q, Public);
        let old = brain
            .prepare_turn(&request)
            .with_responses(&index, 2)
            .deliver()?;
        let result = brain
            .prepare_turn(&request)
            .with_associated_documents(&index, &model, 2)
            .deliver()?;
        assert!(result.association.is_none());
        assert_eq!(result.routed_ranking, old.routed_ranking);
        assert_eq!(result.response_ranks, old.response_ranks);
        assert_eq!(result.turn.hits[0].key, old.turn.hits[0].key);
    }
    Ok(())
}
