//! Conversation search through the public facade, using real temporary brains.
use chrono::{DateTime, Duration, TimeZone, Utc};
use spectral::{
    Brain, CalendarMode, ConversationHits, ConversationIndex, Embedder, MemoryOutcome,
    RecognitionContext, RememberOpts, TurnPolicyVersion, TurnRequest,
    Visibility::{self, Private, Public},
};
use std::sync::{Arc, Mutex};

const ASK: &str = "When does the Lisbon ferry leave?";

fn at(minute: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 3, 1, 9, 0, 0).unwrap() + Duration::minutes(minute)
}

fn context(minute: i64) -> RecognitionContext {
    RecognitionContext::empty().with_now(at(minute))
}

fn say(brain: &Brain, key: &str, talk: &str, minute: i64, text: &str, visibility: Visibility) {
    let opts = RememberOpts {
        visibility,
        episode_id: Some(talk.into()),
        created_at: Some(at(minute)),
        ..Default::default()
    };
    brain.remember_with(key, text, opts).unwrap();
}

fn seeded() -> (tempfile::TempDir, Brain) {
    let dir = tempfile::tempdir().unwrap();
    let brain = Brain::open(dir.path()).unwrap();
    say(
        &brain,
        "ask",
        "trip",
        0,
        "Ana: When does the Lisbon ferry leave?",
        Public,
    );
    say(&brain, "reply", "trip", 1, "Ben: Friday at nine.", Public);
    say(
        &brain,
        "other",
        "work",
        0,
        "Ana: The review moved to Friday.",
        Public,
    );
    (dir, brain)
}

fn search(
    brain: &Brain,
    index: Option<&ConversationIndex>,
    v: Visibility,
    now: i64,
) -> ConversationHits {
    let found = brain
        .recall_conversation(ASK, v, &context(now), index, 10, 10_000)
        .unwrap();
    let keys: Vec<_> = found.matches.iter().map(|m| &m.key).collect();
    assert_eq!(keys, found.hits.iter().map(|h| &h.key).collect::<Vec<_>>());
    found
}

fn keys(found: &ConversationHits) -> Vec<&str> {
    found.hits.iter().map(|h| h.key.as_str()).collect()
}

#[test]
fn a_reply_is_delivered_with_its_question_and_lands_on_the_receipt() {
    let (_dir, brain) = seeded();
    let index = brain.conversation_index(Public, &context(60)).unwrap();
    let documents = brain.document_index(Public).unwrap();
    let ask = TurnRequest::query(ASK, Public)
        .with_context(context(60).with_session("now"))
        .with_observations(&["Opened the booking page", "Chose a Friday fare"]);
    let turn = brain
        .prepare_turn(&ask)
        .with_responses(&documents, 1)
        .with_conversations(&index, 10, 10_000)
        .with_history()
        .with_graph()
        .deliver()
        .unwrap();
    assert!(turn.reused_conversation_index && !turn.reused_document_index);
    assert_eq!(turn.turn.receipt.policy.as_str(), "conversations-v2");
    let delivered: Vec<_> = turn
        .turn
        .receipt
        .delivered
        .iter()
        .map(|d| d.key.as_str())
        .collect();
    assert_eq!(delivered, ["ask", "reply"]);
    let explained: Vec<_> = turn.conversation.iter().map(|m| m.key.as_str()).collect();
    assert_eq!(explained, delivered);
    assert_eq!(turn.conversation[1].own, 0.0);
    assert!(turn.conversation[1].nearby > 0.0);

    // The reply was found through its neighbor, yet it is a full source: it
    // has its own number and date, and can earn credit.
    let cited = brain
        .cited_context(&turn.turn.receipt, Public, 10, CalendarMode::Recorded)
        .unwrap();
    assert_eq!(cited.source(2).unwrap().key, "reply");
    assert!(
        cited
            .text()
            .contains("[2] 1 March 2026 | Ben: Friday at nine."),
        "{}",
        cited.text()
    );
    assert_eq!((cited.via(2), cited.feedback_key(2)), (None, Some("reply")));
    let credited = brain
        .record_turn_outcome(&turn.turn.receipt, &[("reply", MemoryOutcome::Used)])
        .unwrap();
    assert_eq!(credited.reinforced, ["reply"]);

    // A later selector replaces this one.
    let turn = brain
        .prepare_turn(&ask)
        .with_conversations(&index, 10, 10_000)
        .with_responses(&documents, 1)
        .deliver()
        .unwrap();
    assert!(turn.conversation.is_empty() && turn.reused_document_index);
}

#[test]
fn private_messages_cannot_change_a_public_result() {
    let (_dir, brain) = seeded();
    let before = search(&brain, None, Public, 60);
    let public = brain.conversation_index(Public, &context(60)).unwrap();
    say(
        &brain,
        "secret",
        "trip",
        2,
        "Ana: The Lisbon ferry ticket is for Eve.",
        Private,
    );
    say(
        &brain,
        "secret2",
        "eve",
        0,
        "Ana: Lisbon ferry, Lisbon ferry.",
        Private,
    );

    let after = search(&brain, Some(&public), Public, 60);
    assert!(!after.reused_index, "any write invalidates a snapshot");
    assert_eq!(before.matches, after.matches);
    assert!(keys(&search(&brain, None, Private, 60)).contains(&"secret"));

    // An index for a wider audience is never used for a narrower one.
    let private = brain.conversation_index(Private, &context(60)).unwrap();
    let narrow = search(&brain, Some(&private), Public, 60);
    assert!(!narrow.reused_index);
    assert_eq!(before.matches, narrow.matches);
}

#[test]
fn edits_and_deletions_are_seen_through_an_old_index() {
    let (_dir, brain) = seeded();
    let index = brain.conversation_index(Public, &context(60)).unwrap();
    assert!(search(&brain, Some(&index), Public, 60).reused_index);

    brain.forget("reply").unwrap();
    let found = search(&brain, Some(&index), Public, 60);
    assert!(!found.reused_index);
    assert_eq!(keys(&found), ["ask"]);

    say(&brain, "ask", "trip", 0, "Ana: Never mind.", Public);
    assert!(search(&brain, Some(&index), Public, 60).hits.is_empty());
}

#[test]
fn a_snapshot_is_reused_only_while_the_same_messages_are_valid() {
    let (dir, brain) = seeded();
    say(
        &brain,
        "later",
        "trip",
        90,
        "Ben: The Lisbon ferry is now at ten.",
        Public,
    );
    let early = brain.conversation_index(Public, &context(60)).unwrap();
    let found = search(&brain, Some(&early), Public, 80);
    assert!(found.reused_index);
    assert_eq!(keys(&found), ["ask", "reply"]);

    let found = search(&brain, Some(&early), Public, 90);
    assert!(!found.reused_index);
    assert!(keys(&found).contains(&"later"));

    // Another process ends a message's validity.
    let current = brain.conversation_index(Public, &context(95)).unwrap();
    let db = rusqlite::Connection::open(dir.path().join("memory.db")).unwrap();
    let end = at(200).to_rfc3339();
    let sql = "UPDATE memories SET valid_to = ?1 WHERE key = 'ask'";
    assert_eq!(db.execute(sql, [end]).unwrap(), 1);
    assert!(!search(&brain, Some(&current), Public, 95).reused_index);

    let open = brain.conversation_index(Public, &context(150)).unwrap();
    assert!(search(&brain, Some(&open), Public, 199).reused_index);
    let found = search(&brain, Some(&open), Public, 200);
    assert!(!found.reused_index && !keys(&found).contains(&"ask"));
    // The same index is right again for an earlier clock it covers.
    assert!(keys(&search(&brain, Some(&open), Public, 150)).contains(&"ask"));
}

#[test]
fn a_refreshed_index_is_reused_and_matches_a_fresh_one() {
    let (_dir, brain) = seeded();
    let mut index = brain.conversation_index(Public, &context(60)).unwrap();
    let mut refresh = |minute| {
        let done = brain.refresh_conversation_index(&mut index, &context(minute));
        let done = done.unwrap();
        let found = search(&brain, Some(&index), Public, minute);
        assert!(found.reused_index);
        assert_eq!(found.matches, search(&brain, None, Public, minute).matches);
        (done.added, done.removed, done.kept, keys(&found).join(" "))
    };
    assert_eq!(refresh(60), (0, 0, 3, "ask reply".into()));

    // A new message arrives with a later clock, as in any running chat.
    say(&brain, "next", "trip", 70, "Ana: From which pier?", Public);
    say(&brain, "quiet", "trip", 71, "Ana: Lisbon ferry!", Private);
    assert_eq!(refresh(71), (1, 0, 3, "ask reply next".into()));

    say(&brain, "reply", "trip", 1, "Ben: No, at ten.", Public);
    assert_eq!(refresh(71).0, 1);
    brain.forget("ask").unwrap();
    assert_eq!(refresh(71), (0, 1, 3, String::new()));
    // An earlier clock takes later messages out again.
    assert_eq!(refresh(60), (0, 1, 2, String::new()));
}

/// A refresh reads text only for rows whose stored hash it does not hold.
#[test]
fn a_refresh_reads_text_only_when_its_hash_changes() {
    let (dir, brain) = seeded();
    // Length in bytes, not characters, sets how much a message borrows.
    let text = "Ben: Le ferry pour Lisbonne part à dix heures — très tôt, café compris.";
    say(&brain, "café", "trip", 2, text, Public);
    let mut index = brain.conversation_index(Public, &context(60)).unwrap();
    let mut refresh = |brain: &Brain| {
        let done = brain.refresh_conversation_index(&mut index, &context(60));
        let done = done.unwrap();
        let found = search(brain, Some(&index), Public, 60);
        assert!(found.reused_index);
        (
            done.added,
            done.removed,
            keys(&found).join(" "),
            found.matches,
        )
    };
    let fresh = |brain: &Brain| search(brain, None, Public, 60).matches;
    let (.., before) = refresh(&brain);
    assert_eq!(before, fresh(&brain));

    // Rewritten behind the store's back with its hash unchanged, the row is
    // not read again: the index keeps the text it holds.
    let db = rusqlite::Connection::open(dir.path().join("memory.db")).unwrap();
    let sql = "UPDATE memories SET content = 'Ben: Nothing on boats.' WHERE key = 'reply'";
    assert_eq!(db.execute(sql, []).unwrap(), 1);
    let (added, removed, found, matches) = refresh(&brain);
    assert_eq!((added, removed, found.as_str()), (0, 0, "ask reply café"));
    assert_eq!(matches, before);

    // Without a hash, as some older rows are, the text is always read.
    let sql = "UPDATE memories SET content_hash = NULL WHERE key = 'reply'";
    assert_eq!(db.execute(sql, []).unwrap(), 1);
    let (added, removed, _, matches) = refresh(&brain);
    assert_eq!((added, removed), (1, 1));
    assert_eq!(matches, fresh(&brain));
}

#[test]
fn the_callers_model_adds_meaning_and_never_sees_another_audiences_text() {
    let (_dir, brain) = seeded();
    say(
        &brain,
        "secret",
        "trip",
        2,
        "Ana: The boat is for Eve.",
        Private,
    );
    say(&brain, "boat", "port", 0, "Ben: The boat was late.", Public);
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = seen.clone();
    let model = move |texts: &[&str]| {
        log.lock()
            .unwrap()
            .extend(texts.iter().map(|t| t.to_string()));
        let sea = |t: &&str| ["boat", "ferry"].iter().any(|w| t.contains(w));
        let vectors = texts.iter().map(|t| vec![f32::from(u8::from(sea(t))), 0.0]);
        Ok(vectors.collect())
    };
    let embedder: Arc<dyn Embedder> = Arc::new(model);
    let index = brain
        .conversation_index_with(Public, &context(60), embedder.clone())
        .unwrap();
    let turn = brain
        .prepare_turn(&TurnRequest::query(ASK, Public).with_context(context(60)))
        .with_conversations(&index, 10, 10_000)
        .deliver()
        .unwrap();
    assert_eq!(
        turn.turn.receipt.policy.as_str(),
        "conversations-meaning-v2"
    );
    assert!(turn.reused_conversation_index);
    let boat = turn.conversation.iter().find(|m| m.key == "boat").unwrap();
    assert!(boat.own == 0.0 && boat.meaning > 0.0);
    assert_eq!(
        seen.lock().unwrap().len(),
        5,
        "four messages and the question"
    );

    // A wider index given for a narrower audience keeps the model, not the rows.
    let private = brain
        .conversation_index_with(Private, &context(60), embedder)
        .unwrap();
    seen.lock().unwrap().clear();
    let narrow = search(&brain, Some(&private), Public, 60);
    assert!(!narrow.reused_index);
    assert_eq!(
        narrow.matches,
        search(&brain, Some(&index), Public, 60).matches
    );
    assert!(seen.lock().unwrap().iter().all(|t| !t.contains("Eve")));
}

#[test]
fn another_brain_with_the_same_history_cannot_lend_its_index() {
    let ((_a, first), (_b, second)) = (seeded(), seeded());
    let index = first.conversation_index(Public, &context(60)).unwrap();
    let found = search(&second, Some(&index), Public, 60);
    assert!(!found.reused_index);
    assert_eq!(keys(&found), ["ask", "reply"]);
}

#[test]
fn budgets_hold_and_search_alone_records_nothing() {
    let (dir, brain) = seeded();
    let events = || {
        rusqlite::Connection::open(dir.path().join("memory.db"))
            .unwrap()
            .query_row("SELECT count(*) FROM turn_events", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
    };
    let before = events();
    let size = "Ben: Friday at nine.".len() + 1;
    for (messages, bytes, want) in [
        (1, 10_000, vec!["ask"]),
        (10, size, vec!["reply"]),
        (10, size - 1, vec![]),
        (0, 10_000, vec![]),
    ] {
        let found = brain
            .recall_conversation(ASK, Public, &context(60), None, messages, bytes)
            .unwrap();
        assert_eq!(keys(&found), want, "{messages} messages, {bytes} bytes");
    }
    assert_eq!(events(), before);
}

#[test]
fn meaning_needs_its_index_and_a_plan_needs_a_query() {
    let (_dir, brain) = seeded();
    let mut ask = TurnRequest::query(ASK, Public).with_context(context(60));
    // A plain turn keeps its own index for the word rules, but has no model.
    ask.policy = TurnPolicyVersion::ConversationsMeaningV2;
    let error = brain.turn(&ask).unwrap_err().to_string();
    assert!(error.contains("with_conversations"), "{error}");
    ask.policy = TurnPolicyVersion::ConversationsV2;
    assert_eq!(brain.turn(&ask).unwrap().hits[0].key, "ask");
    ask.query = None;
    let index = brain.conversation_index(Public, &context(60)).unwrap();
    let plan = brain.prepare_turn(&ask).with_conversations(&index, 5, 500);
    assert!(plan.deliver().is_err());
}
