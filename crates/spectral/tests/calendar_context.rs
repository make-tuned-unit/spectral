//! Test the public citation path with a real delivery ledger.
use spectral::{
    calendar::{hints, render},
    Brain,
    CalendarMode::{Recorded, WithHints},
    DatedSource,
    MemoryOutcome::Used,
    RememberOpts, TurnRequest,
    Visibility::{Private, Public},
};

fn save(brain: &Brain, key: &str, text: &str, at: &str) -> anyhow::Result<()> {
    brain.remember_with(
        key,
        text,
        RememberOpts {
            visibility: Public,
            created_at: Some(at.parse()?),
            ..Default::default()
        },
    )?;
    Ok(())
}

#[test]
fn dates_stay_local_to_the_statement_and_preserve_precision() {
    let day = "2024-03-01".parse().unwrap();
    let text = "Yesterday! Yesterday! Last month, last year. Last Friday, last weekend.";
    assert_eq!(
        hints(text, day),
        [
            "yesterday = 29 February 2024",
            "last month = February 2024",
            "last year = 2023"
        ]
    );
    assert!(hints("Last week or a few days ago", day).is_empty());
    let rows = [
        DatedSource {
            date: Some(day),
            text: "Yesterday\nwas quiet.",
        },
        DatedSource {
            date: Some("2024-01-01".parse().unwrap()),
            text: "Yesterday we moved.",
        },
        DatedSource {
            date: None,
            text: "Yesterday",
        },
    ];
    let block = render(&rows, true);
    assert_eq!(block.lines().count(), 3);
    assert!(block.contains("yesterday = 29 February 2024"));
    assert!(block.contains("yesterday = 31 December 2023"));
    assert!(block.ends_with("[3] undated | Yesterday"));
    assert!(!render(&rows, false).contains("Calendar"));
}

#[test]
fn revised_source_uses_its_own_date_and_the_receipt_survives_restart() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let receipt = {
        let mut brain = Brain::open(dir.path())?;
        brain.set_async_turn_delivery(true);
        save(
            &brain,
            "status",
            "Cobalt arrival scheduled",
            "2023-01-05T10:00:00Z",
        )?;
        save(
            &brain,
            "status",
            "Cobalt arrival was yesterday",
            "2024-03-01T10:00:00Z",
        )?;
        let mut turn = brain.turn(&TurnRequest::query("Cobalt arrival", Public))?;
        turn.hits[0].content = "edited in transit".into();
        let context = brain.cited_context(&turn.receipt, Public, 6, WithHints)?;
        assert_eq!(context.text(),"[1] 1 March 2024 | Cobalt arrival was yesterday [Calendar: yesterday = 29 February 2024]");
        assert_eq!(brain.count_retrieval_events()?, 0);
        turn.receipt
    };
    let brain = Brain::open(dir.path())?;
    let context = brain.cited_context(&receipt, Public, 1, Recorded)?;
    assert_eq!(
        context.text(),
        "[1] 1 March 2024 | Cobalt arrival was yesterday"
    );
    assert!(context.source(0).is_none() && context.source(2).is_none());
    assert_eq!(context.feedback_key(1), Some("status"));
    assert_eq!(context.via(1), None);
    let key = &context.source(1).unwrap().key;
    assert_eq!(key, "status");
    assert_eq!(brain.count_retrieval_events()?, 0);
    for _ in 0..2 {
        brain.record_turn_outcome(&receipt, &[(key, Used)])?;
    }
    assert_eq!(brain.count_retrieval_events()?, 1);
    Ok(())
}

#[test]
fn dialogue_citations_follow_each_speakers_clock_and_the_requested_budget() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    for (key, text, at) in [
        ("before", "I left yesterday.", "2024-02-29T23:59:00Z"),
        (
            "anchor",
            "Cobalt dock opened today.",
            "2024-03-01T00:01:00Z",
        ),
        ("after", "It was busy yesterday.", "2024-03-02T08:30:00Z"),
    ] {
        brain.remember_with(
            key,
            text,
            RememberOpts {
                episode_id: Some("dock".into()),
                visibility: Public,
                created_at: Some(at.parse()?),
                ..Default::default()
            },
        )?;
    }
    let request = TurnRequest::query("Cobalt dock", Public);
    let plan = || brain.prepare_turn(&request).with_reviews(&[], 1);
    let (delivery, context) = plan().deliver_cited_dialogue(3, 500, WithHints)?;
    assert_eq!(delivery.turn.receipt.delivered.len(), 1);
    assert_eq!(
        context.text(),
        concat!(
            "[1] 1 March 2024 | Cobalt dock opened today. [Calendar: today = 1 March 2024]\n",
            "[2] 29 February 2024 | I left yesterday. [Calendar: yesterday = 28 February 2024]\n",
            "[3] 2 March 2024 | It was busy yesterday. [Calendar: yesterday = 1 March 2024]"
        )
    );
    for n in [0, 4, usize::MAX] {
        assert!(context.source(n).is_none());
        assert!(context.feedback_key(n).is_none());
        assert!(context.via(n).is_none());
    }
    assert_eq!(context.feedback_key(1), Some("anchor"));
    for n in [2, 3] {
        assert_eq!(context.via(n), Some(delivery.turn.hits[0].id.as_str()));
        assert_eq!(context.feedback_key(n), None);
    }
    let (_, only) =
        plan().deliver_cited_dialogue(3, "Cobalt dock opened today.\n".len(), Recorded)?;
    assert_eq!(only.text(), "[1] 1 March 2024 | Cobalt dock opened today.");
    let (_, zero) = plan().deliver_cited_dialogue(0, 500, WithHints)?;
    assert_eq!(zero.text(), "");
    assert_eq!(brain.count_retrieval_events()?, 0);
    Ok(())
}

#[test]
fn missing_or_hidden_sources_never_shift_another_citation() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    for name in ["alpha", "beta", "gamma"] {
        brain.remember(name, &format!("Cobalt arrival today {name}"), Public)?;
    }
    let read = || {
        brain
            .prepare_turn(&TurnRequest::query("Cobalt arrival", Public))
            .with_reviews(&[], 3)
            .deliver()
            .map(|e| e.turn.receipt)
    };
    let receipt = read()?;
    assert_eq!(receipt.delivered.len(), 3);
    let prefix = brain.cited_context(&receipt, Public, 2, WithHints)?;
    assert!(prefix.source(3).is_none());
    let mut forged = receipt.clone();
    forged.delivered.swap(0, 1);
    assert!(brain.cited_context(&forged, Public, 2, Recorded).is_err());
    let private = brain.turn(&TurnRequest::query("Cobalt arrival", Private))?;
    assert!(brain
        .cited_context(&private.receipt, Public, 1, WithHints)
        .is_err());
    let voided = read()?;
    brain.void_turn(&voided)?;
    assert!(brain.cited_context(&voided, Public, 2, Recorded).is_err());
    brain.remember(&receipt.delivered[1].key, "Cobalt arrival changed", Public)?;
    assert!(brain.cited_context(&receipt, Public, 3, Recorded).is_err());
    assert!(brain.cited_context(&receipt, Public, 1, Recorded).is_ok());
    brain.forget(&receipt.delivered[0].key)?;
    assert!(brain.cited_context(&receipt, Public, 1, Recorded).is_err());
    assert_eq!(brain.count_retrieval_events()?, 0);
    Ok(())
}
