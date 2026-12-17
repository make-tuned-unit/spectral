use spectral::{
    recognition::content_keys,
    turn::responses::{rank_responses, RESPONSE_DEPTH},
    Brain, DocumentRanking, MemoryOutcome, RecognitionContext, RememberOpts, TurnPolicyVersion,
    TurnRequest,
    Visibility::{Private, Public},
};

const QUERY: &str = "Cobalt relay requires inspection. Which sensor can report a stale signal?";
const BRIEF: &str = "Cobalt relay inspection sensor stale signal";

#[test]
fn positional_witness_survives_punctuation_and_repeated_terms() {
    let q = "The alert R72. Inspect the RED valve before opening it.";
    let a = "alert R72, alert R72, valve RED";
    let b = "valve RED alert R72";
    let ranks = rank_responses(q, &[a, b, "unrelated"]);
    assert_eq!(ranks.len(), 3);
    for rank in ranks {
        let text = [a, b, "unrelated"][rank.original_rank - 1];
        if text == "unrelated" {
            assert_eq!(rank.score, rank.prior);
            assert_eq!(rank.strongest, None);
            continue;
        }
        assert_eq!(rank.shared_keys, 4);
        let cue = rank.strongest.unwrap();
        assert_eq!(content_keys(q)[cue.query_position], cue.key);
        assert_eq!(content_keys(text)[cue.body_position], cue.key);
        assert_eq!(
            content_keys(text).iter().position(|k| k == &cue.key),
            Some(cue.body_position)
        );
    }
    let empty = rank_responses("the and of", &["", "the"]);
    assert!(empty
        .iter()
        .all(|x| x.score.is_finite() && x.strongest.is_none()));
    assert_eq!(rank_responses(q, &[b; 50]).len(), RESPONSE_DEPTH);
    assert!(rank_responses(q, &[]).is_empty());
}

#[test]
fn scoped_rerank_precedes_receipt_and_only_delivered_hits_can_earn_credit() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    brain.remember(
        "repeated",
        &format!("Background\n{}", QUERY.repeat(15)),
        Public,
    )?;
    brain.remember("answer", &format!("Reply\n{BRIEF}"), Public)?;
    brain.remember("private", QUERY, Private)?;
    let index = brain.document_index(Private)?;
    // Both the wrong clearance and a new future row force scope validation.
    brain.remember_with(
        "future",
        QUERY,
        RememberOpts {
            visibility: Public,
            created_at: Some("2080-01-01T00:00:00Z".parse()?),
            ..Default::default()
        },
    )?;
    let request = TurnRequest::query(QUERY, Public)
        .with_observations(&[BRIEF])
        .with_context(RecognitionContext::empty().with_session("reader"));
    let old = brain
        .prepare_turn(&request)
        .with_responses(&index, 3)
        .with_routed_documents(&index, 1)
        .deliver()?;
    assert!(old.response_ranks.is_empty());
    assert_eq!(old.turn.hits[0].key, "repeated");
    let result = brain
        .prepare_turn(&request)
        .with_reviews(&[], 2)
        .with_responses(&index, 1)
        .with_graph()
        .deliver()?;
    assert_eq!(result.routed_ranking, Some(DocumentRanking::TfIdf));
    assert!(!result.reused_document_index);
    assert_eq!(result.response_ranks.len(), 1);
    assert_eq!(result.response_ranks[0].original_rank, 2);
    assert_eq!(result.turn.hits.len(), 1);
    assert_eq!(result.turn.hits[0].key, "answer");
    assert_eq!(result.turn.recognition.len(), 1);
    let receipt = &result.turn.receipt;
    assert_eq!(receipt.policy, TurnPolicyVersion::ResponsesV1);
    assert_eq!(receipt.delivered.len(), 1);
    assert_eq!(receipt.delivered[0].key, "answer");
    assert!(brain
        .record_turn_outcome(receipt, &[("repeated", MemoryOutcome::Used)])
        .is_err());
    assert_eq!(brain.count_retrieval_events()?, 0);
    brain.record_turn_outcome(receipt, &[("answer", MemoryOutcome::Used)])?;
    Ok(())
}

#[test]
fn short_queries_keep_passage_and_invalid_delivery_does_not_write() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    brain.remember("relay", BRIEF, Public)?;
    let index = brain.document_index(Public)?;
    let mut req = TurnRequest::query(QUERY, Public);
    req.policy = TurnPolicyVersion::ResponsesV1;
    assert!(brain.turn(&req).is_err());
    assert!(brain
        .prepare_turn(&req)
        .with_responses(&index, 0)
        .deliver()
        .is_err());
    let q = TurnRequest::query("inspect the relay", Public);
    let one = brain.prepare_turn(&q).with_responses(&index, 3).deliver()?;
    assert_eq!(one.routed_ranking, Some(DocumentRanking::Passage));
    assert_eq!(one.turn.hits[0].key, "relay");
    assert!(one.response_ranks.is_empty());
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    let events: usize = db.query_row("SELECT count(*) FROM turn_events", [], |r| r.get(0))?;
    assert_eq!(events, 1);
    Ok(())
}

#[test]
fn reranking_changes_only_the_bounded_prefix() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    for i in 0..40 {
        brain.remember(
            &format!("m{i:02}"),
            &format!("Relay\n{BRIEF} {}", "extra ".repeat(i)),
            Public,
        )?;
    }
    let index = brain.document_index(Public)?;
    let first = index.search(QUERY, 40, DocumentRanking::TfIdf)?;
    let q = TurnRequest::query(QUERY, Public);
    let turn = brain
        .prepare_turn(&q)
        .with_responses(&index, 40)
        .deliver()?;
    assert!(turn.reused_document_index);
    assert_eq!(turn.response_ranks.len(), RESPONSE_DEPTH);
    assert_eq!(turn.turn.hits.len(), 40);
    for (i, hit) in turn.turn.hits.iter().enumerate() {
        let old = turn
            .response_ranks
            .get(i)
            .map_or(i, |r| r.original_rank - 1);
        assert_eq!(hit.key, first[old].key);
        assert_eq!(turn.turn.receipt.delivered[i].key, hit.key);
    }
    Ok(())
}
