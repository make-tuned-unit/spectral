//! End-to-end contracts through the public facade, using real temporary brains.
use chrono::{Duration, Utc};
use rusqlite::Connection;
use spectral::{
    Brain,
    MemoryOutcome::{Used, Wrong},
    RecognitionContext, RememberOpts, RenderOptions,
    ReviewJudgment::{Rejected, Relevant},
    SituationVerdict, TurnPolicyVersion, TurnRequest,
    Visibility::{self, Private, Public},
};

const QUERY: &str = "Cobalt export recovery";
const STEPS: &[&str] = &["Monthly ledger opened", "Staging write stalled"];
const OVERVIEW: &str = "Cobalt export recovery\nGeneral recovery checklist";
const STAGING: &str = "Cobalt export recovery\nStale lock checklist";

fn request(session: &str, visibility: Visibility) -> TurnRequest<'static> {
    TurnRequest::query(QUERY, visibility)
        .with_context(RecognitionContext::empty().with_session(session))
        .with_observations(STEPS)
}

fn seed(brain: &Brain) -> anyhow::Result<()> {
    brain.remember("overview", OVERVIEW, Public)?;
    brain.remember("staging", STAGING, Public)?;
    Ok(())
}

#[test]
fn timed_delivery_preserves_receipt_history_and_feedback() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut brain = Brain::open(dir.path())?;
    seed(&brain)?;
    let index = brain.document_index(Public)?;
    let db = Connection::open(dir.path().join("memory.db"))?;
    let events = || {
        db.query_row("SELECT count(*) FROM turn_events", [], |r| {
            r.get::<_, usize>(0)
        })
    };
    for deferred in [false, true] {
        brain.set_async_turn_delivery(deferred);
        let session = if deferred { "deferred" } else { "inline" };
        let q = request(session, Public);
        let plan = || {
            brain
                .prepare_turn(&q)
                .with_responses(&index, 2)
                .with_history()
                .with_graph()
        };
        let before = events()?;
        let plain = plan().deliver()?;
        let start = std::time::Instant::now();
        let (timed, times) = plan().deliver_timed()?;
        let elapsed = start.elapsed();
        assert!(times.total() <= elapsed && !times.total().is_zero());
        assert_eq!(
            times.total(),
            times.evidence + times.recognition + times.receipt + times.ledger
        );
        let receipt = &timed.turn.receipt;
        let mut expected = plain.turn.receipt;
        assert_ne!(expected.id, receipt.id);
        expected.id.clone_from(&receipt.id);
        assert_eq!(receipt, &expected);
        assert_eq!(timed.turn.recognition.len(), STEPS.len());
        assert!(timed.graph.is_some());
        if !deferred {
            assert_eq!(events()?, before + 2);
        }
        brain.record_turn_outcome(receipt, &[("staging", Wrong)])?;
        brain.flush_turn_deliveries()?;
        assert_eq!(events()?, before + 2);
        let wrong: usize = db.query_row(
            "SELECT count(*) FROM turn_members WHERE occurrence_id=?1 AND memory_key='staging' AND outcome='wrong'",
            [&receipt.id], |r| r.get(0))?;
        assert_eq!(wrong, 1);
        assert!(brain
            .prepare_turn(&q)
            .with_responses(&index, 0)
            .deliver_timed()
            .is_err());
        assert_eq!(events()?, before + 2);
    }
    Ok(())
}

fn episodes(brain: &Brain) -> anyhow::Result<()> {
    let start = "2024-01-01T12:00:00Z".parse::<chrono::DateTime<Utc>>()?;
    for (i, action) in ["Cleared the lock", "Cleared the lock", "Rebuilt the folder"]
        .iter()
        .enumerate()
    {
        for (j, text) in [STEPS[0], STEPS[1], action].iter().enumerate() {
            brain.remember_with(
                &format!("event-{i}-{j}"),
                text,
                RememberOpts {
                    episode_id: Some(format!("old-{i}")),
                    created_at: Some(start + Duration::seconds((i * 10 + j) as i64)),
                    visibility: Public,
                    ..Default::default()
                },
            )?;
        }
    }
    Ok(())
}

#[test]
fn one_delivery_connects_cascade_review_recognition_history_and_feedback() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut brain = Brain::open(dir.path())?;
    seed(&brain)?;
    episodes(&brain)?;
    brain.set_async_turn_delivery(true);
    let before = brain.count_retrieval_events()?;
    let first = brain.turn_in_situation(&request("one", Public))?;
    assert!(first.receipt.delivered_key("staging"));
    let review = brain.review_turn(&first.receipt, QUERY, Public, &[("staging", Relevant)])?;
    assert_eq!(brain.count_retrieval_events()?, before);
    brain.record_turn_outcome(&first.receipt, &[("staging", Used), ("overview", Wrong)])?;
    let first_id = first.receipt.id.clone();
    let reviews = [review];
    let next = brain
        .prepare_turn(&request("two", Public))
        .with_reviews(&reviews, 1)
        .with_history()
        .deliver()?;
    let turn = &next.turn;
    assert_eq!(turn.receipt.policy, TurnPolicyVersion::ReviewedV1);
    assert_eq!(turn.hits.len(), 1);
    assert_eq!(turn.hits[0].key, "staging");
    assert_eq!(turn.receipt.delivered.len(), 1);
    assert_eq!(turn.receipt.delivered[0].id, turn.hits[0].id);
    assert_eq!(turn.receipt.delivered[0].rank, 0);
    assert_eq!(turn.recognition.len(), STEPS.len());
    assert_eq!(next.ranks.len(), 2);
    assert_eq!(next.ranks[0].support[0].review_id, first_id);
    assert_eq!(
        (
            next.ranks[1].key.as_str(),
            next.ranks[1].passage_rank,
            next.ranks[1].rank
        ),
        ("overview", 1, 2)
    );
    let block = turn.context_block(&RenderOptions::published());
    assert!(block.contains("staging") && block.contains("Stale lock"));
    for excluded in [
        "General recovery",
        "Rebuilt the folder",
        "Staging write stalled",
    ] {
        assert!(!block.contains(excluded));
    }
    let earlier = next.episodes().unwrap().sequence.unwrap();
    assert_eq!(earlier.episodes(), 3);
    assert_eq!(earlier.majority().unwrap().content, "Cleared the lock");
    assert_eq!(
        earlier
            .check_follow_up("Rebuilt the folder")
            .unwrap()
            .witness
            .next
            .key,
        "event-2-2"
    );
    let history = next
        .prior_outcomes
        .iter()
        .find(|r| r.memory.key == "staging")
        .unwrap();
    assert_eq!(history.witnesses.used, [first_id]);
    assert_eq!(brain.count_retrieval_events()?, before + 1);
    assert!(brain
        .record_turn_outcome(&turn.receipt, &[("overview", Used)])
        .is_err());
    assert!(brain
        .review_turn(&turn.receipt, QUERY, Public, &[("overview", Relevant)])
        .is_err());
    for _ in 0..2 {
        brain.record_turn_outcome(&turn.receipt, &[("staging", Used)])?;
    }
    assert_eq!(brain.count_retrieval_events()?, before + 2);
    let receipt = turn.receipt.clone();
    drop(brain);

    let brain = Brain::open(dir.path())?;
    let replay = brain.review_turn(&receipt, QUERY, Public, &[("staging", Relevant)])?;
    let third = brain
        .prepare_turn(&request("three", Public))
        .with_history()
        .with_reviews(&[replay], 1)
        .deliver()?;
    let repeated = third
        .prior_outcomes
        .iter()
        .find(|row| row.memory.key == "staging")
        .unwrap();
    assert_eq!(repeated.verdict(), SituationVerdict::RepeatedUse);
    assert!(repeated.witnesses.used.contains(&receipt.id));
    assert_eq!(third.ranks[0].support[0].review_id, receipt.id);
    assert_eq!(brain.count_retrieval_events()?, before + 2);
    let stats = brain.memory_outcome_evidence(20)?;
    let overview = stats.iter().find(|r| r.memory_key == "overview").unwrap();
    assert_eq!(
        (overview.delivered, overview.used, overview.wrong),
        (1, 0, 1)
    );
    assert_eq!(brain.unlink_situation(STEPS)?, 4);
    brain.forget("staging")?;
    assert!(brain
        .review_turn(&receipt, QUERY, Public, &[("staging", Relevant)])
        .is_err());
    let cleared = brain
        .prepare_turn(&request("four", Public))
        .with_reviews(&reviews, 1)
        .with_history()
        .deliver()?;
    assert_eq!(cleared.turn.hits[0].key, "overview");
    assert!(cleared.prior_outcomes.is_empty());
    assert!(cleared.ranks.iter().all(|h| h.key != "staging"));
    Ok(())
}

#[test]
fn reusing_postings_checks_every_row_and_never_caches_feedback() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    seed(&brain)?;
    brain.remember("elsewhere", "Unrelated inventory", Public)?;
    let index = brain.document_index(Public)?;
    let narrower = brain.document_index(Private)?;
    let reviews = [index.review("earlier", QUERY, Public, [("staging", Relevant)])?];
    let compare = |req: &TurnRequest<'_>, supplied: &spectral::DocumentIndex, reusable: bool| {
        let fresh = brain
            .prepare_turn(req)
            .with_reviews(&reviews, 1)
            .with_history()
            .deliver()?;
        let checked = brain
            .prepare_turn(req)
            .with_reviewed_index(supplied, &reviews, 1)
            .with_history()
            .deliver()?;
        assert!(!fresh.reused_document_index);
        assert_eq!(checked.reused_document_index, reusable);
        assert_eq!(checked.ranks, fresh.ranks);
        assert_eq!(
            checked.turn.receipt.delivery_digest,
            fresh.turn.receipt.delivery_digest
        );
        assert_eq!(checked.prior_outcomes, fresh.prior_outcomes);
        Ok::<_, anyhow::Error>(checked.turn.receipt)
    };
    let initial = compare(&request("first", Public), &index, true)?;
    assert!(initial.delivered_key("staging"));
    brain.record_turn_outcome(&initial, &[("staging", Wrong)])?;
    // The explicit report commits one event with an empty used set.
    assert_eq!(brain.count_retrieval_events()?, 1);
    // Unchanged postings, new veto. A fresh request must see the report.
    let next = compare(&request("next", Public), &index, true)?;
    assert!(next.delivered_key("overview"));
    // Even an index with identical keys at another scope is not reusable.
    compare(&request("next", Public), &narrower, false)?;
    brain.remember("hidden", "Cobalt export recovery", Private)?;
    compare(&request("next", Public), &index, true)?;
    let mut earlier = request("next", Public);
    earlier.context = earlier.context.with_now("2000-01-01T00:00:00Z".parse()?);
    assert!(compare(&earlier, &index, false)?.delivered.is_empty());
    // Equal size, same keys and a changed non-hit. Its terms still contribute
    // to corpus statistics, so a shortlist-only check would be unsafe.
    brain.remember("elsewhere", "Changed inventory", Public)?;
    compare(&request("next", Public), &index, false)?;
    let current = brain.document_index(Public)?;
    assert_eq!(brain.count_retrieval_events()?, 1);
    brain.forget("overview")?;
    assert_eq!(brain.count_retrieval_events_by_method("topk_fts")?, 0);
    let after = compare(&request("next", Public), &current, false)?;
    assert!(!after.delivered_key("overview"));
    assert_eq!(brain.count_retrieval_events()?, 1);
    Ok(())
}

#[test]
fn private_review_of_public_text_cannot_change_public_rank_or_history() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    seed(&brain)?;
    let prior = brain
        .prepare_turn(&request("hidden", Private))
        .with_reviews(&[], 2)
        .with_history()
        .deliver()?;
    let r = &prior.turn.receipt;
    let review = brain.review_turn(r, QUERY, Public, &[("staging", Relevant)])?;
    brain.record_turn_outcome(r, &[("staging", Used)])?;
    let reviews = [review];
    let public = brain
        .prepare_turn(&request("reader", Public))
        .with_reviews(&reviews, 1)
        .with_history()
        .deliver()?;
    let private = brain
        .prepare_turn(&request("owner", Private))
        .with_reviews(&reviews, 1)
        .with_history()
        .deliver()?;
    assert!(public.prior_outcomes.is_empty());
    assert_eq!(private.prior_outcomes.len(), 1);
    assert_eq!(public.turn.hits[0].key, "overview");
    assert_eq!(private.turn.hits[0].key, "staging");
    assert!(public.ranks[0].support.is_empty());
    brain.remember(
        "secret",
        "Cobalt export recovery\nCobalt export recovery",
        Private,
    )?;
    let again = brain
        .prepare_turn(&request("later", Public))
        .with_reviews(&reviews, 1)
        .with_history()
        .deliver()?;
    assert_eq!(public.ranks, again.ranks);
    assert!(again.prior_outcomes.is_empty());
    Ok(())
}

#[test]
fn malformed_plans_and_conflicting_reviews_fail_before_delivery() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    seed(&brain)?;
    let turn = brain.turn(&request("earlier", Public))?;
    let yes = brain.review_turn(&turn.receipt, QUERY, Public, &[("staging", Relevant)])?;
    let no = brain.review_turn(&turn.receipt, QUERY, Public, &[("staging", Rejected)])?;
    let db = Connection::open(dir.path().join("memory.db"))?;
    let count = || {
        db.query_row("SELECT COUNT(*) FROM turn_events", [], |row| {
            row.get::<_, usize>(0)
        })
    };
    assert_eq!(count()?, 1);
    let mut q = request("now", Public);
    assert!(brain
        .prepare_turn(&q)
        .with_reviews(&[yes, no], 2)
        .deliver()
        .is_err());
    assert!(brain
        .prepare_turn(&q)
        .with_reviews(&[], 0)
        .deliver()
        .is_err());
    assert!(brain
        .prepare_turn(&request("", Public))
        .with_history()
        .deliver()
        .is_err());
    q.policy = TurnPolicyVersion::ReviewedV1;
    assert!(brain.turn(&q).is_err());
    q.query = None;
    assert!(brain
        .prepare_turn(&q)
        .with_reviews(&[], 2)
        .deliver()
        .is_err());
    assert_eq!(count()?, 1);
    assert_eq!(brain.count_retrieval_events()?, 0);
    Ok(())
}

#[test]
fn a_hidden_graph_edge_cannot_reach_public_neighbors() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::builder()
        .data_dir(dir.path())
        .ontology_path("../spectral-graph/tests/fixtures/brain_ontology.toml")
        .build()?;
    brain.assert("Mark", "knows", "Carol", 0.9, Private)?;
    brain.assert("Mark", "studies", "Library", 0.9, Public)?;
    brain.assert("Carol", "prepares_for", "Exam", 0.9, Public)?;
    let public = brain.recall_graph("Mark", Public)?;
    assert_eq!(
        public.triples.len(),
        1,
        "hidden bridge revealed Carol's public facts"
    );
    assert_eq!(public.triples[0].predicate, "studies");
    assert_eq!(public.neighborhood.entities.len(), 2);
    let private = brain.recall_graph("Mark", Private)?;
    assert_eq!(private.triples.len(), 3);
    let mut req = TurnRequest::query("Mark", Public);
    let plan = brain.prepare_turn(&req).with_graph().deliver()?;
    assert_eq!(plan.graph.unwrap().triples.len(), 1);
    req.context = RecognitionContext::empty().with_now("2000-01-01T00:00:00Z".parse()?);
    let earlier = brain
        .prepare_turn(&req)
        .with_graph()
        .deliver()?
        .graph
        .unwrap();
    assert!(earlier.triples.is_empty() && earlier.seed_entities.is_empty());
    Ok(())
}

#[test]
fn exact_wrong_report_blocks_a_general_bonus_but_cannot_spill_across_workflows(
) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    seed(&brain)?;
    let first = brain.turn_in_situation(&request("bad", Public))?;
    // A document may be relevant to the topic and wrong for one particular workflow.
    let review = brain.review_turn(&first.receipt, QUERY, Public, &[("staging", Relevant)])?;
    brain.record_turn_outcome(&first.receipt, &[("staging", Wrong)])?;
    let reviews = [review];
    let same = brain
        .prepare_turn(&request("new", Public))
        .with_history()
        .with_reviews(&reviews, 2)
        .deliver()?;
    assert_eq!(same.turn.hits[0].key, "overview");
    let guarded = &same.ranks[1];
    assert_eq!(guarded.situation, Some(SituationVerdict::Rejected));
    assert_eq!(guarded.score, guarded.passage_score);
    assert_eq!(guarded.support[0].review_id, first.receipt.id);
    brain.record_turn_outcome(&same.turn.receipt, &[("staging", Used)])?;
    let disputed = brain
        .prepare_turn(&request("later", Public))
        .with_history()
        .with_reviews(&reviews, 2)
        .deliver()?;
    assert_eq!(
        disputed.ranks[1].situation,
        Some(SituationVerdict::Contested)
    );
    assert_eq!(disputed.ranks[1].score, disputed.ranks[1].passage_score);
    let changed = request("later", Public)
        .with_observations(&["Annual archive opened", "Staging write stalled"]);
    let different = brain
        .prepare_turn(&changed)
        .with_reviews(&reviews, 1)
        .with_history()
        .deliver()?;
    assert_eq!(different.turn.hits[0].key, "staging");
    assert!(different.prior_outcomes.is_empty());
    let unlinked = brain
        .prepare_turn(&request("later", Public))
        .with_reviews(&reviews, 1)
        .deliver()?;
    assert_eq!(unlinked.turn.hits[0].key, "staging");
    // Only the reported member of each committed turn and the two
    // members of the still-open disputed turn retain a link.
    assert_eq!(brain.unlink_situation(STEPS)?, 4);
    let reset = brain
        .prepare_turn(&request("later", Public))
        .with_reviews(&reviews, 1)
        .with_history()
        .deliver()?;
    assert_eq!(reset.turn.hits[0].key, "staging");
    Ok(())
}

#[test]
fn receipts_bind_query_scope_membership_version_and_void_state() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut brain = Brain::open(dir.path())?;
    seed(&brain)?;
    brain.set_async_turn_delivery(true);
    let mut receipt = brain
        .prepare_turn(&request("public", Public))
        .with_reviews(&[], 1)
        .deliver()?
        .turn
        .receipt;
    assert_eq!(receipt.delivered[0].key, "overview");
    let judgments = [("overview", Relevant)];
    assert!(brain
        .review_turn(&receipt, "different question", Public, &judgments)
        .is_err());
    assert!(brain
        .review_turn(&receipt, QUERY, Public, &[judgments[0], judgments[0]])
        .is_err());
    let narrow = brain.review_turn(&receipt, QUERY, Private, &judgments)?;
    receipt.delivered[0].key = "staging".to_owned();
    assert!(brain
        .review_turn(&receipt, QUERY, Public, &[("staging", Relevant)])
        .is_err());
    let public = brain
        .prepare_turn(&request("read", Public))
        .with_reviews(std::slice::from_ref(&narrow), 1)
        .deliver()?;
    assert!(public.ranks[0].support.is_empty());
    let private = brain
        .prepare_turn(&request("read", Private))
        .with_reviews(&[narrow], 1)
        .deliver()?;
    assert_eq!(private.ranks[0].support.len(), 1);
    brain.void_turn_deferred(&receipt);
    assert!(brain
        .review_turn(&receipt, QUERY, Public, &judgments)
        .is_err());
    let stale = public.turn.receipt;
    brain.remember("overview", "Cobalt export recovery\nRevised", Public)?;
    assert!(brain
        .review_turn(&stale, QUERY, Public, &judgments)
        .is_err());
    assert!(brain
        .record_turn_outcome(&stale, &[("overview", Used)])
        .is_err());
    assert_eq!(brain.count_retrieval_events()?, 0);
    Ok(())
}

#[test]
fn dialogue_uses_reviewed_anchor_and_keeps_context_out_of_feedback() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    brain.remember("overview", OVERVIEW, Public)?;
    let base = "2025-01-01T00:00:00Z".parse::<chrono::DateTime<Utc>>()?;
    for (i, (key, text, v)) in [
        ("preceding", "Confirmed the old lock", Public),
        ("hidden", "Private detail", Private),
        ("staging", STAGING, Public),
        ("expired", "Obsolete note", Public),
    ]
    .into_iter()
    .enumerate()
    {
        brain.remember_with(
            key,
            text,
            RememberOpts {
                episode_id: Some("prior".into()),
                visibility: v,
                created_at: Some(base + Duration::seconds(i as i64)),
                ..Default::default()
            },
        )?;
    }
    let sql = Connection::open(dir.path().join("memory.db"))?;
    sql.execute(
        "UPDATE memories SET valid_to='2025-06-01T00:00:00Z' WHERE key='expired'",
        [],
    )?;
    let index = brain.document_index(Public)?;
    let data = [index.review("approved", QUERY, Public, [("staging", Relevant)])?];
    let plan = request("new", Public);
    let (mut got, cited) = brain
        .prepare_turn(&plan)
        .with_reviews(&data, 1)
        .deliver_cited_dialogue(5, 500, spectral::CalendarMode::Recorded)?;
    assert_eq!(got.turn.hits[0].key, "staging");
    assert_eq!(
        got.dialogue
            .iter()
            .map(|d| d.memory.key.as_str())
            .collect::<Vec<_>>(),
        ["staging", "preceding"]
    );
    assert_eq!(
        got.dialogue[1].via.as_deref(),
        Some(got.turn.hits[0].id.as_str())
    );
    assert_eq!(cited.text().lines().count(), 2);
    assert_eq!(cited.feedback_key(1), Some("staging"));
    assert_eq!(cited.via(1), None);
    assert_eq!(cited.via(2), Some(got.turn.hits[0].id.as_str()));
    assert_eq!(cited.feedback_key(2), None);
    assert!(!cited.text().contains("Private detail"));
    assert!(!cited.text().contains("Obsolete note"));
    // Caller-owned evidence cannot renumber a reply already in flight.
    got.dialogue.reverse();
    got.dialogue[0].memory.content.clear();
    assert_eq!(cited.source(2).unwrap().content, "Confirmed the old lock");
    assert_eq!(cited.source(2).unwrap().key, "preceding");
    assert!(brain
        .record_turn_outcome(&got.turn.receipt, &[("preceding", Used)])
        .is_err());
    let limited = brain
        .prepare_turn(&plan)
        .with_reviews(&data, 1)
        .with_dialogue(3, STAGING.len() + 1)
        .deliver()?;
    assert_eq!(limited.dialogue.len(), 1);
    assert_eq!(brain.count_retrieval_events()?, 0);
    Ok(())
}

#[test]
fn planned_routes_preserve_plain_turns_and_recognition_only_never_searches() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    seed(&brain)?;
    for policy in [TurnPolicyVersion::V1, TurnPolicyVersion::V2Shaped] {
        for q in [QUERY, "When did Cobalt export recovery start?"] {
            let mut req = TurnRequest::query(q, Public);
            req.policy = policy;
            let old = brain.turn(&req)?;
            let planned = brain.prepare_turn(&req).deliver()?;
            assert_eq!(
                old.receipt.delivery_digest,
                planned.turn.receipt.delivery_digest
            );
            assert_eq!(old.receipt.delivered, planned.turn.receipt.delivered);
            assert!(planned.episodes().is_none());
            assert!(planned.ranks.is_empty());
        }
    }
    let mut req = request("observing", Public);
    req.query = None;
    let only = brain
        .prepare_turn(&req)
        .with_graph()
        .with_dialogue(10, 400)
        .with_history()
        .deliver()?;
    assert_eq!(only.turn.recognition.len(), STEPS.len());
    assert!(only.graph.is_none() && only.dialogue.is_empty() && only.turn.hits.is_empty());
    assert!(only
        .turn
        .context_block(&RenderOptions::published())
        .is_empty());
    assert_eq!(brain.count_retrieval_events()?, 0);
    Ok(())
}

#[test]
fn temporal_turn_only_logs_reported_use_and_standalone_search_still_logs() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    seed(&brain)?;
    let question = "When did Cobalt export recovery start?";
    assert_eq!(
        spectral::QuestionShape::classify(question).retrieval_route(),
        spectral::RetrievalRoute::TopkFts
    );
    let mut q = TurnRequest::query(question, Public);
    q.policy = TurnPolicyVersion::V2Shaped;
    let received = brain.turn(&q)?;
    assert!(received.hits.len() >= 2);
    assert_eq!(brain.count_retrieval_events()?, 0);
    let selected = received.hits[0].key.as_str();
    for _ in 0..2 {
        brain.record_turn_outcome(&received.receipt, &[(selected, Used)])?;
    }
    assert_eq!(brain.count_retrieval_events()?, 1);
    assert_eq!(brain.count_retrieval_events_by_method("topk_fts")?, 0);
    brain.recall_topk_fts(question, &spectral::RecallTopKConfig::default(), Public)?;
    assert_eq!(brain.count_retrieval_events_by_method("topk_fts")?, 1);
    Ok(())
}

#[test]
fn routed_turn_delivers_the_chosen_direct_ranking_with_one_receipt() -> anyhow::Result<()> {
    use spectral::DocumentRanking::{Passage, TfIdf};
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    seed(&brain)?;
    episodes(&brain)?;
    let index = brain.document_index(Public)?;
    for (q, mode) in [
        (QUERY, Passage),
        ("Cobalt export recovery. Inspect the stale lock.", TfIdf),
    ] {
        let request = TurnRequest::query(q, Public)
            .with_observations(STEPS)
            .with_context(RecognitionContext::empty().with_session("live"));
        let expected = index.search(q, 3, mode)?;
        let result = brain
            .prepare_turn(&request)
            .with_routed_documents(&index, 3)
            .with_dialogue(4, 500)
            .with_history()
            .deliver()?;
        assert_eq!(result.routed_ranking, Some(mode));
        assert_eq!(
            result.turn.receipt.policy,
            TurnPolicyVersion::RoutedDocumentsV1
        );
        assert!(result.reused_document_index && result.ranks.is_empty());
        assert_eq!(
            result
                .turn
                .receipt
                .delivered
                .iter()
                .map(|d| d.key.as_str())
                .collect::<Vec<_>>(),
            expected.iter().map(|h| h.key).collect::<Vec<_>>()
        );
        assert_eq!(result.episodes().unwrap().sequence.unwrap().episodes(), 3);
        assert_eq!(result.turn.recognition.len(), 2);
        assert!(brain
            .prepare_turn(&request)
            .with_routed_documents(&index, 0)
            .deliver()
            .is_err());
    }
    assert_eq!(brain.count_retrieval_events()?, 0);
    Ok(())
}

#[test]
fn indexed_delivery_rechecks_clock_owner_and_external_writes() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    seed(&brain)?;
    let sql = Connection::open(dir.path().join("memory.db"))?;
    let expires = Utc::now() + Duration::days(1);
    sql.execute(
        "UPDATE memories SET valid_to=?1 WHERE key='overview'",
        [expires.to_rfc3339()],
    )?;
    let index = brain.document_index(Public)?;
    for (clock, expected) in [(expires - Duration::nanoseconds(1), true), (expires, false)] {
        let mut q = request("live", Public);
        q.context = q.context.with_now(clock);
        let result = brain
            .prepare_turn(&q)
            .with_reviewed_index(&index, &[], 2)
            .deliver()?;
        assert_eq!(result.reused_document_index, expected);
        assert_eq!(result.turn.receipt.delivered_key("overview"), expected);
        let fresh = brain.prepare_turn(&q).with_reviews(&[], 2).deliver()?;
        assert_eq!(fresh.ranks, result.ranks);
    }
    // The original index is still in hand, but another connection narrows access.
    sql.execute(
        "UPDATE memories SET visibility='private' WHERE key='overview'",
        [],
    )?;
    let q = request("live", Public);
    let current = brain
        .prepare_turn(&q)
        .with_routed_documents(&index, 2)
        .deliver()?;
    assert!(!current.reused_document_index && !current.turn.receipt.delivered_key("overview"));
    let other = tempfile::tempdir()?;
    let second = Brain::open(other.path())?;
    second.remember("different", "Cobalt export recovery", Public)?;
    second.remember("unrelated", "Cobalt warehouse", Public)?;
    // This clock predates the second brain's rows.
    let early = second
        .prepare_turn(&q)
        .with_routed_documents(&index, 2)
        .deliver()?;
    assert!(early.turn.hits.is_empty());
    let q = request("second", Public);
    let foreign = second
        .prepare_turn(&q)
        .with_routed_documents(&index, 2)
        .deliver()?;
    assert!(!foreign.reused_document_index);
    assert!(foreign.turn.receipt.delivered_key("different"));
    Ok(())
}

#[test]
fn cue_snapshot_keeps_conflicts_unfinished_runs_and_session_exclusions() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    let base = "2024-05-01T00:00:00Z".parse::<chrono::DateTime<Utc>>()?;
    let cue = STEPS[1];
    for (ep, events) in [
        ("loop", vec![STEPS[0], cue, "A", STEPS[0], cue, "B"]),
        ("ends", vec![STEPS[0], cue]),
        ("good", vec![STEPS[0], cue, "B"]),
        ("other", vec!["different", cue, "C"]),
        ("live", vec![STEPS[0], cue, "D"]),
        ("late", vec![STEPS[0], cue, "E"]),
        ("irrelevant", vec!["different", "not the cue", "A"]),
    ] {
        for (i, text) in events.iter().enumerate() {
            let at = if ep == "late" && i == 2 {
                base + Duration::days(2)
            } else {
                base + Duration::seconds(i as i64)
            };
            brain.remember_with(
                &format!("{ep}-{i}"),
                text,
                RememberOpts {
                    episode_id: Some(ep.to_owned()),
                    created_at: Some(at),
                    visibility: Public,
                    ..Default::default()
                },
            )?;
        }
    }
    let mut req = request("live", Public);
    req.context = req.context.with_now(base + Duration::days(1));
    let full = brain.episode_index(Public, &req.context)?;
    let inspected = brain.inspect_episodes(STEPS, Public, &req.context)?;
    assert_eq!(inspected.exact(), full.compare(STEPS));
    let complete = inspected.exact().unwrap().sequence.unwrap();
    assert_eq!(
        (
            complete.episodes(),
            complete.conflicts.len(),
            complete.unfinished.len()
        ),
        (3, 1, 1)
    );

    // At the turn clock the last run is still unfinished. The later E
    // cannot supply a vote or remove an observation from the denominator.
    let delivered = brain.prepare_turn(&req).with_history().deliver()?;
    let seq = delivered.episodes().unwrap().sequence.unwrap();
    assert_eq!(
        (seq.episodes(), seq.conflicts.len(), seq.unfinished.len()),
        (4, 1, 2)
    );
    assert!(seq.branches.iter().all(|b| b.content != "E"));
    brain.forget("late-2")?;
    assert_eq!(
        delivered.episodes(),
        brain.episode_index(Public, &req.context)?.compare(STEPS)
    );
    Ok(())
}
