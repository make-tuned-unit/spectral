//! Conversation search through a plain turn, with the index the brain keeps.
use chrono::{DateTime, Duration, TimeZone, Utc};
use spectral::{
    Brain, RecognitionContext, RememberOpts, TurnPolicyVersion, TurnRequest, TurnResult,
    Visibility::{self, Private, Public},
};

const TALK: [(&str, &str, i64, &str); 8] = [
    ("a1", "trip", 0, "Ana: When does the Lisbon ferry leave?"),
    ("b1", "trip", 1, "Ben: Friday at nine, from the south pier."),
    ("a2", "trip", 2, "Ana: Should I book seats for both of us?"),
    (
        "b2",
        "trip",
        3,
        "Ben: Yes please, and a cabin if one is free.",
    ),
    (
        "a3",
        "work",
        10,
        "Ana: The quarterly review moved to Friday.",
    ),
    (
        "b3",
        "work",
        11,
        "Ben: Then I will send the invoices on Thursday.",
    ),
    ("u1", "chat", 20, "User: I moved to Lisbon last spring."),
    (
        "s1",
        "chat",
        21,
        "Assistant: How do you like the city so far?",
    ),
];

const ASKS: [&str; 5] = [
    "When does the Lisbon ferry leave?",
    "Who books the cabin?",
    "What did Ana say about the review?",
    "Where did I move?",
    "What did you ask me about the city?",
];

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
    for (key, talk, minute, text) in TALK {
        say(&brain, key, talk, minute, text, Public);
    }
    (dir, brain)
}

fn request(
    query: &str,
    visibility: Visibility,
    minute: i64,
    policy: TurnPolicyVersion,
) -> TurnRequest<'_> {
    TurnRequest {
        policy,
        ..TurnRequest::query(query, visibility).with_context(context(minute))
    }
}

fn delivered(turn: &TurnResult) -> Vec<String> {
    turn.receipt
        .delivered
        .iter()
        .map(|d| d.key.clone())
        .collect()
}

/// What a plan delivers with a new index and the plain turn's budget.
fn planned(brain: &Brain, ask: &str, visibility: Visibility, minute: i64, cue: bool) -> TurnResult {
    let mut index = brain
        .conversation_index(visibility, &context(minute))
        .unwrap();
    index.set_speaker_cue(cue);
    let ask = TurnRequest::query(ask, visibility).with_context(context(minute));
    let turn = brain
        .prepare_turn(&ask)
        .with_conversations(&index, 40, 6_000)
        .deliver()
        .unwrap();
    assert!(turn.reused_conversation_index);
    turn.turn
}

#[test]
fn a_plain_turn_delivers_what_a_plan_with_the_same_budget_does() {
    let (_dir, brain) = seeded();
    for (policy, cue) in [
        (TurnPolicyVersion::ConversationsV2, true),
        (TurnPolicyVersion::ConversationsV1, false),
    ] {
        for ask in ASKS {
            let plain = brain.turn(&request(ask, Public, 60, policy)).unwrap();
            let plan = planned(&brain, ask, Public, 60, cue);
            assert_eq!(plain.receipt.policy, policy);
            assert_eq!(plan.receipt.policy, policy);
            assert!(!delivered(&plain).is_empty(), "{ask}");
            assert_eq!(delivered(&plain), delivered(&plan), "{ask}");
        }
    }
    // A plan without a search of its own uses the kept index too.
    let ask = request(ASKS[1], Public, 60, TurnPolicyVersion::ConversationsV2);
    let turn = brain.prepare_turn(&ask).deliver().unwrap();
    assert_eq!(
        delivered(&turn.turn),
        delivered(&planned(&brain, ASKS[1], Public, 60, true))
    );
}

#[test]
fn the_kept_index_follows_time_saves_forgetting_and_audiences() {
    let (_dir, brain) = seeded();
    let turn = |ask: &str, visibility, minute| {
        let ask = request(ask, visibility, minute, TurnPolicyVersion::ConversationsV2);
        delivered(&brain.turn(&ask).unwrap())
    };
    let cabin = "Who books the cabin?";
    // Each turn sees what its own `now` sees, in either direction.
    assert!(!turn(cabin, Public, 2).contains(&"b2".into()));
    assert!(turn(cabin, Public, 60).contains(&"b2".into()));
    assert!(!turn(cabin, Public, 2).contains(&"b2".into()));

    let packed = "What did Cleo pack for the trip?";
    let before = turn(packed, Public, 60);
    say(
        &brain,
        "c1",
        "trip",
        4,
        "Cleo: I packed sandwiches.",
        Private,
    );
    assert_eq!(turn(packed, Public, 60), before);
    assert!(turn(packed, Private, 60).contains(&"c1".into()));
    assert_eq!(
        turn(packed, Private, 60),
        delivered(&planned(&brain, packed, Private, 60, true))
    );

    brain.forget("c1").unwrap();
    let after = turn(packed, Private, 60);
    assert!(!after.contains(&"c1".into()));
    assert_eq!(
        after,
        delivered(&planned(&brain, packed, Private, 60, true))
    );
}

#[test]
fn meaning_needs_an_index_and_no_query_searches_nothing() {
    let (_dir, brain) = seeded();
    for policy in [
        TurnPolicyVersion::ConversationsMeaningV1,
        TurnPolicyVersion::ConversationsMeaningV2,
    ] {
        let error = brain
            .turn(&request("ferry", Public, 60, policy))
            .unwrap_err();
        assert!(
            error.to_string().contains("conversation_index_with"),
            "{error}"
        );
    }
    let silent = TurnRequest {
        query: None,
        ..request("ferry", Public, 60, TurnPolicyVersion::ConversationsV2)
    };
    assert!(brain.turn(&silent).unwrap().receipt.delivered.is_empty());
}

#[test]
fn notes_saved_together_without_episodes_still_find_their_match() {
    let dir = tempfile::tempdir().unwrap();
    let brain = Brain::open(dir.path()).unwrap();
    let notes = [
        ("n1", "The wifi password for the cabin is larch-42."),
        ("n2", "TODO: call the plumber about the kitchen sink."),
        ("n3", "Dentist appointment moved to the 14th at 3pm."),
        ("n4", "Note: the car insurance renews in May."),
        ("n5", "Mia prefers oat milk in her coffee."),
    ];
    for (key, text) in notes {
        brain.remember(key, text, Private).unwrap();
    }
    let now = RecognitionContext::empty();
    for (ask, want) in [
        ("What is the cabin wifi password?", "n1"),
        ("What is on my todo list?", "n2"),
        ("When is the dentist?", "n3"),
        ("When does the insurance renew?", "n4"),
        ("How does Mia take her coffee?", "n5"),
    ] {
        let ask = TurnRequest {
            policy: TurnPolicyVersion::ConversationsV2,
            ..TurnRequest::query(ask, Private).with_context(now.clone())
        };
        let keys = delivered(&brain.turn(&ask).unwrap());
        assert_eq!(keys.first().map(String::as_str), Some(want), "{keys:?}");
    }
}

#[test]
fn the_date_cue_has_its_own_label_in_plans_and_plain_turns() {
    let (_dir, brain) = seeded();
    let ask = "What did Ana say on 1 March?";
    let mut index = brain.conversation_index(Public, &context(60)).unwrap();
    index.set_date_cue(true);
    for (cue, policy) in [
        (true, TurnPolicyVersion::ConversationsDatesV2),
        (false, TurnPolicyVersion::ConversationsDatesV1),
    ] {
        index.set_speaker_cue(cue);
        let plain_ask = TurnRequest::query(ask, Public).with_context(context(60));
        let plan = brain
            .prepare_turn(&plain_ask)
            .with_conversations(&index, 40, 6_000)
            .deliver()
            .unwrap();
        assert_eq!(plan.turn.receipt.policy, policy);
        assert!(plan.conversation.iter().any(|m| m.date > 0.0));
        let plain = brain.turn(&request(ask, Public, 60, policy)).unwrap();
        assert_eq!(plain.receipt.policy, policy);
        assert_eq!(delivered(&plain), delivered(&plan.turn));
    }
    for policy in [
        TurnPolicyVersion::ConversationsMeaningDatesV1,
        TurnPolicyVersion::ConversationsMeaningDatesV2,
    ] {
        assert!(brain.turn(&request(ask, Public, 60, policy)).is_err());
    }
}
