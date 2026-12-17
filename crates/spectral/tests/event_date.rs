use chrono::NaiveDate;
use spectral::{
    calendar::{DateBasis, EventDateReview, EventMismatch},
    DatedSource,
};

fn day() -> NaiveDate {
    "2024-03-01".parse().unwrap()
}

fn review(question: &str, text: &str) -> EventDateReview {
    DatedSource {
        text,
        date: Some(day()),
    }
    .review_event_date(question, day())
    .unwrap()
}

#[test]
fn swapping_only_the_event_breaks_the_link() {
    let events = [
        ("fly", "flew"),
        ("sail", "sailed"),
        ("buy tickets", "bought tickets"),
        ("join a choir", "joined a choir"),
        ("join a league", "joined a league"),
        ("visit parks", "visited a park"),
    ];
    for cue in ["last week", "last month", "yesterday"] {
        for (i, (ask, _)) in events.iter().enumerate() {
            let question = format!("When did Lee {ask} with the team?");
            for (j, (_, action)) in events.iter().enumerate() {
                let text = format!("Lee: I {action} with the team {cue}.");
                let result = review(&question, &text);
                assert_eq!(
                    result.decision.is_ok(),
                    i == j,
                    "{question} {text} {result:?}"
                );
            }
        }
    }
}

#[test]
fn scope_excludes_the_speaker_label_companions_and_other_sentences() {
    let ask = "When did Dana go skiing with Morgan?";
    for text in [
        "Dana: I met Morgan last month. We love skiing.",
        "Dana: I love skiing! Last month I met Morgan.",
        "Dana: I went with Morgan last month.",
        "Dana: I went skiingless last month.",
    ] {
        let r = review(ask, text);
        assert_eq!(r.decision, Err(EventMismatch::InsufficientEvidence));
        assert!(r.matched.is_empty());
    }
    for text in [
        "Morgan: I went skiing last month.",
        "Dana: Morgan went skiing last month.",
    ] {
        assert_eq!(review(ask, text).decision, Err(EventMismatch::Subject));
    }
    assert!(review(ask, "Morgan: Dana went skiing with me last month.")
        .decision
        .is_ok());
    for tail in ["I missed it.", "We couldn't make it.", "It was cancelled."] {
        let text = format!("Dana: Our skiing trip was last month. {tail}");
        assert_eq!(review(ask, &text).decision, Err(EventMismatch::Denied));
    }
}

#[test]
fn keys_preserve_anchors_inflections_and_unicode_offsets() {
    let event = review(
        "When did İpek meet the designers?",
        "İpek: Last   WEEK we met the designer.",
    );
    assert_eq!(event.basis, DateBasis::CopiedPeriod);
    assert_eq!(event.phrase, "last week");
    assert_eq!(
        event.matched,
        [
            ("designer".into(), "designer".into()),
            ("meet".into(), "met".into())
        ]
    );
    assert_eq!(event.decision.unwrap(), "the week before 1 March 2024");
    assert_eq!(
        spectral_recognition::content_keys("during THE iPhone launches"),
        ["THE", "iPhone", "launch"]
    );
    assert!(review(
        "When did we buy an iPhone?",
        "We bought an iphone last week."
    )
    .decision
    .is_err());
}

#[test]
fn broader_review_preserves_precision_and_skips_agreement() {
    let ask = "When did the ferry leave?";
    for (cue, expected) in [
        ("yesterday", "29 February 2024"),
        ("the day before yesterday", "28 February 2024"),
        ("two weeks ago", "16 February 2024"),
        ("tomorrow", "2 March 2024"),
    ] {
        let event = review(ask, &format!("The ferry left {cue}."));
        assert_eq!(event.basis, DateBasis::RelativeDay);
        assert_eq!(event.decision.unwrap(), expected);
    }
    let source = DatedSource {
        text: "The ferry left last month.",
        date: Some(day()),
    };
    let other = day().pred_opt().unwrap();
    assert!(source.period_for_answer(ask, other).is_none());
    let r = source.review_event_date(ask, other).unwrap();
    assert_eq!(r.basis, DateBasis::OtherPeriod);
    assert_eq!(r.decision.unwrap(), "February 2024");
    assert!(DatedSource {
        date: None,
        ..source
    }
    .review_event_date(ask, day())
    .is_none());
    for text in [
        "The ferry left today.",
        "The ferry left the Monday before.",
        "The ferry left last Friday.",
        "The ferry left a month ago.",
        "The ferry left yesterday or last week.",
        "The ferry didn't leave yesterday.",
        "The ferry left yesterday?",
    ] {
        assert!(
            DatedSource { text, ..source }
                .review_event_date(ask, day())
                .is_none(),
            "{text}"
        );
    }
}
