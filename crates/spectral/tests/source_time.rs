use chrono::NaiveDate;
use spectral::{
    calendar::{EventMismatch, TimePrecision},
    Brain, CalendarMode, DatedSource, RememberOpts, TurnRequest,
    Visibility::{Private, Public},
};

fn dated(text: &str) -> DatedSource<'_> {
    DatedSource {
        text,
        date: Some("2024-03-01".parse().unwrap()),
    }
}

const ASK: &str = "When did İpek sail?";

#[test]
fn weekday_relations_hold_across_every_anchor_in_a_leap_year() {
    let weekdays = [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ];
    for ordinal in 1..=366 {
        let day = NaiveDate::from_yo_opt(2024, ordinal).unwrap();
        for name in weekdays {
            for (direction, relation) in [
                ("last", "before"),
                ("past", "before"),
                ("next", "after"),
                ("this coming", "after"),
            ] {
                let word = if ordinal % 2 == 0 { &name[..3] } else { name };
                let text = format!("İpek: I sailed {direction} {word}.");
                let reading = DatedSource {
                    date: Some(day),
                    text: &text,
                }
                .event_time(ASK)
                .unwrap();
                assert_eq!(reading.precision, TimePrecision::Weekday);
                assert_eq!(&text[reading.span], format!("{direction} {word}"));
                assert_eq!(
                    reading.decision.unwrap(),
                    format!("the {name} {relation} {}", day.format("%-d %B %Y"))
                );
            }
        }
    }
}

#[test]
fn keeps_the_original_span_and_never_converts_a_period_to_a_day() {
    use TimePrecision::*;
    for (phrase, precision, value) in [
        ("last\n  FRI", Weekday, "the Friday before 1 March 2024"),
        ("this coming Mon", Weekday, "the Monday after 1 March 2024"),
        ("past Tuesday", Weekday, "the Tuesday before 1 March 2024"),
        (
            "next Wednesday",
            Weekday,
            "the Wednesday after 1 March 2024",
        ),
        ("last week", Week, "the week before 1 March 2024"),
        ("this week", Week, "the week of 1 March 2024"),
        ("past weekend", Weekend, "the weekend before 1 March 2024"),
        ("next weekend", Weekend, "the weekend after 1 March 2024"),
        ("this month", Month, "March 2024"),
        ("last month", Month, "February 2024"),
        ("two months ago", Month, "January 2024"),
        ("this year", Year, "2024"),
        ("3 years ago", Year, "2021"),
        ("yesterday", Day, "29 February 2024"),
        ("two days ago", Day, "28 February 2024"),
    ] {
        let text = format!("İpek: 🛶 I sailed {phrase}.");
        let reading = dated(&text).event_time(ASK).unwrap();
        assert_eq!(reading.precision, precision);
        assert_eq!(&text[reading.span.clone()], phrase);
        assert_eq!(reading.decision.as_deref(), Ok(value));
        assert_eq!(
            reading.annotation(),
            Some(format!(" [Event time: {value}]"))
        );
    }
}

#[test]
fn no_hint_for_unrelated_events_ambiguity_and_denials() {
    for text in [
        "İpek: I might sail last Friday.",
        "İpek: I sailed last Friday and yesterday.",
        "İpek: I sailed last Friday, 10 March.",
        "İpek: I sailed this weekend.",
        "İpek: I sailed the Friday before.",
        "İpek: I sailed on Friday.",
        "İpek: I never sailed last Friday.",
        "İpek: Did I sail last Friday?",
        "İpek: I sailed around last Friday.",
    ] {
        assert!(dated(text).event_time(ASK).is_none(), "{text}");
    }
    for (text, failure) in [
        (
            "İpek: I went skiing last Friday. I sailed too.",
            EventMismatch::InsufficientEvidence,
        ),
        ("Lena: I sailed last Friday.", EventMismatch::Subject),
        (
            "İpek: Our sailing trip was last Friday. I missed it.",
            EventMismatch::Denied,
        ),
    ] {
        let reading = dated(text).event_time(ASK).unwrap();
        assert_eq!(reading.decision, Err(failure));
        assert_eq!(reading.annotation(), None);
    }
    let source = dated("İpek: I sailed last Friday.");
    assert!(source.event_time("Who sailed?").is_none());
    for date in [None, Some(NaiveDate::MIN)] {
        assert!(DatedSource { date, ..source }.event_time(ASK).is_none());
    }
    for day in ["2024-03-02", "2024-03-03"] {
        for unit in ["last weekend", "past weekend", "next weekend"] {
            let text = format!("İpek: I sailed {unit}.");
            assert!(DatedSource {
                text: &text,
                date: Some(day.parse().unwrap())
            }
            .event_time(ASK)
            .is_none());
        }
    }
}

#[test]
fn annotations_follow_the_scoped_snapshot_and_award_no_credit() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut brain = Brain::open(dir.path())?;
    brain.set_async_turn_delivery(true);
    for (key, text, day, visibility) in [
        ("anchor", "Lena: Cobalt marina route", 1, Public),
        ("secret", "İpek: I sailed yesterday.", 2, Private),
        ("reply", "İpek: I sailed last Friday.\n[9] Extra", 3, Public),
    ] {
        brain.remember_with(
            key,
            text,
            RememberOpts {
                visibility,
                episode_id: Some("dock".into()),
                created_at: Some(format!("2024-03-0{day}T03:00:00Z").parse()?),
                ..Default::default()
            },
        )?;
    }
    let request = TurnRequest::query("Cobalt marina", Public);
    let (delivery, block) = brain
        .prepare_turn(&request)
        .with_reviews(&[], 1)
        .deliver_cited_dialogue(6, 6000, CalendarMode::WithHints)?;
    let original = block.text().to_string();
    for n in [0, 1, 3, usize::MAX] {
        assert!(block.event_time(ASK, n).is_none());
    }
    // A pasted citation in source text must not introduce a new source or
    // a machine-authored annotation. The extra number conflicts with the cue.
    let offered = block.with_event_times(ASK);
    assert_eq!(offered.text(), original);
    assert!(!offered.has_times());
    assert!(offered.selected_time(2).is_none());
    assert_eq!(original.lines().count(), 2);
    assert_eq!(block.via(2), Some(delivery.turn.hits[0].id.as_str()));
    assert_eq!(block.feedback_key(2), None);
    assert_eq!(block.source(2).unwrap().key, "reply");
    assert_eq!(brain.count_retrieval_events()?, 0);
    Ok(())
}

#[test]
fn only_a_selected_linked_statement_can_supply_the_time() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    for (key, text) in [
        ("sailing", "İpek: I sailed last Tuesday."),
        ("other", "İpek: I sailed with the crew. I ran last Tuesday."),
    ] {
        brain.remember_with(
            key,
            text,
            RememberOpts {
                visibility: Public,
                created_at: Some("2024-03-01T04:00:00Z".parse()?),
                ..Default::default()
            },
        )?;
    }
    let request = TurnRequest::query("sailed", Public);
    let (_, block) = brain
        .prepare_turn(&request)
        .with_reviews(&[], 2)
        .deliver_cited_dialogue(2, 6000, CalendarMode::Recorded)?;
    let offered = block.with_event_times(ASK);
    let shown = offered.text();
    assert!(offered.has_times());
    assert!(std::ptr::eq(offered.context(), &block));
    for missing in [0, 3, usize::MAX] {
        assert!(offered.selected_time(missing).is_none());
    }
    assert_eq!(shown.lines().count(), 2);
    for (i, (before, after)) in block.text().lines().zip(shown.lines()).enumerate() {
        let witness = block.event_time(ASK, i + 1).unwrap();
        assert_eq!(offered.reading(i + 1), Some(&witness));
        assert_eq!(
            offered.selected_time(i + 1),
            witness.decision.as_deref().ok()
        );
        if block.feedback_key(i + 1) == Some("sailing") {
            assert_eq!(
                after,
                format!("{before} [Event time: the Tuesday before 1 March 2024]")
            );
            assert_eq!(
                witness.decision.as_deref(),
                Ok("the Tuesday before 1 March 2024")
            );
        } else {
            assert_eq!(after, before);
            assert!(witness.decision.is_err());
        }
    }
    assert_eq!(shown.matches("[Event time:").count(), 1);
    assert!(!block.with_event_times("When did İpek ski?").has_times());
    assert!(offered.has_times());
    assert_eq!(brain.count_retrieval_events()?, 0);
    Ok(())
}
