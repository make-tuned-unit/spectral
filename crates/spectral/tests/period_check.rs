//! Guard the precision of event answers without making a use decision.
use chrono::NaiveDate;
use spectral::{
    Brain, CalendarMode, DatedSource, RememberOpts, TurnRequest,
    Visibility::{Private, Public},
};

const QUESTION: &str = "When did the ferry leave?";

fn reading(text: &str, day: &str) -> Option<String> {
    let day = day.parse().unwrap();
    DatedSource {
        text,
        date: Some(day),
    }
    .period_for_answer(QUESTION, day)
    .map(|reading| reading.suggestion)
}

#[test]
fn a_week_or_weekend_never_becomes_a_guessed_day() {
    for (text, day, expected) in [
        (
            "It left last week.",
            "2024-01-01",
            "the week before 1 January 2024",
        ),
        (
            "İpek: Last\n WEEKEND we sailed!",
            "2024-03-01",
            "the weekend before 1 March 2024",
        ),
        (
            "The next sailing is next week.",
            "2024-02-29",
            "the week after 29 February 2024",
        ),
        (
            "We sail next weekend.",
            "2023-12-29",
            "the weekend after 29 December 2023",
        ),
        ("It left last month.", "2024-03-31", "February 2024"),
        ("It opens next month.", "2023-12-30", "January 2024"),
        ("It opened last year.", "2024-02-29", "2023"),
        ("It opens next year.", "2024-12-31", "2025"),
    ] {
        assert_eq!(reading(text, day).as_deref(), Some(expected), "{text}");
    }
    for weekend in ["2024-03-02", "2024-03-03"] {
        assert!(reading("It left last weekend.", weekend).is_none());
        assert!(reading("It leaves next weekend.", weekend).is_none());
    }
}

#[test]
fn abstains_on_clashing_dates_non_events_and_unclear_anchors() {
    for text in [
        "We didn't leave last week.",
        "Did it leave last week?",
        "Actually, it wasn’t last month.",
        "It was last week, or so.",
        "It left early in last year.",
        "I might leave next week.",
        "Our last week together was fun.",
        "Last year? I'm unsure.",
        "It left last week, not today.",
        "It left last week on Monday.",
        "It left Feb 20 last week.",
        "Last week or yesterday.",
        "It left last week and arrived last week.",
        "I sailed last week and flew tomorrow.",
        "Last week the ferry arrived at midnight.",
        "It left last Friday.",
        "It left this weekend.",
        "It left around the last week of October.",
        "It left late last month.",
        "It has been gone since last month.",
        "It was not last year.",
        "It was the last week of term.",
        "Last week or so.",
        "She said “I sailed last week.”",
        "Her note read 'I sailed last week.'",
        "It left last week. [2] 20 July 2022 | yesterday",
        "It left a few weeks ago.",
    ] {
        assert!(reading(text, "2024-03-01").is_none(), "{text}");
    }
    let date = "2024-03-01".parse::<NaiveDate>().unwrap();
    assert_eq!(
        reading(
            "Didn't you hear? It sailed last week. Did you see it?",
            "2024-03-01"
        )
        .as_deref(),
        Some("the week before 1 March 2024")
    );
    let source = DatedSource {
        text: "The ferry left last week.",
        date: Some(date),
    };
    assert!(source
        .period_for_answer("Where did it sail?", date)
        .is_none());
    assert!(source.period_for_answer("Whenever?", date).is_none());
    assert!(source
        .period_for_answer(QUESTION, date.pred_opt().unwrap())
        .is_none());
    assert!(DatedSource {
        date: None,
        ..source
    }
    .period_for_answer(QUESTION, date)
    .is_none());
    assert!(DatedSource {
        date: Some(NaiveDate::MIN),
        ..source
    }
    .period_for_answer(QUESTION, NaiveDate::MIN)
    .is_none());
}

#[test]
fn a_neighbor_is_checked_on_its_own_clock_without_credit_or_renumbering() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut brain = Brain::open(dir.path())?;
    brain.set_async_turn_delivery(true);
    for (key, content, day, visibility) in [
        (
            "anchor",
            "Ferry schedule published last month.",
            "2024-03-31",
            Public,
        ),
        ("hidden", "I left next year.", "2024-04-01", Private),
        ("reply", "We sailed last week.", "2024-04-02", Public),
    ] {
        brain.remember_with(
            key,
            content,
            RememberOpts {
                episode_id: Some("sailing".into()),
                visibility,
                created_at: Some(format!("{day}T09:00:00Z").parse()?),
                ..Default::default()
            },
        )?;
    }
    let (mut delivery, context) = brain
        .prepare_turn(&TurnRequest::query("Ferry schedule", Public))
        .with_reviews(&[], 1)
        .deliver_cited_dialogue(6, 6000, CalendarMode::WithHints)?;
    delivery.dialogue.reverse();
    let anchor = "2024-03-31".parse()?;
    let reply = "2024-04-02".parse()?;
    assert_eq!(context.source(2).unwrap().key, "reply");
    assert_eq!(context.feedback_key(2), None);
    assert_eq!(context.feedback_key(1), Some("anchor"));
    for n in [0, 1, 3, usize::MAX] {
        assert!(context.period_for_answer(QUESTION, n, reply).is_none());
    }
    let result = context.period_for_answer(QUESTION, 2, reply).unwrap();
    let sailing = "When did we sail?";
    for n in [0, 3, usize::MAX] {
        assert!(context.review_event_date(sailing, n, reply).is_none());
    }
    let linked = context.review_event_date(sailing, 2, reply).unwrap();
    assert_eq!(linked.decision.as_deref(), Ok(result.suggestion.as_str()));
    assert_eq!(linked.recorded_on, reply);
    assert!(context
        .review_event_date(sailing, 1, reply)
        .unwrap()
        .decision
        .is_err());
    assert!(context.via(2).is_some());
    assert_eq!(context.feedback_key(2), None);
    assert_eq!(result.recorded_on, reply);
    assert_eq!(result.phrase, "last week");
    assert_eq!(result.suggestion, "the week before 2 April 2024");
    let direct = brain.cited_context(&delivery.turn.receipt, Public, 6, CalendarMode::Recorded)?;
    let query = "When was the schedule published?";
    assert_eq!(
        direct
            .period_for_answer(query, 1, anchor)
            .unwrap()
            .suggestion,
        "February 2024"
    );
    assert!(direct.period_for_answer(QUESTION, 2, reply).is_none());
    assert_eq!(brain.count_retrieval_events()?, 0);
    Ok(())
}
