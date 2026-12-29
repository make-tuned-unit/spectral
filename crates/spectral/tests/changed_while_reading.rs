//! Agents save, edit and report while others ask. A question that a write
//! overtakes is asked again, and only a finished answer leaves a trace.
use anyhow::Context;
use chrono::{DateTime, Duration, Utc};
use rusqlite::Connection;
use spectral::{
    recognition::order::{OrderCues, OrderExample, OrderModel},
    Brain, ConversationIndex, Embedder, Error, EvidenceTurn, HarmonyConfig,
    MemoryOutcome::{Used, Wrong},
    ProbeOpts, ProbeWindow, RecognitionContext, RememberOpts, TurnPlan,
    TurnPolicyVersion as Policy, TurnRequest,
    Visibility::{Private, Public},
    WorkflowConfig, WorkflowEvent,
};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{mpsc, Arc, Barrier, Mutex, Weak};
use std::time::Instant;

const ASK: &str = "Why did the harbor export stall?";
const STEPS: &[&str] = &["Opened the harbor ledger", "The harbor export stalled"];

fn now() -> DateTime<Utc> {
    "2026-06-01T12:00:00Z".parse().unwrap()
}

fn save(brain: &Brain, key: &str, text: &str, run: &str, minutes: i64) -> Result<(), Error> {
    let opts = RememberOpts {
        visibility: Public,
        episode_id: Some(run.into()),
        wing: Some("operations".into()),
        created_at: Some(now() - Duration::minutes(minutes)),
        ..Default::default()
    };
    brain.remember_with(key, text, opts).map(|_| ())
}

/// Saves a note each time a question reaches it, until `left` runs out.
struct Interrupting {
    brain: Weak<Brain>,
    left: AtomicUsize,
    asked: AtomicUsize,
}

fn during(brain: &Brain, n: usize) -> Result<(), Error> {
    let text = format!("Ana: the harbor export stalled again, note {n}");
    save(brain, &format!("during-{n}"), &text, &format!("d{n}"), 5)
}

impl Embedder for Interrupting {
    fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f32>>> {
        let vector = |t: &&str| vec![1.0, t.len() as f32 / 50.0];
        Ok(texts.iter().map(vector).collect())
    }

    fn embed_query(&self, query: &str) -> anyhow::Result<Vec<f32>> {
        let (n, left) = (self.asked.fetch_add(1, SeqCst), self.left.load(SeqCst));
        if left > 0 {
            self.left.store(left - 1, SeqCst);
            during(&self.brain.upgrade().expect("open"), n)?;
        }
        Ok(self.embed(&[query])?.remove(0))
    }
}

fn world(deferred: bool) -> anyhow::Result<(tempfile::TempDir, Arc<Brain>)> {
    let dir = tempfile::tempdir()?;
    let mut brain = Brain::open(dir.path())?;
    brain.set_async_turn_delivery(deferred);
    save_runs(&brain)?;
    Ok((dir, Arc::new(brain)))
}

/// Four earlier runs of three notes.
fn save_runs(brain: &Brain) -> Result<(), Error> {
    for run in 0..4 {
        let last = ["Cleared the harbor lock", "Rebuilt the harbor folder"][run % 2];
        for (i, text) in STEPS.iter().chain([&last]).enumerate() {
            let (key, minutes) = (format!("run-{run}-{i}"), 5000 - (run * 100 + i) as i64);
            save(brain, &key, text, &format!("run-{run}"), minutes)?;
        }
    }
    Ok(())
}

/// A brain in which one note says what Mark studies, and the note's ID.
fn library(dir: &Path) -> Result<(Brain, String), Error> {
    let brain = Brain::builder()
        .data_dir(dir)
        .ontology_path("../spectral-graph/tests/fixtures/brain_ontology.toml")
        .build()?;
    let text = "A student audits the cataloguing seminar.";
    let id = brain.remember("source", text, Public)?.memory_id;
    let (mark, library) = (("person", "Mark"), ("topic", "Library"));
    brain.assert_typed_from(&id, mark, "studies", library, 0.9, Public)?;
    Ok((brain, id))
}

fn context() -> RecognitionContext {
    RecognitionContext::empty()
        .with_now(now())
        .with_session("live")
}

/// An index whose questions are overtaken by this many writes.
fn overtaken(
    brain: &Arc<Brain>,
    writes: usize,
) -> anyhow::Result<(ConversationIndex, Arc<Interrupting>)> {
    let hook = Arc::new(Interrupting {
        brain: Arc::downgrade(brain),
        left: AtomicUsize::new(writes),
        asked: AtomicUsize::new(0),
    });
    let index = brain.conversation_index_with(Public, &context(), hook.clone())?;
    Ok((index, hook))
}

fn request() -> TurnRequest<'static> {
    TurnRequest::query(ASK, Public)
        .with_observations(STEPS)
        .with_context(context())
}

fn everything<'a>(plan: TurnPlan<'a>, index: &'a ConversationIndex) -> TurnPlan<'a> {
    plan.with_conversations(index, 60, 20_000)
        .with_pattern_history()
        .with_graph()
        .with_dialogue(6, 2000)
        .with_structural_analogies(3)
        .with_conflict_check()
        .with_ledger_outcomes()
}

fn facts(e: &EvidenceTurn) -> Vec<String> {
    vec![
        format!("{:?}", e.turn.hits),
        format!("{:?}", e.turn.recognition),
        format!("{:?} {:?}", e.turn.sequence, e.turn.completion),
        format!("{:?} {:?}", e.turn.connections, e.turn.used_together),
        format!("{:?}", e.conversation),
        format!("{:?} {:?}", e.prior_outcomes, e.similar_outcomes),
        format!("{:?} {:?}", e.graph, e.dialogue),
        format!("{:?} {:?}", e.hit_conflicts, e.outcome_adjustments),
        format!("{:?} {:?}", e.analogies, e.episodes()),
        format!("{:?}", e.pattern_episodes()),
    ]
}

/// Every table of the primary store, except for the rows' own write times.
fn tables(dir: &Path) -> anyhow::Result<BTreeMap<String, Vec<String>>> {
    tables_of(&dir.join("memory.db"))
}

fn tables_of(db: &Path) -> anyhow::Result<BTreeMap<String, Vec<String>>> {
    let db = Connection::open(db)?;
    let mut names = db.prepare("SELECT name FROM sqlite_master WHERE type='table'")?;
    let names: Vec<String> = names
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut all = BTreeMap::new();
    for name in names {
        let mut read = db.prepare(&format!("SELECT * FROM \"{name}\""))?;
        let columns: Vec<_> = read.column_names().iter().map(|c| c.to_string()).collect();
        let mut rows = read.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let mut line = String::new();
            for (i, column) in columns.iter().enumerate() {
                if column != "updated_at" {
                    line += &format!("{:?}|", row.get_ref(i)?);
                }
            }
            out.push(line);
        }
        out.sort_unstable();
        all.insert(name, out);
    }
    Ok(all)
}

/// How many rows each table has.
fn sizes(dir: &Path) -> anyhow::Result<Vec<(String, usize)>> {
    let all = tables(dir)?.into_iter();
    Ok(all.map(|(name, rows)| (name, rows.len())).collect())
}

#[test]
fn a_write_in_the_middle_only_delays_the_answer() -> anyhow::Result<()> {
    for (deferred, writes) in [(false, 1), (true, 1), (false, 3), (true, 3)] {
        let (dir, brain) = world(deferred)?;
        let (index, hook) = overtaken(&brain, writes)?;
        let request = request();
        let ask = || everything(brain.prepare_turn(&request), &index).deliver_timed();
        let (first, times) = ask()?;
        assert_eq!(times.attempts, 1 + writes as u32);
        assert_eq!(hook.left.load(SeqCst), 0);
        brain.flush_turn_deliveries()?;
        let recorded = tables(dir.path())?;
        assert_eq!(recorded["turn_events"].len(), 1);
        assert_eq!(recorded["turn_members"].len(), first.turn.hits.len());
        // The late notes are in the answer, as in an undisturbed one.
        let mut keys = first.turn.hits.iter().map(|h| &h.key);
        assert!(keys.any(|key| key.starts_with("during-")));
        let (second, times) = ask()?;
        assert_eq!(times.attempts, 1);
        assert_eq!(facts(&first), facts(&second));
        assert!(first.episodes().is_some() && !first.analogies.is_empty());
    }
    Ok(())
}

#[test]
fn writes_that_never_end_are_reported_and_nothing_is_recorded() -> anyhow::Result<()> {
    for deferred in [false, true] {
        let (dir, brain) = world(deferred)?;
        let (index, hook) = overtaken(&brain, usize::MAX)?;
        let request = request();
        let answer = everything(brain.prepare_turn(&request), &index).deliver();
        assert!(matches!(answer, Err(Error::Changed(_))));
        brain.flush_turn_deliveries()?;
        let asked = hook.asked.load(SeqCst);
        assert!(asked > 5, "asked {asked} times");
        // The same notes without the question leave the same tables.
        let (plain_dir, plain) = world(deferred)?;
        plain.conversation_index(Public, &context())?;
        (0..asked).try_for_each(|n| during(&plain, n))?;
        assert_eq!(sizes(dir.path())?, sizes(plain_dir.path())?);
        let (refused, plain) = (tables(dir.path())?, tables(plain_dir.path())?);
        for unsigned in [
            "turn_events",
            "turn_members",
            "retrieval_events",
            "co_retrieval_pairs",
        ] {
            assert_eq!(refused[unsigned], plain[unsigned]);
        }
    }
    Ok(())
}

/// Only the caller can rebuild a history that was read before the turn.
#[test]
fn an_outdated_history_is_not_asked_again() -> anyhow::Result<()> {
    let (_dir, brain) = world(false)?;
    let (index, hook) = overtaken(&brain, 0)?;
    let request = TurnRequest::query(ASK, Public).with_context(context());
    let workflow = brain.workflow_index(Public, &context(), "operations", "actions")?;
    let mut cursor = workflow.cursor();
    let mut routine = brain.routine_tracker(Public, &context())?;
    for step in STEPS {
        cursor.observe(WorkflowEvent::Observation(step))?;
        routine.observe(step, "operations", now());
    }
    let plan = || {
        brain
            .prepare_turn(&request)
            .with_conversations(&index, 10, 4000)
    };
    plan()
        .with_workflow(&cursor)
        .with_routine(&routine, 2, 0)
        .deliver()?;
    let refusal = |plan: TurnPlan<'_>| match plan.deliver() {
        Err(Error::Schema(text)) => text,
        other => panic!("{:?}", other.map(|t| t.turn.hits.len())),
    };
    // A write in the middle, found at the end of the second try.
    hook.asked.store(0, SeqCst);
    hook.left.store(1, SeqCst);
    let text = refusal(plan().with_workflow(&cursor));
    let expected = "workflow history or scope changed, rebuild its index";
    assert!(text.ends_with(expected), "{text}");
    assert!(hook.asked.load(SeqCst) <= 2);
    // A write before the turn, found before the question is read.
    hook.asked.store(0, SeqCst);
    let text = refusal(plan().with_routine(&routine, 2, 0));
    assert!(text.ends_with("rebuild its index"), "{text}");
    assert_eq!(hook.asked.load(SeqCst), 0);
    Ok(())
}

#[test]
fn every_agent_gets_its_answer_while_the_others_write() -> anyhow::Result<()> {
    const AGENTS: usize = 6;
    const ROUNDS: usize = 12;
    let (_dir, brain) = world(false)?;
    let asked = |agent: usize, round: usize| -> anyhow::Result<()> {
        let session = format!("agent-{agent}");
        let key = format!("{session}-{round}");
        let text = format!("{} in round {round} of {session}", STEPS[round % 2]);
        let live = |v| RememberOpts {
            visibility: v,
            session_id: Some(session.clone()),
            episode_id: Some(session.clone()),
            ..Default::default()
        };
        brain.remember_with(&key, &text, live([Public, Private][agent % 2]))?;
        if round > 0 {
            // An edit of an old note reaches every question.
            let key = format!("run-{}-0", agent % 4);
            let text = format!("Opened the harbor ledger, edit {agent} {round}");
            brain.remember_with(&key, &text, live(Public))?;
        }
        let context = RecognitionContext::empty().with_session(&session);
        let mut request = TurnRequest::query(ASK, Public).with_context(context.clone());
        let turn = match (agent + round) % 6 {
            0 => brain.turn(&request)?,
            1 => {
                request.policy = Policy::ConversationsV2;
                brain.turn(&request)?
            }
            2 => brain.turn_in_situation(&request.clone().with_observations(STEPS))?,
            3 => {
                let plan = brain.prepare_turn(&request);
                plan.with_harmony_kept(HarmonyConfig::full(), 10, 4000)
                    .deliver()?
                    .turn
            }
            4 => {
                let request = request.clone().with_observations(STEPS);
                let plan = brain.prepare_turn(&request);
                let plan = plan.with_situated_harmony(None, HarmonyConfig::full(), 10, 4000);
                plan.with_graph()
                    .with_structural_analogies(3)
                    .deliver()?
                    .turn
            }
            _ => {
                let documents = brain.document_index(Public)?;
                let plan = brain.prepare_turn(&request);
                plan.with_responses(&documents, 5)
                    .with_ledger_outcomes()
                    .deliver()?
                    .turn
            }
        };
        brain.recognize_situation(STEPS, Public, &context, 3)?;
        brain.recall_graph_in_context(ASK, Public, &context)?;
        let verdicts: Vec<_> = turn
            .hits
            .iter()
            .take(2)
            .zip([Used, Wrong])
            .map(|(h, outcome)| (h.key.as_str(), outcome))
            .collect();
        // An edit since the delivery may refuse a report. That is its job.
        let _ = brain.record_turn_outcome(&turn.receipt, &verdicts);
        Ok(())
    };
    std::thread::scope(|s| {
        let agents: Vec<_> = (0..AGENTS)
            .map(|agent| s.spawn(move || (0..ROUNDS).try_for_each(|round| asked(agent, round))))
            .collect();
        agents
            .into_iter()
            .try_for_each(|a| a.join().expect("no panic"))
    })
}

/// A question that a write overtakes once. Asked again, it tells the test
/// and stays open until the test lets it go.
struct Held {
    brain: Weak<Brain>,
    asked: AtomicUsize,
    open: Mutex<mpsc::Sender<()>>,
    go: Mutex<mpsc::Receiver<()>>,
}

impl Embedder for Held {
    fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f32>>> {
        Ok(texts.iter().map(|t| vec![1.0, t.len() as f32]).collect())
    }

    fn embed_query(&self, query: &str) -> anyhow::Result<Vec<f32>> {
        // A note of its own each time, or the second would change nothing.
        static NOTES: AtomicUsize = AtomicUsize::new(1000);
        match self.asked.fetch_add(1, SeqCst) {
            0 => during(
                &self.brain.upgrade().expect("open"),
                NOTES.fetch_add(1, SeqCst),
            )?,
            1 => {
                self.open.lock().unwrap().send(())?;
                let wait = std::time::Duration::from_secs(5);
                self.go.lock().unwrap().recv_timeout(wait)?;
            }
            _ => {}
        }
        Ok(self.embed(&[query])?.remove(0))
    }
}

/// An index whose question is held once it is asked again. The receiver
/// hears when that is, and the sender lets the question go.
fn held(
    brain: &Arc<Brain>,
) -> anyhow::Result<(ConversationIndex, mpsc::Receiver<()>, mpsc::Sender<()>)> {
    let (open, opened) = mpsc::channel();
    let (go, gone) = mpsc::channel();
    let hook = Arc::new(Held {
        brain: Arc::downgrade(brain),
        asked: AtomicUsize::new(0),
        open: Mutex::new(open),
        go: Mutex::new(gone),
    });
    let index = brain.conversation_index_with(Public, &context(), hook)?;
    Ok((index, opened, go))
}

/// Run `write` while a question that was asked again waits for its answer.
/// Returns how long the write took.
fn while_asked<T>(
    brain: &Arc<Brain>,
    write: impl FnOnce() -> Result<T, Error>,
) -> anyhow::Result<std::time::Duration> {
    let (index, opened, go) = held(brain)?;
    let request = TurnRequest::query(ASK, Public).with_context(context());
    let plan = || brain.prepare_turn(&request);
    std::thread::scope(|s| {
        let question = s.spawn(|| plan().with_conversations(&index, 10, 4000).deliver());
        opened.recv_timeout(std::time::Duration::from_secs(5))?;
        let start = Instant::now();
        write()?;
        let took = start.elapsed();
        go.send(())?;
        question.join().expect("no panic")?;
        Ok(took)
    })
}

const HALF: std::time::Duration = std::time::Duration::from_millis(250);

/// One call that saves in three steps waits as long as a call with one.
#[test]
fn a_write_in_several_steps_waits_once() -> anyhow::Result<()> {
    let (_dir, brain) = world(false)?;
    let plain = while_asked(&brain, || save(&brain, "plain", "A plain note", "p", 1))?;
    assert!(plain > HALF && plain < HALF * 3, "{plain:?}");
    let sources = ["run-0-0".to_string(), "run-1-0".to_string()];
    let tier = spectral_ingest::CompactionTier::HourlyRollup;
    let merged = while_asked(&brain, || {
        brain.consolidate_with(&sources, "merged", tier, |texts| texts.join(" "))
    })?;
    assert!(merged > HALF && merged < HALF * 3, "{merged:?}");
    Ok(())
}

/// A question that comes up while a merge is still being worded is not
/// walked past. The merge waits when it comes to save its text.
#[test]
fn a_write_waits_when_it_comes_to_write() -> anyhow::Result<()> {
    let (_dir, brain) = world(false)?;
    let (index, opened, go) = held(&brain)?;
    let request = TurnRequest::query(ASK, Public).with_context(context());
    let plan = || brain.prepare_turn(&request);
    let sources = ["run-0-0".to_string(), "run-1-0".to_string()];
    let tier = spectral_ingest::CompactionTier::HourlyRollup;
    std::thread::scope(|s| {
        let (mut question, mut worded) = (None, None);
        brain.consolidate_with(&sources, "merged", tier, |texts| {
            question = Some(s.spawn(|| plan().with_conversations(&index, 10, 4000).deliver()));
            let wait = std::time::Duration::from_secs(5);
            opened.recv_timeout(wait).expect("asked again");
            worded = Some(Instant::now());
            texts.join(" ")
        })?;
        let waited = worded.expect("worded").elapsed();
        go.send(())?;
        question.expect("asked").join().expect("no panic")?;
        assert!(waited > HALF && waited < HALF * 3, "{waited:?}");
        Ok(())
    })
}

/// A save chooses its links from what is stored. It does so after it has
/// waited, so it never links a note that was forgotten meanwhile.
#[test]
fn a_save_is_prepared_after_it_has_waited() -> anyhow::Result<()> {
    let (dir, brain) = world(false)?;
    // Another program does not wait for this one.
    let other = Brain::open(dir.path())?;
    let decided = |key: &str| {
        let text = format!("Decided: rebuild the harbor export because it stalled, {key}");
        let filed = RememberOpts {
            wing: Some("work".into()),
            ..Default::default()
        };
        brain.remember_with(key, &text, filed)
    };
    decided("first")?;
    let (index, opened, go) = held(&brain)?;
    let request = TurnRequest::query(ASK, Public).with_context(context());
    let plan = || brain.prepare_turn(&request);
    std::thread::scope(|s| {
        let question = s.spawn(|| plan().with_conversations(&index, 10, 4000).deliver());
        opened.recv_timeout(std::time::Duration::from_secs(5))?;
        let saved = s.spawn(|| decided("second"));
        std::thread::sleep(HALF / 2);
        other.forget("first")?;
        go.send(())?;
        question.join().expect("no panic")?;
        saved.join().expect("no panic")?;
        Ok(())
    })
}

/// An agent that saves in a loop waits before every save, not only before
/// the first. Otherwise its later saves would overtake the question.
#[test]
fn a_writer_that_keeps_saving_gives_way_every_time() -> anyhow::Result<()> {
    let (_dir, brain) = world(false)?;
    let (index, opened, go) = held(&brain)?;
    let request = TurnRequest::query(ASK, Public).with_context(context());
    let plan = || brain.prepare_turn(&request);
    let mut saved = 0;
    let mut next = || {
        saved += 1;
        let start = Instant::now();
        let text = format!("Ben: the harbor ledger, line {saved}");
        save(&brain, &format!("kept-{saved}"), &text, "kept", 1)?;
        anyhow::Ok(start.elapsed().as_millis())
    };
    let (waits, answer) = std::thread::scope(|s| {
        let question = s.spawn(|| plan().with_conversations(&index, 10, 4000).deliver());
        opened.recv_timeout(std::time::Duration::from_secs(5))?;
        // The question is let go between two saves, so none of these is
        // cut short.
        let (start, mut waits) = (Instant::now(), Vec::new());
        while start.elapsed() < HALF * 8 {
            waits.push(next()?);
        }
        go.send(())?;
        while !question.is_finished() {
            next()?;
        }
        anyhow::Ok((waits, question.join().expect("no panic")))
    })?;
    assert!(
        waits.len() > 1 && waits.iter().all(|&ms| ms >= HALF.as_millis()),
        "{} saves, in ms: {waits:?}",
        waits.len()
    );
    assert!(answer.is_ok(), "{:?}", answer.err());
    Ok(())
}

/// Withdrawing a turn changes no answer, so it waits for no question.
#[test]
fn withdrawn_turns_do_not_wait() -> anyhow::Result<()> {
    for deferred in [false, true] {
        let (_dir, brain) = world(deferred)?;
        let request = TurnRequest::query(ASK, Public).with_context(context());
        for _ in 0..3 {
            brain.void_turn_deferred(&brain.turn(&request)?.receipt);
        }
        let flushed = while_asked(&brain, || brain.flush_turn_deliveries())?;
        assert!(flushed < HALF, "{flushed:?}");
        let later = brain.turn(&request)?.receipt;
        let withdrawn = while_asked(&brain, || brain.void_turn(&later))?;
        assert!(withdrawn < HALF, "{withdrawn:?}");
    }
    Ok(())
}

/// Searches outside a turn, and a history built anew, are asked again like
/// a turn. Their callers see no write that merely passed.
#[test]
fn plain_reads_and_new_histories_are_asked_again() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (brain, id) = library(dir.path())?;
    let done = AtomicBool::new(false);
    let reads = std::thread::scope(|s| {
        let writer = s.spawn(|| {
            let saved = (0..500).try_for_each(|n| {
                let text = format!("{} in round {n}", STEPS[n % 2]);
                save(
                    &brain,
                    &format!("late-{n}"),
                    &text,
                    &format!("late-{}", n / 3),
                    5,
                )
            });
            done.store(true, SeqCst);
            saved
        });
        let mut reads = 0;
        while !done.load(SeqCst) {
            assert_eq!(brain.triples_from_memory(&id)?.len(), 1);
            assert_eq!(brain.recall("Mark", Public)?.graph.triples.len(), 1);
            assert_eq!(brain.recall_local("Mark")?.graph.triples.len(), 1);
            brain.workflow_index(Public, &context(), "operations", "actions")?;
            brain.routine_tracker(Public, &context())?;
            reads += 1;
        }
        writer.join().expect("no panic")?;
        anyhow::Ok(reads)
    })?;
    assert!(reads > 20, "{reads} rounds of reads");
    Ok(())
}

/// Ask `read` again and again while another program writes once, each time
/// at a later moment of the answer. The write changes no text, so every
/// answer finds as much as the first.
fn at_every_moment(dir: &Path, read: impl Fn() -> Result<usize, Error>) -> anyhow::Result<()> {
    const MOMENTS: u32 = 40;
    let mut other = Connection::open(dir.join("memory.db"))?;
    other.execute_batch("PRAGMA synchronous=OFF")?;
    let write = |other: &mut Connection, n: u32| {
        let first = "rowid=(SELECT min(rowid) FROM memories)";
        other.execute(
            &format!("UPDATE memories SET updated_at=?1 WHERE {first}"),
            [n],
        )
    };
    let found = read()?;
    anyhow::ensure!(found > 0, "nothing to find");
    // An answer after a write takes longer than one more of the same.
    write(&mut other, 0)?;
    let start = Instant::now();
    read()?;
    let whole = start.elapsed();
    for n in 1..=MOMENTS {
        let (begin, other) = (Barrier::new(2), &mut other);
        let answer = std::thread::scope(|s| {
            let passing = s.spawn(|| {
                begin.wait();
                let start = Instant::now();
                while start.elapsed() < whole * n / MOMENTS {
                    std::hint::spin_loop();
                }
                write(other, n)
            });
            begin.wait();
            let answer = read();
            assert_eq!(passing.join().expect("no panic")?, 1);
            anyhow::Ok(answer?)
        });
        let answer = answer.with_context(|| format!("a write at moment {n} of {MOMENTS}"))?;
        assert_eq!(answer, found);
    }
    Ok(())
}

/// Landmarks are worked out from the whole memory before they are stored.
/// A write that lands in between only delays them, and the overtaken try
/// stores none.
#[test]
fn a_write_at_any_moment_only_delays_storing_landmarks() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    save_runs(&brain)?;
    let stored = Connection::open(dir.path().join("memory.db"))?;
    at_every_moment(dir.path(), || {
        let all = "DELETE FROM constellation_fingerprints WHERE anchor_hall='landmark'";
        stored.execute(all, []).expect("the file is free in time");
        brain.persist_landmark_constellations(Public, &context(), 6, 10)
    })
}

/// Tells who sent what to whom apart by the order of the words.
fn order_model() -> OrderModel {
    let sent = |from, to| format!("Helena sent the revised invoice from {from} to {to} on Tuesday");
    let (prior, swapped) = (sent("Madrid", "Seattle"), sent("Seattle", "Madrid"));
    let example = |i: usize| {
        let observed = [&prior, &swapped][i % 2];
        OrderExample::new(&prior, observed, i.is_multiple_of(2), OrderCues::Landmarks)
    };
    let examples: Vec<_> = (0..64).filter_map(example).collect();
    OrderModel::fit(&examples, 8).expect("enough examples")
}

/// Whatever moment of a plain read a write lands in, the read is asked
/// again, and it leaves every row of the brain as it was.
#[test]
fn a_write_at_any_moment_only_delays_a_plain_read() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (brain, id) = library(dir.path())?;
    save_runs(&brain)?;
    // Many sources keep the graph busy, and one screen says what to probe.
    let mark_there = "Mark at the harbor";
    for n in 0..40 {
        let text = format!("Lecture {n} of the cataloguing seminar");
        let id = brain.remember(&format!("lecture-{n}"), &text, Public)?;
        let (mark, library) = (("person", "Mark"), ("topic", "Library"));
        brain.assert_typed_from(&id.memory_id, mark, "studies", library, 0.9, Public)?;
    }
    let screen = RememberOpts {
        wing: Some("activity".into()),
        ..Default::default()
    };
    brain.remember_with("screen", mark_there, screen)?;
    let (brain, context, model) = (&brain, &context(), &order_model());
    let (mark, step) = (mark_there, STEPS[1]);
    let (cues, acts) = ("operations", "actions");
    type Read<'a> = Box<dyn Fn() -> Result<usize, Error> + 'a>;
    let reads: Vec<(&str, Read<'_>)> = vec![
        (
            "triples_from_memory",
            Box::new(|| Ok(brain.triples_from_memory(&id)?.len())),
        ),
        (
            "recall",
            Box::new(|| Ok(brain.recall(mark, Public)?.graph.triples.len())),
        ),
        (
            "recall_at",
            Box::new(|| {
                Ok(brain
                    .recall_at(mark, Public, Utc::now())?
                    .graph
                    .triples
                    .len())
            }),
        ),
        (
            "recall_local",
            Box::new(|| Ok(brain.recall_local(mark)?.graph.triples.len())),
        ),
        (
            "recall_local_at",
            Box::new(|| Ok(brain.recall_local_at(mark, Utc::now())?.graph.triples.len())),
        ),
        (
            "recall_graph",
            Box::new(|| Ok(brain.recall_graph(mark, Public)?.triples.len())),
        ),
        (
            "recall_graph_in_context",
            Box::new(|| {
                let live = RecognitionContext::empty().with_session("live");
                let found = brain.recall_graph_in_context(mark, Public, &live)?;
                Ok(found.triples.len())
            }),
        ),
        (
            "probe",
            Box::new(|| Ok(brain.probe(mark, ProbeOpts::default())?.len())),
        ),
        (
            "probe_recent",
            Box::new(|| {
                let found = brain.probe_recent(ProbeWindow::Count(1), ProbeOpts::default())?;
                Ok(found.len())
            }),
        ),
        (
            "structural_analogies",
            Box::new(|| Ok(brain.structural_analogies(step, Public, context, 3)?.len())),
        ),
        (
            "workflow_index",
            Box::new(|| {
                Ok(brain
                    .workflow_index(Public, context, cues, acts)?
                    .episodes())
            }),
        ),
        (
            "workflow_index_with",
            Box::new(|| {
                let latest = WorkflowConfig::latest_action();
                let index = brain.workflow_index_with(Public, context, cues, acts, latest)?;
                Ok(index.episodes())
            }),
        ),
        (
            "routine_tracker",
            Box::new(|| Ok(brain.routine_tracker(Public, context)?.enrolled_episodes())),
        ),
        (
            "routine_tracker_with_config",
            Box::new(|| {
                let tracker =
                    brain.routine_tracker_with_config(Public, context, Default::default())?;
                Ok(tracker.enrolled_episodes())
            }),
        ),
        (
            "recognize_scoped",
            Box::new(|| Ok(brain.recognize_scoped(step, Public)?.traces.len())),
        ),
        (
            "review_recognition",
            Box::new(|| {
                let (_, review) = brain.review_recognition(step, Public, context, model)?;
                Ok(review.sources.len())
            }),
        ),
        (
            "review_consensus",
            Box::new(|| {
                let (_, review) = brain.review_consensus(step, Public, context, model)?;
                Ok(review.sources.len())
            }),
        ),
        (
            "recognize_situation",
            Box::new(|| {
                let found = brain.recognize_situation(STEPS, Public, context, 3)?;
                Ok(found.recognition.len())
            }),
        ),
        (
            "encounter",
            Box::new(|| {
                let found = brain.encounter(step, Public, 3)?;
                Ok(found.history.map_or(0, |h| h.following.len()))
            }),
        ),
    ];
    let everything = || {
        let files = ["memory.db", "recognition.db", "graph.sqlite"];
        let read = files.map(|file| tables_of(&dir.path().join(file)));
        read.into_iter().collect::<anyhow::Result<Vec<_>>>()
    };
    let before = everything()?;
    for (name, read) in &reads {
        at_every_moment(dir.path(), read).with_context(|| name.to_string())?;
        assert_eq!(everything()?, before, "{name}");
    }
    Ok(())
}

/// The same for a plain turn. However often it is asked, it is recorded
/// once, and nothing else is.
#[test]
fn a_write_at_any_moment_of_a_plain_turn_leaves_one_record() -> anyhow::Result<()> {
    let (dir, brain) = world(false)?;
    let (request, turns) = (request(), Cell::new(0));
    let before = sizes(dir.path())?;
    at_every_moment(dir.path(), || {
        turns.set(turns.get() + 1);
        Ok(brain.turn(&request)?.hits.len())
    })?;
    let hits = brain.turn(&request)?.hits.len();
    let recorded = turns.get() + 1;
    for ((table, before), (_, after)) in before.into_iter().zip(sizes(dir.path())?) {
        let more = match table.as_str() {
            "turn_events" => recorded,
            "turn_members" => recorded * hits,
            _ => 0,
        };
        assert_eq!(after, before + more, "{table}");
    }
    Ok(())
}

/// Searches outside a turn that a save overtakes answer from the new
/// state, and leave no more than the save itself.
#[test]
fn a_save_during_a_search_only_delays_it() -> anyhow::Result<()> {
    type Search = fn(&Brain, &ConversationIndex) -> Result<Vec<spectral_ingest::MemoryHit>, Error>;
    let searches: [(&str, Search); 3] = [
        ("recall_conversation", |brain, index| {
            let found = brain.recall_conversation(ASK, Public, &context(), Some(index), 60, 20_000);
            Ok(found?.hits)
        }),
        ("harmony_search", |brain, index| {
            let (index, config) = (Some(index), HarmonyConfig::full());
            let found =
                brain.harmony_search(index, ASK, Public, &context(), &config, 60, 20_000)?;
            Ok(found.hits)
        }),
        ("harmony_search_traced", |brain, index| {
            let (index, config) = (Some(index), HarmonyConfig::full());
            let found =
                brain.harmony_search_traced(index, ASK, Public, &context(), &config, 60, 20_000)?;
            Ok(found.0.hits)
        }),
    ];
    for (name, search) in searches {
        let (dir, brain) = world(false)?;
        let (index, hook) = overtaken(&brain, 1)?;
        let hits = search(&brain, &index).context(name)?;
        assert!(hook.asked.load(SeqCst) > 1, "{name}");
        assert!(hits.iter().any(|h| h.key == "during-0"), "{name}");
        let (plain_dir, plain) = world(false)?;
        during(&plain, 0)?;
        assert_eq!(sizes(dir.path())?, sizes(plain_dir.path())?, "{name}");
    }
    Ok(())
}

/// Saves a note the first time it is asked for vectors.
struct SavesOnce(Weak<Brain>, AtomicBool);

impl Embedder for SavesOnce {
    fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f32>>> {
        if !self.1.swap(true, SeqCst) {
            during(&self.0.upgrade().expect("open"), 0)?;
        }
        Ok(texts.iter().map(|t| vec![1.0, t.len() as f32]).collect())
    }

    fn embed_query(&self, query: &str) -> anyhow::Result<Vec<f32>> {
        Ok(self.embed(&[query])?.remove(0))
    }
}

/// A save while the vectors of an index are worked out only delays it.
#[test]
fn a_save_during_embedding_only_delays_the_index() -> anyhow::Result<()> {
    let (_dir, brain) = world(false)?;
    let hook = Arc::new(SavesOnce(Arc::downgrade(&brain), AtomicBool::new(false)));
    brain.conversation_index_cached(Public, &context(), "letters", hook.clone())?;
    assert!(hook.1.load(SeqCst));
    // The same through a turn that finds its index one note behind.
    let (_dir, brain) = world(false)?;
    let quiet = Arc::new(SavesOnce(Arc::downgrade(&brain), AtomicBool::new(true)));
    let index = brain.conversation_index_cached(Public, &context(), "letters", quiet.clone())?;
    quiet.1.store(false, SeqCst);
    save(&brain, "behind", "Ana: one more harbor note", "b", 3)?;
    let request = TurnRequest::query(ASK, Public).with_context(context());
    let plan = brain.prepare_turn(&request);
    let (_, times) = plan.with_conversations(&index, 10, 4000).deliver_timed()?;
    assert_eq!(times.attempts, 2);
    // The same for a reader of a memory that another program writes.
    let (dir, writer) = world(false)?;
    let reader = Brain::builder()
        .data_dir(dir.path())
        .ontology_path(dir.path().join("ontology.toml"))
        .read_only(true)
        .build()?;
    let hook = Arc::new(SavesOnce(Arc::downgrade(&writer), AtomicBool::new(false)));
    reader.conversation_index_cached(Public, &context(), "letters", hook.clone())?;
    assert!(hook.1.load(SeqCst));
    Ok(())
}

/// An index that a save overtakes while it is brought up to date ends up
/// like a new one.
#[test]
fn a_save_during_a_refresh_only_delays_it() -> anyhow::Result<()> {
    for every_row in [false, true] {
        let (dir, brain) = world(false)?;
        let hook = Arc::new(SavesOnce(Arc::downgrade(&brain), AtomicBool::new(true)));
        let build = || brain.conversation_index_cached(Public, &context(), "letters", hook.clone());
        let mut index = build()?;
        save(&brain, "behind", "Ana: one more harbor note", "b", 3)?;
        if every_row {
            // After a write by another program the log of changes is not
            // enough.
            let other = Connection::open(dir.path().join("memory.db"))?;
            other.execute("UPDATE memories SET updated_at='later'", [])?;
        }
        hook.1.store(false, SeqCst);
        brain.refresh_conversation_index(&mut index, &context())?;
        assert!(hook.1.load(SeqCst));
        let found = |index: &ConversationIndex| -> anyhow::Result<String> {
            Ok(format!("{:?}", index.search(ASK, 60, 20_000)?))
        };
        let refreshed = found(&index)?;
        assert!(refreshed.contains("behind") && refreshed.contains("during-0"));
        assert_eq!(refreshed, found(&build()?)?);
    }
    Ok(())
}
