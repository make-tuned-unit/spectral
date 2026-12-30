//! With `judge_by_place` a rejection holds where the run was served the
//! source, until the source is used there again. Off by default.
use spectral::{
    Brain, EvidenceTurn, HarmonyConfig,
    MemoryOutcome::{self, Ignored, Used, Wrong},
    RecognitionContext, RenderOptions, SituationBasis, SituationSupport, TurnReceipt, TurnRequest,
    Visibility::{self, Private, Team},
};
use tempfile::TempDir;

const LEDGER: &[&str] = &[
    "Opened monthly ledger",
    "Wrote to staging",
    "Export stopped at row 219",
];
const ARCHIVE: &[&str] = &[
    "Opened annual archive",
    "Connected to remote storage",
    "Export stopped at row 219",
];
// The same run as LEDGER with another row number, and LEDGER one step later.
const LEDGER_AGAIN: &[&str] = &[
    "Opened monthly ledger",
    "Wrote to staging",
    "Export stopped at row 220",
];
const LEDGER_LATER: &[&str] = &[
    "Opened monthly ledger",
    "Wrote to staging",
    "Export stopped at row 219",
    "Retried the export",
];
const QUERY: &str = "export recovery notes";

fn session(id: &str) -> RecognitionContext {
    match id {
        "" => RecognitionContext::empty(),
        id => RecognitionContext::empty().with_session(id),
    }
}

/// Serve three sources to a run and report nothing yet.
fn serve_as(brain: &Brain, id: &str, cues: &[&str], v: Visibility) -> anyhow::Result<TurnReceipt> {
    let request = TurnRequest::query(QUERY, v)
        .with_observations(cues)
        .with_context(session(id));
    let turn = brain.turn_in_situation(&request)?;
    assert_eq!(turn.hits.len(), 3, "every source is served");
    Ok(turn.receipt)
}

fn serve(brain: &Brain, id: &str, cues: &[&str]) -> anyhow::Result<TurnReceipt> {
    serve_as(brain, id, cues, Team)
}

fn report(
    brain: &Brain,
    id: &str,
    cues: &[&str],
    feedback: &[(&str, MemoryOutcome)],
) -> anyhow::Result<TurnReceipt> {
    let receipt = serve(brain, id, cues)?;
    brain.record_turn_outcome(&receipt, feedback)?;
    Ok(receipt)
}

fn sources(dir: &TempDir) -> anyhow::Result<Brain> {
    let brain = Brain::open(dir.path())?;
    for (key, text) in [
        (
            "staging",
            "Export recovery notes for clearing stale staging locks",
        ),
        (
            "storage",
            "Export recovery notes for refreshing remote storage credentials",
        ),
        (
            "legacy",
            "Export recovery notes for the retired migration service",
        ),
    ] {
        brain.remember(key, text, Team)?;
    }
    Ok(brain)
}

/// `staging` was used twice under LEDGER and twice under ARCHIVE.
fn used_in_both(dir: &TempDir) -> anyhow::Result<Brain> {
    let brain = sources(dir)?;
    for (id, cues) in [("a", LEDGER), ("b", LEDGER), ("c", ARCHIVE), ("d", ARCHIVE)] {
        report(&brain, id, cues, &[("staging", Used)])?;
    }
    Ok(brain)
}

fn read_as(
    brain: &Brain,
    cues: &[&str],
    config: HarmonyConfig,
    visibility: Visibility,
) -> anyhow::Result<EvidenceTurn> {
    let request = TurnRequest::query(QUERY, visibility)
        .with_observations(cues)
        .with_context(session("today"));
    let plan = brain.prepare_turn(&request);
    Ok(plan
        .with_situated_harmony(None, config, 3, 2000)
        .deliver()?)
}

fn read(brain: &Brain, cues: &[&str], config: HarmonyConfig) -> anyhow::Result<EvidenceTurn> {
    read_as(brain, cues, config, Team)
}

fn trace<'a>(turn: &'a EvidenceTurn, key: &str) -> &'a spectral::HarmonyMatch {
    let found = turn.harmony.iter().find(|trace| trace.key == key);
    found.unwrap_or_else(|| panic!("{key} was not delivered"))
}

fn by_place() -> HarmonyConfig {
    HarmonyConfig {
        judge_by_place: true,
        ..HarmonyConfig::full()
    }
}

fn in_view() -> HarmonyConfig {
    HarmonyConfig {
        keep_suspended_in_view: true,
        ..by_place()
    }
}

/// Uses, rejecting runs elsewhere, rejecting runs here.
fn counts(
    brain: &Brain,
    cues: &[&str],
    config: HarmonyConfig,
) -> anyhow::Result<Option<(usize, usize, usize)>> {
    let turn = read(brain, cues, config)?;
    let of = |p: SituationSupport| (p.used_sessions, p.disputed_elsewhere, p.disputed_here);
    Ok(trace(&turn, "staging").situation.map(of))
}

const VETO: Option<(usize, usize, usize)> = None;

/// What the design rests on: the delivery that supplied the source is never
/// committed when the failure is reported on a later one.
#[test]
fn a_delivery_without_a_report_stays_open_with_its_links() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = sources(&dir)?;
    let first = serve(&brain, "mar", LEDGER)?;
    report(&brain, "mar", LEDGER_LATER, &[("staging", Wrong)])?;
    let other = report(&brain, "apr", LEDGER, &[("storage", Ignored)])?;
    drop(brain);
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    let state = |receipt: &TurnReceipt| {
        db.query_row(
            "SELECT MAX(e.committed_at IS NOT NULL), COUNT(*), COUNT(t.situation_hash),
                    COUNT(t.template_hash)
             FROM turn_events e JOIN turn_members t USING(occurrence_id)
             WHERE e.occurrence_id=?1",
            [&receipt.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
    };
    assert_eq!(state(&first)?, (0, 3, 3, 3));
    // A commit keeps the link of the reported row alone.
    assert_eq!(state(&other)?, (1, 3, 1, 1));
    Ok(())
}

#[test]
fn a_failure_reported_one_step_later_holds_where_the_source_was_served() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = used_in_both(&dir)?;
    serve(&brain, "mar", LEDGER)?;
    report(&brain, "mar", LEDGER_LATER, &[("staging", Wrong)])?;
    // The default forgets both records.
    assert_eq!(counts(&brain, LEDGER, HarmonyConfig::full())?, VETO);
    assert_eq!(counts(&brain, ARCHIVE, HarmonyConfig::full())?, VETO);
    // Placed where the run met it: vetoed here, kept there.
    assert_eq!(counts(&brain, LEDGER, by_place())?, VETO);
    assert_eq!(counts(&brain, LEDGER_AGAIN, by_place())?, VETO);
    assert_eq!(counts(&brain, ARCHIVE, by_place())?, Some((2, 1, 0)));
    Ok(())
}

#[test]
fn a_partial_report_still_places_the_delivery() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = used_in_both(&dir)?;
    // The commit clears the link of `staging`. `storage` keeps its own.
    report(&brain, "mar", LEDGER, &[("storage", Ignored)])?;
    report(&brain, "mar", LEDGER_LATER, &[("staging", Wrong)])?;
    assert_eq!(counts(&brain, LEDGER, by_place())?, VETO);
    assert_eq!(counts(&brain, ARCHIVE, by_place())?, Some((2, 1, 0)));
    Ok(())
}

/// Missing evidence keeps the default veto, in every window.
#[test]
fn a_run_that_cannot_be_placed_keeps_the_default_veto() -> anyhow::Result<()> {
    type Step = fn(&Brain) -> anyhow::Result<()>;
    let cases: [(&str, Step); 5] = [
        ("an ordinary turn without observations", |brain| {
            let request = TurnRequest::query(QUERY, Team).with_context(session("mar"));
            assert_eq!(brain.turn(&request)?.hits.len(), 3);
            report(brain, "mar", LEDGER_LATER, &[("staging", Wrong)])?;
            Ok(())
        }),
        ("a voided delivery", |brain| {
            let receipt = serve(brain, "mar", LEDGER)?;
            assert!(brain.void_turn(&receipt)?);
            report(brain, "mar", LEDGER_LATER, &[("staging", Wrong)])?;
            Ok(())
        }),
        ("a delivery closed without any report", |brain| {
            report(brain, "mar", LEDGER, &[])?;
            report(brain, "mar", LEDGER_LATER, &[("staging", Wrong)])?;
            Ok(())
        }),
        ("a link the owner removed", |brain| {
            serve(brain, "mar", LEDGER_AGAIN)?;
            report(brain, "mar", LEDGER_LATER, &[("staging", Wrong)])?;
            assert!(brain.unlink_situation(LEDGER_AGAIN)? > 0);
            Ok(())
        }),
        // Situated turns require an ID, so only an ordinary turn can lack one.
        ("a run without an ID", |brain| {
            assert!(serve(brain, "", LEDGER_LATER).is_err());
            let turn = brain.turn(&TurnRequest::query(QUERY, Team))?;
            brain.record_turn_outcome(&turn.receipt, &[("staging", Wrong)])?;
            Ok(())
        }),
    ];
    for (case, step) in cases {
        let dir = TempDir::new()?;
        let brain = used_in_both(&dir)?;
        assert_eq!(
            counts(&brain, LEDGER, by_place())?,
            Some((2, 0, 0)),
            "{case}"
        );
        step(&brain)?;
        for cues in [LEDGER, ARCHIVE] {
            let default = read(&brain, cues, HarmonyConfig::full())?;
            let mut placed = read(&brain, cues, by_place())?.harmony;
            assert!(trace(&default, "staging").situation.is_none(), "{case}");
            for row in &mut placed {
                assert_eq!(
                    row.withheld.take().is_some(),
                    row.key == "staging",
                    "{case}"
                );
            }
            assert_eq!(placed, default.harmony, "{case}");
        }
    }
    Ok(())
}

/// The departure from the present contract stays narrow: a serving alone
/// never weighs for or against a source.
#[test]
fn servings_by_runs_that_reject_nothing_change_no_ranking() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = used_in_both(&dir)?;
    report(
        &brain,
        "mar",
        ARCHIVE,
        &[("staging", Wrong), ("legacy", Wrong)],
    )?;
    report(&brain, "apr", ARCHIVE, &[("legacy", Used)])?;
    let windows = [LEDGER, ARCHIVE, LEDGER_AGAIN, LEDGER_LATER];
    let configs = [HarmonyConfig::full(), by_place(), in_view()];
    let everything = || -> anyhow::Result<Vec<_>> {
        let mut out = Vec::new();
        for cues in windows {
            for config in &configs {
                out.push(read(&brain, cues, config.clone())?.harmony);
            }
        }
        Ok(out)
    };
    let before = everything()?;
    for i in 0..5 {
        for cues in windows {
            serve(&brain, &format!("idle-{i}"), cues)?;
        }
        brain.turn(&TurnRequest::query(QUERY, Team).with_context(session("idle")))?;
        let voided = serve(&brain, &format!("gone-{i}"), LEDGER)?;
        brain.void_turn(&voided)?;
    }
    assert_eq!(everything()?, before);
    Ok(())
}

#[test]
fn a_withheld_support_names_the_report_that_withheld_it() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = used_in_both(&dir)?;
    report(&brain, "feb", ARCHIVE, &[("staging", Wrong)])?;
    serve(&brain, "mar", LEDGER)?;
    let wrong = report(&brain, "mar", LEDGER_LATER, &[("staging", Wrong)])?;
    let turn = read(&brain, LEDGER, by_place())?;
    // The reports of this window alone show no rejection.
    let row = turn
        .prior_outcomes
        .iter()
        .find(|r| r.memory.key == "staging");
    assert_eq!(
        row.map(|r| (r.used_sessions, r.wrong_sessions)),
        Some((2, 0))
    );
    let kept = trace(&turn, "staging").withheld.as_ref().unwrap();
    assert_eq!((kept.basis, kept.used_sessions), (SituationBasis::Exact, 2));
    assert_eq!((kept.rejected_here, kept.rejected_elsewhere), (1, 1));
    assert_eq!(kept.witness.as_deref(), Some(wrong.id.as_str()));
    let text = turn.render_evidence_pack(&Default::default());
    assert!(
        text.contains("- [exact] `staging`: RepeatedUse (used=2, wrong=0, mixed=0, ignored=0); earlier uses not counted: rejected by 1 sessions that may have met it here, 1 elsewhere"),
        "{text}"
    );
    // By default nothing is claimed about a place.
    let default = read(&brain, LEDGER, HarmonyConfig::full())?;
    assert!(default.harmony.iter().all(|t| t.withheld.is_none()));
    let text = default.render_evidence_pack(&Default::default());
    assert!(!text.contains("not counted"), "{text}");
    // Once it is used here again, the pack shows both sides.
    report(&brain, "apr", LEDGER, &[("staging", Used)])?;
    let turn = read(&brain, LEDGER, by_place())?;
    let text = turn.render_evidence_pack(&RenderOptions::published());
    assert!(
        text.contains("rejected here in 1 sessions before the latest use"),
        "{text}"
    );
    Ok(())
}

#[test]
fn a_reader_is_not_told_of_a_serving_outside_their_clearance() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = used_in_both(&dir)?;
    // The team sees a run that rejected it under ARCHIVE. Only a private
    // reader sees that the same run was also served it here.
    serve_as(&brain, "mar", LEDGER, Private)?;
    report(&brain, "mar", ARCHIVE, &[("staging", Wrong)])?;
    assert_eq!(counts(&brain, LEDGER, by_place())?, Some((2, 1, 0)));
    let owner = read_as(&brain, LEDGER, by_place(), Private)?;
    assert!(trace(&owner, "staging").situation.is_none());
    Ok(())
}

/// Another source may place a delivery only for a reader who may see it.
/// For anyone else the store must answer as if that source did not exist.
#[test]
fn a_source_outside_a_readers_clearance_places_no_delivery_for_them() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = used_in_both(&dir)?;
    report(&brain, "mar", LEDGER, &[("storage", Ignored)])?;
    report(&brain, "mar", LEDGER_LATER, &[("staging", Wrong)])?;
    assert_eq!(counts(&brain, ARCHIVE, by_place())?, Some((2, 1, 0)));
    let relabel = |to: &str| -> anyhow::Result<()> {
        let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
        let sql = "UPDATE memories SET visibility=?1 WHERE key='storage'";
        assert_eq!(db.execute(sql, [to])?, 1);
        Ok(())
    };
    relabel("private")?;
    assert_eq!(counts(&brain, ARCHIVE, by_place())?, VETO);
    let owner = read_as(&brain, ARCHIVE, by_place(), Private)?;
    assert!(trace(&owner, "staging").situation.is_some());
    relabel("team")?;
    brain.forget("storage")?;
    let gone = read(&brain, ARCHIVE, by_place())?;
    assert!(trace(&gone, "staging").situation.is_none());
    Ok(())
}

#[test]
fn a_rejection_here_stands_until_the_source_is_used_here_again() -> anyhow::Result<()> {
    for reported_under in [LEDGER, LEDGER_AGAIN, LEDGER_LATER] {
        let dir = TempDir::new()?;
        let brain = used_in_both(&dir)?;
        let reject = |id: &str| -> anyhow::Result<()> {
            serve(&brain, id, LEDGER)?;
            report(&brain, id, reported_under, &[("staging", Wrong)])?;
            Ok(())
        };
        reject("mar")?;
        // The correction acts at once.
        assert_eq!(counts(&brain, LEDGER, by_place())?, VETO);
        // A use elsewhere restores nothing here.
        report(&brain, "apr", ARCHIVE, &[("staging", Used)])?;
        assert_eq!(counts(&brain, LEDGER, by_place())?, VETO);
        report(&brain, "may", LEDGER, &[("staging", Used)])?;
        assert_eq!(counts(&brain, LEDGER, by_place())?, Some((3, 0, 1)));
        // Neither a rejection elsewhere suspends it again, nor its count.
        report(&brain, "jun", ARCHIVE, &[("staging", Wrong)])?;
        assert_eq!(counts(&brain, LEDGER, by_place())?, Some((3, 1, 1)));
        reject("jul")?;
        assert_eq!(counts(&brain, LEDGER, by_place())?, VETO);
    }
    Ok(())
}

/// Every rejecting run stays in the denominator, here and elsewhere alike.
#[test]
fn each_rejection_keeps_weakening_the_support() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = used_in_both(&dir)?;
    // The stronger of match and support counts in full, the weaker by a
    // quarter. Undo that to read the support itself.
    let score = || -> anyhow::Result<f64> {
        let turn = read(&brain, LEDGER, by_place())?;
        let row = trace(&turn, "staging");
        let added = row.situation.unwrap().contribution;
        let own = row.fused_score - added;
        Ok(if added > 0.25 * own {
            added + 0.75 * own
        } else {
            4.0 * added
        })
    };
    report(&brain, "mar", LEDGER, &[("staging", Wrong)])?;
    report(&brain, "apr", LEDGER, &[("staging", Used)])?;
    // Three uses: 3/(1+3+1), then 3/(1+3+2) and 3/(1+3+3).
    let first = score()?;
    report(&brain, "may", ARCHIVE, &[("staging", Wrong)])?;
    assert!((score()? / first - 5.0 / 6.0).abs() < 1e-9);
    report(&brain, "jun", ARCHIVE, &[("staging", Wrong)])?;
    assert!((score()? / first - 5.0 / 7.0).abs() < 1e-9);
    // One more rejection and one more use here: 4/(1+4+4).
    report(&brain, "jul", LEDGER, &[("staging", Wrong)])?;
    report(&brain, "aug", LEDGER, &[("staging", Used)])?;
    assert!((score()? / first - (4.0 / 9.0) / (3.0 / 5.0)).abs() < 1e-9);
    Ok(())
}

#[test]
fn a_run_that_also_rejects_the_source_restores_nothing() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = used_in_both(&dir)?;
    report(&brain, "mar", LEDGER, &[("staging", Wrong)])?;
    report(&brain, "apr", ARCHIVE, &[("staging", Wrong)])?;
    report(&brain, "apr", LEDGER, &[("staging", Used)])?;
    assert_eq!(counts(&brain, LEDGER, by_place())?, VETO);
    // The live run cannot restore a source for itself either.
    report(&brain, "today", LEDGER, &[("staging", Used)])?;
    assert_eq!(counts(&brain, LEDGER, by_place())?, VETO);
    report(&brain, "may", LEDGER, &[("staging", Used)])?;
    // "apr" counts once, as a rejecting run that was here.
    assert_eq!(counts(&brain, LEDGER, by_place())?, Some((3, 0, 2)));
    Ok(())
}

#[test]
fn support_from_a_template_follows_the_same_rule() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = sources(&dir)?;
    let window = |row: usize| {
        let last = format!("Export stopped at row {row}");
        [
            "Opened monthly ledger".to_owned(),
            "Wrote to staging".to_owned(),
            last,
        ]
    };
    let send = |id: &str, row: usize, outcome| -> anyhow::Result<()> {
        let window = window(row);
        let cues: Vec<&str> = window.iter().map(String::as_str).collect();
        report(&brain, id, &cues, &[("staging", outcome)])?;
        Ok(())
    };
    let live = window(9);
    let live: Vec<&str> = live.iter().map(String::as_str).collect();
    send("jan", 1, Used)?;
    send("feb", 2, Used)?;
    report(&brain, "mar", ARCHIVE, &[("staging", Wrong)])?;
    let basis = |turn: &EvidenceTurn| trace(turn, "staging").situation.map(|p| p.basis);
    let turn = read(&brain, &live, by_place())?;
    assert_eq!(basis(&turn), Some(SituationBasis::Template));
    send("apr", 3, Wrong)?;
    assert_eq!(counts(&brain, &live, by_place())?, VETO);
    send("may", 4, Used)?;
    assert_eq!(counts(&brain, &live, by_place())?, Some((3, 1, 1)));
    Ok(())
}

#[test]
fn trust_counts_the_rejections_since_the_newest_clean_use() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = sources(&dir)?;
    // Only the text match and the ledger's demotion of it.
    let own = |placed: bool| -> anyhow::Result<f64> {
        let config = HarmonyConfig {
            enable_ledger_veto: true,
            judge_by_place: placed,
            ..HarmonyConfig::lexical_only()
        };
        // Measure trust alone. Otherwise the first rejection now also
        // changes which notes can lend a lexical match to a neighbor.
        let request = TurnRequest::query(QUERY, Team)
            .with_observations(ARCHIVE)
            .with_context(session("today"));
        let turn = brain
            .prepare_turn(&request)
            .with_situated_harmony(None, config, 3, 2000)
            .with_isolate_notes(true)
            .deliver()?;
        assert!(trace(&turn, "staging").situation.is_none());
        Ok(trace(&turn, "staging").fused_score)
    };
    let clean = own(true)?;
    let step = |id: &str, outcome, trusted: f64, default: f64| -> anyhow::Result<()> {
        report(&brain, id, LEDGER, &[("staging", outcome)])?;
        assert!((own(true)? / clean - trusted).abs() < 1e-9, "{id}");
        assert!((own(false)? / clean - default).abs() < 1e-9, "{id}");
        Ok(())
    };
    step("jan", Wrong, 1.0 / 1.55, 1.0 / 1.55)?;
    step("feb", Wrong, 1.0 / 2.1, 1.0 / 2.1)?;
    // No demotion is left, and no bonus is earned.
    step("mar", Used, 1.0, 1.0 / 2.1)?;
    step("apr", Used, 1.0, 1.0 / 2.1)?;
    // The next rejection counts as the first one did.
    step("may", Wrong, 1.0 / 1.55, 1.0 / 2.65)?;
    // A run that rejects and uses it is not a clean use.
    step("may", Used, 0.65, 1.0 / 2.1)?;
    Ok(())
}

#[test]
fn a_restored_source_stays_vetoed_and_gets_no_other_lift() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = used_in_both(&dir)?;
    report(&brain, "mar", LEDGER, &[("staging", Wrong)])?;
    report(&brain, "apr", LEDGER, &[("staging", Used)])?;
    let default = read(&brain, LEDGER, HarmonyConfig::full())?;
    let restored = read(&brain, LEDGER, by_place())?;
    let vetoed = |turn: &EvidenceTurn| turn.harmony_telemetry.as_ref().unwrap().ledger_vetoed;
    assert_eq!((vetoed(&default), vetoed(&restored)), (1, 1));
    for before in &default.harmony {
        let after = trace(&restored, &before.key);
        let mut expected = before.clone();
        expected.final_rank = after.final_rank;
        if before.key == "staging" {
            assert!(before.situation.is_none() && after.situation.is_some());
            expected.situation = after.situation;
            expected.fused_score = after.fused_score;
        }
        assert_eq!(after, &expected);
    }
    Ok(())
}

#[test]
fn an_edit_or_a_deletion_ends_the_record() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = used_in_both(&dir)?;
    serve(&brain, "mar", LEDGER)?;
    report(&brain, "mar", LEDGER_LATER, &[("staging", Wrong)])?;
    brain.remember("staging", "Export recovery notes, rewritten", Team)?;
    let turn = read(&brain, LEDGER, by_place())?;
    let row = trace(&turn, "staging");
    assert!(row.situation.is_none() && row.withheld.is_none());
    brain.forget("staging")?;
    let turn = read(&brain, LEDGER, by_place())?;
    assert!(turn.harmony.iter().all(|t| t.key != "staging"));
    Ok(())
}

#[test]
fn without_a_rejection_or_an_option_nothing_changes() -> anyhow::Result<()> {
    for config in [
        HarmonyConfig::full(),
        HarmonyConfig::lexical_only(),
        HarmonyConfig::default(),
    ] {
        assert!(!config.judge_by_place && !config.keep_suspended_in_view);
    }
    let dir = TempDir::new()?;
    let brain = used_in_both(&dir)?;
    report(
        &brain,
        "mar",
        LEDGER,
        &[("storage", Used), ("legacy", Ignored)],
    )?;
    for cues in [LEDGER, ARCHIVE, LEDGER_AGAIN, LEDGER_LATER] {
        let default = read(&brain, cues, HarmonyConfig::full())?.harmony;
        assert_eq!(read(&brain, cues, by_place())?.harmony, default);
    }
    Ok(())
}
