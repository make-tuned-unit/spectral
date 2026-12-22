//! A source that contains every word of the request keeps a place in the
//! delivery (`keep_named_in_view`).
use spectral::{
    Brain, EvidenceSelection, EvidenceTurn, HarmonyConfig,
    MemoryOutcome::{self, Used, Wrong},
    RecognitionContext, TurnRequest,
    Visibility::{self, Private, Team},
};
use tempfile::TempDir;

const LEDGER: &[&str] = &["Opened ledger", "Wrote to staging", "Stopped at row 219"];
const ARCHIVE: &[&str] = &[
    "Opened archive",
    "Connected to storage",
    "Stopped at row 219",
];
const RIGHT: &str = "Export recovery by clearing stale staging locks";
const NAME: &str = "stale staging locks";
const BYTES: usize = 2000;

struct Ask<'a> {
    id: &'a str,
    query: &'a str,
    cues: &'a [&'a str],
    visibility: Visibility,
    room: (usize, usize),
}

const TODAY: Ask<'_> = Ask {
    id: "today",
    query: NAME,
    cues: LEDGER,
    visibility: Team,
    room: (3, BYTES),
};

fn deliver(brain: &Brain, ask: &Ask<'_>, config: HarmonyConfig) -> anyhow::Result<EvidenceTurn> {
    let request = TurnRequest::query(ask.query, ask.visibility)
        .with_observations(ask.cues)
        .with_context(RecognitionContext::empty().with_session(ask.id));
    let plan = brain.prepare_turn(&request);
    let (n, bytes) = ask.room;
    Ok(plan
        .with_situated_harmony(None, config, n, bytes)
        .deliver()?)
}

fn report(
    brain: &Brain,
    id: &str,
    cues: &[&str],
    feedback: &[(&str, MemoryOutcome)],
) -> anyhow::Result<()> {
    let ask = Ask {
        id,
        query: "export recovery notes",
        cues,
        room: (8, BYTES),
        ..TODAY
    };
    let turn = deliver(brain, &ask, HarmonyConfig::full())?;
    brain.record_turn_outcome(&turn.turn.receipt, feedback)?;
    Ok(())
}

fn by_place() -> HarmonyConfig {
    HarmonyConfig {
        judge_by_place: true,
        ..HarmonyConfig::full()
    }
}

fn named(config: HarmonyConfig) -> HarmonyConfig {
    HarmonyConfig {
        keep_named_in_view: true,
        ..config
    }
}

fn order(turn: &EvidenceTurn) -> Vec<&str> {
    turn.turn.hits.iter().map(|hit| hit.key.as_str()).collect()
}

fn kept(turn: &EvidenceTurn) -> Vec<&str> {
    let kept = turn.harmony.iter().filter(|t| t.kept_by_name);
    kept.map(|t| t.key.as_str()).collect()
}

/// `right` holds every word of [NAME], the others none. Three of them were
/// used here by three runs each and fill a delivery of three.
fn crowded(dir: &TempDir) -> anyhow::Result<Brain> {
    let brain = Brain::open(dir.path())?;
    brain.remember("right", RIGHT, Team)?;
    for (i, about) in ["alpha", "bravo", "delta", "gamma", "omega"]
        .iter()
        .enumerate()
    {
        let text = format!("Export recovery notes about {about}");
        brain.remember(&format!("other-{i}"), &text, Team)?;
    }
    for id in ["u1", "u2", "u3"] {
        let used = [("other-0", Used), ("other-1", Used), ("other-2", Used)];
        report(&brain, id, LEDGER, &used)?;
    }
    Ok(brain)
}

#[test]
fn a_named_source_keeps_the_last_place() -> anyhow::Result<()> {
    assert!(!HarmonyConfig::default().keep_named_in_view);
    let dir = TempDir::new()?;
    let brain = crowded(&dir)?;
    for config in [HarmonyConfig::full(), by_place()] {
        let without = deliver(&brain, &TODAY, config.clone())?;
        assert!(!order(&without).contains(&"right") && kept(&without).is_empty());
        let with = deliver(&brain, &TODAY, named(config))?;
        // Nothing else moves and no score changes.
        assert_eq!(with.harmony[..2], without.harmony[..2]);
        assert_eq!((order(&with)[2], kept(&with)), ("right", vec!["right"]));
        let row = &with.harmony[2];
        assert!(row.situation.is_none() && row.final_rank == 2 && row.lexical_rank == Some(0));
        assert!(row.fused_score < with.harmony[1].fused_score);
        let mark = "[kept: contains every word of the request]";
        let text = with.render_evidence_pack(&Default::default());
        let lines: Vec<_> = text.lines().filter(|l| l.contains(mark)).collect();
        assert!(lines.len() == 1 && lines[0].contains(RIGHT), "{text}");
        assert!(!without
            .render_evidence_pack(&Default::default())
            .contains(mark));
    }
    // It is on the receipt. A use, sent twice, counts once.
    let turn = deliver(&brain, &TODAY, named(by_place()))?;
    for _ in 0..2 {
        brain.record_turn_outcome(&turn.turn.receipt, &[("right", Used)])?;
    }
    let all = Ask {
        id: "tomorrow",
        room: (6, BYTES),
        ..TODAY
    };
    let turn = deliver(&brain, &all, named(by_place()))?;
    let row = turn.harmony.iter().find(|t| t.key == "right").unwrap();
    assert_eq!(row.situation.unwrap().used_sessions, 1);
    // With room for it, it is an ordinary delivery.
    assert!(kept(&turn).is_empty());
    Ok(())
}

#[test]
fn one_word_it_does_not_have_and_it_is_not_named() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = crowded(&dir)?;
    let ask = |query| {
        let ask = Ask { query, ..TODAY };
        Ok::<_, anyhow::Error>((
            deliver(&brain, &ask, by_place())?,
            deliver(&brain, &ask, named(by_place()))?,
        ))
    };
    // Words of no record, and a word only other records have.
    for query in [
        "stale staging locks yesterday",
        "stale staging locks alpha",
        "Let me look at the stale staging locks again to be sure",
    ] {
        let (without, with) = ask(query)?;
        assert_eq!(with.harmony, without.harmony, "{query}");
    }
    // Another form of a word, the few words the search ignores and the
    // order do not matter.
    for query in ["what are the locks for staging", "locks, stale", "stale"] {
        assert_eq!(kept(&ask(query)?.1), ["right"], "{query}");
    }
    Ok(())
}

#[test]
fn the_first_place_and_the_byte_budget_are_kept() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = crowded(&dir)?;
    let at = |n, bytes, config| {
        let ask = Ask {
            room: (n, bytes),
            ..TODAY
        };
        deliver(&brain, &ask, config)
    };
    assert_eq!(
        at(1, BYTES, named(by_place()))?.harmony,
        at(1, BYTES, by_place())?.harmony
    );
    let short = "Export recovery notes about alpha".len() + 1;
    let long = RIGHT.len() + 1;
    let room = |bytes| -> anyhow::Result<_> {
        let turn = at(2, bytes, named(by_place()))?;
        assert_eq!(order(&turn).len(), 2);
        Ok(kept(&turn).len())
    };
    assert_eq!((room(short + long - 1)?, room(short + long)?), (0, 1));
    // Bytes and not places cut this one short after two notes. The named one
    // takes the second place, but only if it fits there.
    let tight = |bytes| -> anyhow::Result<_> {
        let without = at(3, bytes, by_place())?;
        assert_eq!((order(&without).len(), kept(&without).len()), (2, 0));
        let turn = at(3, bytes, named(by_place()))?;
        Ok((order(&turn).len(), kept(&turn).len()))
    };
    assert_eq!(tight(short + long - 1)?, (2, 0));
    assert_eq!(tight(short + long)?, (2, 1));
    // With the text match switched off nothing admits it.
    let silent = HarmonyConfig {
        lexical_weight: 0.0,
        ..by_place()
    };
    assert!(!order(&at(9, BYTES, silent.clone())?).contains(&"right"));
    assert!(kept(&at(3, BYTES, named(silent))?).is_empty());
    Ok(())
}

#[test]
fn it_replaces_one_note_only_where_there_is_no_room_for_both() -> anyhow::Result<()> {
    let cost = |turn: &EvidenceTurn| -> usize {
        let texts = turn.turn.hits.iter().map(|hit| hit.content.len() + 1);
        texts.sum()
    };
    let own = RIGHT.len() + 1;
    // As it is, and pushed down by rejections elsewhere.
    for rejected in [false, true] {
        let dir = TempDir::new()?;
        let brain = crowded(&dir)?;
        for id in ["e1", "e2", "e3"].iter().filter(|_| rejected) {
            report(&brain, id, ARCHIVE, &[("right", Wrong)])?;
        }
        let (mut there, mut replaced, mut no_room) = (0, 0, 0);
        for places in 1..=7 {
            for bytes in (30..=270).step_by(10) {
                let ask = Ask {
                    room: (places, bytes),
                    ..TODAY
                };
                let without = deliver(&brain, &ask, by_place())?;
                let with = deliver(&brain, &ask, named(by_place()))?;
                let n = without.harmony.len();
                assert!(with.harmony.len() == n && cost(&with) <= bytes);
                if order(&without).contains(&"right") {
                    assert_eq!(with.harmony, without.harmony);
                    there += 1;
                    continue;
                }
                // Left out only because it does not fit beside the others.
                assert!(n == places || cost(&without) + own > bytes);
                if kept(&with).is_empty() {
                    assert_eq!(with.harmony, without.harmony);
                    let last = without.turn.hits.last().map_or(0, |h| h.content.len() + 1);
                    assert!(n < 2 || cost(&without) - last + own > bytes);
                    no_room += 1;
                } else {
                    assert_eq!(with.harmony[..n - 1], without.harmony[..n - 1]);
                    assert_eq!((n > 1, order(&with)[n - 1]), (true, "right"));
                    replaced += 1;
                }
            }
        }
        assert!(
            there > 0 && replaced > 0 && no_room > 0,
            "{there} {replaced} {no_room}"
        );
    }
    Ok(())
}

#[test]
fn a_rejection_that_stands_ends_it() -> anyhow::Result<()> {
    let state = |reports: &[(&str, &[&str], MemoryOutcome)], config| -> anyhow::Result<usize> {
        let dir = TempDir::new()?;
        let brain = crowded(&dir)?;
        for (id, cues, outcome) in reports {
            report(&brain, id, cues, &[("right", *outcome)])?;
        }
        Ok(kept(&deliver(&brain, &TODAY, named(config))?).len())
    };
    let (here, there) = (LEDGER, ARCHIVE);
    // Rejected here: gone, unless it is the only one since a clean use here.
    assert_eq!(state(&[("a", here, Wrong)], by_place())?, 0);
    let once = [("a", here, Used), ("b", here, Wrong)];
    assert_eq!(state(&once, by_place())?, 1);
    let twice = [("a", here, Used), ("b", here, Wrong), ("c", here, Wrong)];
    assert_eq!(state(&twice, by_place())?, 0);
    // A use elsewhere is not a use here, and answers nothing here.
    let elsewhere = [("a", there, Used), ("b", here, Wrong)];
    assert_eq!(state(&elsewhere, by_place())?, 0);
    let cleared = [("a", here, Wrong), ("b", there, Used)];
    assert_eq!(state(&cleared, by_place())?, 0);
    // Rejected only elsewhere, however often: still here by name.
    let far = [("a", there, Wrong), ("b", there, Wrong)];
    assert_eq!(state(&far, by_place())?, 1);
    // Two rejections, both answered by the latest use here.
    let answered = [("a", here, Wrong), ("b", here, Wrong), ("c", here, Used)];
    assert_eq!(state(&answered, by_place())?, 1);
    // By default every rejection counts everywhere.
    for reports in [&once[..], &far[..], &answered[..]] {
        assert_eq!(state(reports, HarmonyConfig::full())?, 0);
    }
    Ok(())
}

#[test]
fn a_second_chance_stays_last() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    brain.remember("right", RIGHT, Team)?;
    for i in 0..5 {
        let text = format!("Export recovery notes about stale staging number {i}");
        brain.remember(&format!("other-{i}"), &text, Team)?;
    }
    // One supported source, one with a single rejection since its uses here,
    // and the named one demoted by rejections elsewhere.
    for id in ["u1", "u2", "u3"] {
        report(&brain, id, LEDGER, &[("other-0", Used), ("other-1", Used)])?;
    }
    report(&brain, "w1", LEDGER, &[("other-1", Wrong)])?;
    for id in ["e1", "e2", "e3", "e4", "e5", "e6"] {
        report(&brain, id, ARCHIVE, &[("right", Wrong)])?;
    }
    let both = HarmonyConfig {
        keep_suspended_in_view: true,
        ..named(by_place())
    };
    let suspended = |turn: &EvidenceTurn| -> Vec<String> {
        let kept =
            |t: &&spectral::HarmonyMatch| t.withheld.as_ref().is_some_and(|w| w.kept_in_view);
        let rows = turn.harmony.iter().filter(kept);
        rows.map(|t| t.key.clone()).collect()
    };
    let turn = deliver(&brain, &TODAY, both.clone())?;
    assert_eq!(order(&turn), ["other-0", "right", "other-1"]);
    assert_eq!(
        (kept(&turn), suspended(&turn)),
        (vec!["right"], vec!["other-1".to_string()])
    );
    // With one place behind the first, the request comes before the chance.
    let two = Ask {
        room: (2, BYTES),
        ..TODAY
    };
    let turn = deliver(&brain, &two, both)?;
    assert_eq!(order(&turn), ["other-0", "right"]);
    assert!(kept(&turn) == ["right"] && suspended(&turn).is_empty());
    Ok(())
}

#[test]
fn a_copy_of_a_delivered_message_is_not_kept() -> anyhow::Result<()> {
    // The direct search puts one of two equal messages first. If the other
    // one is delivered for its uses here, the text is already there.
    let cases = [EvidenceSelection::All, EvidenceSelection::UserMessages]
        .into_iter()
        .flat_map(|selection| ["copy-a", "copy-b"].map(|used| (selection, used)));
    for (selection, used) in cases {
        let dir = TempDir::new()?;
        let brain = Brain::open(dir.path())?;
        for key in ["copy-a", "copy-b"] {
            brain.remember(key, &format!("User: {RIGHT}"), Team)?;
        }
        for i in 0..4 {
            let text = format!("User: Export recovery notes about item {i}");
            brain.remember(&format!("other-{i}"), &text, Team)?;
        }
        for id in ["u1", "u2", "u3"] {
            let feedback = [(used, Used), ("other-0", Used), ("other-1", Used)];
            report(&brain, id, LEDGER, &feedback)?;
        }
        let config = HarmonyConfig {
            selection,
            ..by_place()
        };
        let turn = deliver(&brain, &TODAY, named(config.clone()))?;
        assert_eq!(turn.harmony, deliver(&brain, &TODAY, config)?.harmony);
        let found = order(&turn).join(" ");
        assert!(
            found.matches("copy").count() == 1 && found.contains(used),
            "{found}"
        );
        assert!(kept(&turn).is_empty());
    }
    Ok(())
}

#[test]
fn an_edit_a_deletion_or_a_missing_clearance_ends_it() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = crowded(&dir)?;
    let now = |visibility| -> anyhow::Result<Vec<String>> {
        let ask = Ask {
            visibility,
            ..TODAY
        };
        let turn = deliver(&brain, &ask, named(by_place()))?;
        Ok(kept(&turn).into_iter().map(str::to_owned).collect())
    };
    // A private source is named only for the reader who may see it.
    brain.remember("mine", "Stale staging locks", Private)?;
    assert_eq!(
        (now(Team)?, now(Private)?),
        (vec!["right".into()], vec!["mine".to_string()])
    );
    brain.forget("mine")?;
    assert_eq!(now(Private)?, ["right"]);
    brain.remember("right", "Export recovery, rewritten", Team)?;
    assert!(now(Team)?.is_empty());
    brain.remember("right", RIGHT, Team)?;
    assert_eq!(now(Team)?, ["right"]);
    brain.forget("right")?;
    assert!(now(Team)?.is_empty());
    Ok(())
}

#[test]
fn reranking_by_the_ledger_moves_it_and_its_reason_together() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = crowded(&dir)?;
    let read = |reranked: bool| -> anyhow::Result<EvidenceTurn> {
        let request = TurnRequest::query(NAME, Team)
            .with_observations(LEDGER)
            .with_context(RecognitionContext::empty().with_session("today"));
        let plan = brain.prepare_turn(&request);
        let mut plan = plan.with_situated_harmony(None, named(by_place()), 3, BYTES);
        if reranked {
            plan = plan.with_ledger_outcomes();
        }
        Ok(plan.deliver()?)
    };
    // Packing keeps it last. The rerank then lifts a source for its uses
    // elsewhere and does not know the rule, so it can reach the first place.
    for (uses, place) in [(0, 2), (1, 1), (2, 1), (3, 1), (4, 0)] {
        if uses > 0 {
            report(&brain, &format!("e{uses}"), ARCHIVE, &[("right", Used)])?;
        }
        let (plain, reranked) = (read(false)?, read(true)?);
        assert_eq!((order(&plain)[2], kept(&plain)), ("right", vec!["right"]));
        assert_eq!(
            (order(&reranked)[place], kept(&reranked)),
            ("right", vec!["right"])
        );
        // The same sources, each beside its own trace, and one marked line.
        // Scores may differ: the rerank applies the trust, so packing does not.
        let keys = |turn: &EvidenceTurn| -> std::collections::BTreeSet<String> {
            turn.turn.hits.iter().map(|hit| hit.key.clone()).collect()
        };
        assert_eq!(keys(&reranked), keys(&plain));
        for (at, row) in reranked.harmony.iter().enumerate() {
            let hit = &reranked.turn.hits[at];
            assert_eq!((&row.key, row.final_rank), (&hit.key, at));
        }
        let text = reranked.render_evidence_pack(&Default::default());
        let marked: Vec<_> = text.lines().filter(|l| l.contains("[kept:")).collect();
        assert!(marked.len() == 1 && marked[0].contains(RIGHT), "{text}");
    }
    Ok(())
}
