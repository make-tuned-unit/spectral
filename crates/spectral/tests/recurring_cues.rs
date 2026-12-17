use spectral::{
    turn::recurring::{lookup, merge, CueIndex, CueRule, CueSource},
    Brain, DocumentRanking, MemoryOutcome, RecognitionContext, RememberOpts, TurnPolicyVersion,
    TurnRequest,
    Visibility::{Private, Public},
};

fn source<'a>(title: &'a str, body: &'a str) -> CueSource<'a> {
    CueSource {
        title,
        body,
        blocked: false,
    }
}

#[test]
fn recurring_votes_are_distinct_local_and_reproducible() {
    let mut docs = vec![
        source("orchard amber", "amber trees quartz"),
        source("orchard", "tree amber amber quartz"),
        source("orchard", "quartz stone"),
    ];
    let rule = CueRule::Recognition;
    let cues = rule.suggest("quartz", &docs);
    assert_eq!(lookup(&cues), "amber tree");
    assert_eq!(cues, rule.suggest("quartz", &docs));
    let amber = &cues[0];
    assert_eq!(amber.frequency, 2);
    assert_eq!(amber.votes.len(), 2);
    assert!(amber.votes[0].in_title);
    assert_eq!(amber.votes[1].body_count, 2);
    let expected =
        (2.0 + 2.0f64.ln() + 0.8 * 3.0f64.ln()) * 2.0f64.sqrt() * (4.0f64 / 3.0).ln().sqrt();
    assert!((amber.weight - expected).abs() < 1e-12);
    assert_eq!(lookup(&CueRule::Literal.suggest("quartz", &docs)), "amber");
    assert!(rule.suggest("amber trees", &docs).is_empty());
    docs[1].blocked = true;
    assert!(rule.suggest("quartz", &docs).is_empty());
    docs[1] = source(" orchard amber ", " amber trees quartz ");
    assert!(rule.suggest("quartz", &docs).is_empty());
    assert!(!CueRule::SingleSource.suggest("quartz", &docs).is_empty());
    for i in 3..8 {
        docs.push(source("", if i % 2 == 0 { "one" } else { "two" }));
    }
    docs.push(source("amber", "tree"));
    // Orchard now distinguishes the first three documents. Position nine
    // contributes frequency but cannot supply amber or tree's second vote.
    let expanded = rule.suggest("quartz", &docs);
    assert_eq!(lookup(&expanded), "orchard");
    assert_eq!(expanded[0].frequency, 3);
    assert_eq!(expanded[0].votes.len(), 2);
    assert_eq!(expanded[0].votes[1].direct_rank, 3);
    assert!(rule.suggest("  ", &docs).is_empty());
}

#[test]
fn protected_positions_survive_both_overlap_and_short_limits() {
    let direct = ["a", "b", "c", "d", "e", "f", "g"];
    let related = ["c", "f", "d", "x", "b"];
    let all = merge(&direct, &related, 20);
    assert_eq!(all.len(), 8);
    assert_eq!(all[0].direct, Some(1));
    assert_eq!(all[1].direct, Some(2));
    assert_eq!(all[1].related, Some(5));
    assert_eq!(all[2].direct, Some(3));
    assert!(all[2].score > all[0].score);
    for n in 0..=all.len() {
        assert_eq!(merge(&direct, &related, n), all[..n]);
    }
}

#[test]
fn frequency_tail_agrees_with_live_keys_for_full_and_partial_indexes() {
    let texts: Vec<_> = (0..102)
        .map(|i| {
            let title = if i % 3 == 0 { "Cobalt" } else { "quartz" };
            let body = if i % 2 == 0 {
                "cobalt cobalt"
            } else {
                "frost frost"
            };
            (title, format!("universal {body} rock{i}"))
        })
        .collect();
    let mut docs: Vec<_> = texts.iter().map(|(t, b)| source(t, b)).collect();
    docs[2].blocked = true;
    docs[8].blocked = true;
    // The duplicate has its own frequency contribution, but cannot vote twice.
    docs[4] = source(texts[0].0, &texts[0].1);
    for skipped in [None, Some(0), Some(5), Some(8), Some(97)] {
        let index = CueIndex::new(
            texts
                .iter()
                .enumerate()
                .filter_map(|(i, (t, b))| (Some(i) != skipped).then_some((*t, b.as_str()))),
        );
        for n in [1, 7, 8, 9, 14, 99, 100, 102] {
            let (cached, count) = index.suggest("quartz", &docs[..n]);
            assert_eq!(cached, CueRule::Recognition.suggest("quartz", &docs[..n]));
            let missing = docs[..n.min(100)]
                .iter()
                .filter(|d| skipped.is_some_and(|i| texts[i].1 == d.body))
                .count();
            assert_eq!(count, n.min(100) - missing);
            assert!(cached.iter().all(|c| c.key != "universal"));
            if n >= 100 {
                assert_eq!(
                    cached.iter().find(|c| c.key == "frost").unwrap().frequency,
                    50
                );
                assert_eq!(
                    cached.iter().find(|c| c.key == "cobalt").unwrap().frequency,
                    67
                );
            }
        }
    }
}

#[test]
fn indexed_terms_require_exact_live_fields_and_preserve_occurrences() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    let same = "quartz Ångström";
    let texts = [
        ("a", "quartz Ångström\nquartz Ångström"),
        ("b", "quartz\nÅngström Ångström"),
        ("c", "quartz stone"),
        ("d", "quartz\nbasalt"),
        ("e", "Ångström\nÅngström"),
    ];
    for (key, text) in texts {
        brain.remember(key, text, Public)?;
    }
    let documents = brain.document_index(Public)?;
    let terms = CueIndex::new([
        (same, same),
        (same, same),
        ("quartz", "Ångström Ångström"),
        ("", "quartz stone"),
        ("quartz basalt", ""),
        ("quartz", "forbidden"),
    ]);
    let request = TurnRequest::query("quartz", Public);
    let plain = brain
        .prepare_turn(&request)
        .with_recurring_cues(&documents, 6)
        .deliver()?;
    let cached = brain
        .prepare_turn(&request)
        .with_cue_index(&terms)
        .with_recurring_cues(&documents, 6)
        .deliver()?;
    assert!(cached.reused_document_index);
    assert_eq!(cached.indexed_cue_sources, 3);
    assert_eq!(plain.indexed_cue_sources, 0);
    assert!(cached.turn.receipt.delivered_key("e"));
    assert_eq!(plain.recurring, cached.recurring);
    assert_eq!(
        serde_json::to_value(&cached.turn.hits)?,
        serde_json::to_value(&plain.turn.hits)?
    );
    let trace = cached.recurring.unwrap();
    assert_eq!(lookup(&trace.cues), "ångström");
    assert!(trace.cues[0]
        .votes
        .iter()
        .any(|v| v.in_title && v.body_count == 1));
    assert!(trace.cues[0]
        .votes
        .iter()
        .any(|v| !v.in_title && v.body_count == 2));
    brain.remember("b", "quartz\nrevised", Public)?;
    let changed = brain
        .prepare_turn(&request)
        .with_recurring_cues(&documents, 6)
        .with_cue_index(&terms)
        .deliver()?;
    assert!(!changed.reused_document_index);
    assert_eq!(changed.indexed_cue_sources, 2);
    assert!(changed.recurring.is_none());
    assert!(!changed.turn.receipt.delivered_key("e"));
    Ok(())
}

#[test]
fn expanded_delivery_obeys_scope_clock_and_explicit_feedback() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    for (k, text) in [
        ("a", "quartz\namber"),
        ("b", "quartz\namber amber"),
        ("c", "quartz\nstone"),
        ("x", "amber\namber"),
    ] {
        brain.remember(k, text, Public)?;
    }
    brain.remember("secret", "amber\namber amber amber", Private)?;
    let wrong_scope = brain.document_index(Private)?;
    brain.remember_with(
        "future",
        "amber\namber",
        RememberOpts {
            visibility: Public,
            created_at: Some("2080-01-01T00:00:00Z".parse()?),
            ..Default::default()
        },
    )?;
    let index = brain.document_index(Public)?;
    let query = |session: &str| {
        TurnRequest::query("quartz", Public)
            .with_observations(&["visit", "minerals"])
            .with_context(RecognitionContext::empty().with_session(session))
    };
    let first = query("one");
    let direct = brain
        .prepare_turn(&first)
        .with_responses(&index, 10)
        .deliver()?;
    assert_eq!(direct.turn.hits.len(), 3);
    let top = brain
        .prepare_turn(&first)
        .with_recurring_cues(&index, 2)
        .deliver()?;
    assert!(top.recurring.is_none());
    let delivered = brain
        .prepare_turn(&first)
        .with_recurring_cues(&wrong_scope, 10)
        .with_history()
        .with_graph()
        .with_dialogue(10, 1024)
        .deliver()?;
    assert!(!delivered.reused_document_index);
    assert_eq!(delivered.routed_ranking, Some(DocumentRanking::Passage));
    assert_eq!(delivered.turn.recognition.len(), 2);
    assert!(delivered.association.is_none() && delivered.title_review.is_none());
    assert_eq!(delivered.turn.hits.len(), 4);
    let trace = delivered.recurring.unwrap();
    assert_eq!(trace.ranks.len(), 4);
    assert_eq!(lookup(&trace.cues), "amber");
    for i in 0..2 {
        assert_eq!(direct.turn.hits[i].key, top.turn.hits[i].key);
        assert_eq!(top.turn.hits[i].key, delivered.turn.hits[i].key);
    }
    let receipt = &delivered.turn.receipt;
    assert_eq!(receipt.policy.as_str(), "recurring-cues-v1");
    assert!(receipt.delivered_key("x"));
    assert!(!receipt.delivered_key("secret") && !receipt.delivered_key("future"));
    assert_eq!(brain.count_retrieval_events()?, 0);
    assert!(brain
        .record_turn_outcome(receipt, &[("secret", MemoryOutcome::Used)])
        .is_err());
    brain.record_turn_outcome(receipt, &[("x", MemoryOutcome::Wrong)])?;
    let later = brain
        .prepare_turn(&query("two"))
        .with_recurring_cues(&index, 10)
        .with_history()
        .deliver()?;
    assert!(later.recurring.is_some());
    assert!(!later.turn.receipt.delivered_key("x"));
    brain.record_turn_outcome(&later.turn.receipt, &[("a", MemoryOutcome::Wrong)])?;
    let blocked = brain
        .prepare_turn(&query("three"))
        .with_recurring_cues(&index, 10)
        .with_history()
        .deliver()?;
    assert!(blocked.recurring.is_none());
    assert!(blocked.turn.receipt.delivered_key("a"));
    assert!(!blocked.turn.receipt.delivered_key("x"));
    Ok(())
}

#[test]
fn selector_reset_invalid_requests_long_queries_and_stale_seeds() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    brain.remember("a", "quartz\namber", Public)?;
    brain.remember("b", "quartz\namber amber", Public)?;
    brain.remember("c", "quartz\nstone", Public)?;
    brain.remember("x", "amber\namber", Public)?;
    let index = brain.document_index(Public)?;
    let mut q = TurnRequest::query("quartz", Public);
    q.policy = TurnPolicyVersion::RecurringCuesV1;
    assert!(brain.turn(&q).is_err());
    assert!(brain
        .prepare_turn(&q)
        .with_recurring_cues(&index, 0)
        .deliver()
        .is_err());
    let reset = brain
        .prepare_turn(&q)
        .with_recurring_cues(&index, 10)
        .with_reviews(&[], 3)
        .deliver()?;
    assert!(reset.recurring.is_none());
    assert_eq!(reset.turn.receipt.policy, TurnPolicyVersion::ReviewedV1);
    let long = TurnRequest::query("Explain quartz samples. Which ones contain amber?", Public);
    let expected = brain
        .prepare_turn(&long)
        .with_responses(&index, 4)
        .deliver()?;
    let response = brain
        .prepare_turn(&long)
        .with_recurring_cues(&index, 4)
        .deliver()?;
    assert!(response.recurring.is_none());
    assert_eq!(response.routed_ranking, Some(DocumentRanking::TfIdf));
    assert_eq!(response.response_ranks, expected.response_ranks);
    brain.remember("b", "quartz\nrevised", Public)?;
    let current = brain
        .prepare_turn(&TurnRequest::query("quartz", Public))
        .with_recurring_cues(&index, 4)
        .deliver()?;
    assert!(!current.reused_document_index);
    assert!(current.recurring.is_none());
    assert!(!current.turn.receipt.delivered_key("x"));
    Ok(())
}
