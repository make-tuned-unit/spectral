//! Offline replay of opaque history and query files. This executable knows
//! neither the answer keys nor the scoring directory. See docs/AGENT_MEMORY.md.
use anyhow::{ensure, Context, Result};
use clap::{Parser, ValueEnum};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use spectral::{Brain, RecognitionContext};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

#[path = "agent_memory/actions.rs"]
mod actions;
#[path = "agent_memory/documents.rs"]
mod documents;
#[path = "agent_memory/sparse.rs"]
mod sparse;
#[path = "agent_memory/traces.rs"]
mod traces;
#[path = "agent_memory/vectors.rs"]
mod vectors;

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Task {
    Mem2act,
    Operations,
    Transfer,
    Abcd,
    /// Time explanations on ABCD prefixes using the labeled workflow index.
    WorkflowCues,
    /// Compare action returns with an independent index of the last action.
    WorkflowReturns,
    /// Estimate the next action at each first matching historical position.
    WorkflowContext,
    Reentry,
    /// Structural re-entry after consistently renumbering objects.
    Relabel,
    /// Measure exact re-entry with controls. No scored prediction file.
    Locations,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Run {
    Engine,
    Controls,
    Both,
}

#[derive(Parser)]
struct Args {
    #[arg(value_enum)]
    task: Task,
    /// Path to the inputs subdirectory, with no references or results.
    inputs: PathBuf,
    /// JSON lines predictions, written only once all queries succeed.
    output: PathBuf,
    #[arg(long, value_enum, default_value = "both")]
    run: Run,
    /// Omit all methods needing the optional shared offline encoder.
    #[arg(long)]
    no_vectors: bool,
    /// WorkflowContext folds only. Look up frozen embeddings by exact observed
    /// text in a shared decisions.jsonl bank. Never read action labels from it.
    #[arg(long)]
    prefix_vectors: Option<PathBuf>,
    /// Rotate the order of the paired location measurements.
    #[arg(long, default_value_t = 0)]
    iteration: usize,
    /// Optional development-only opaque stage trace JSONL (mem2act / operations only).
    #[arg(long)]
    trace: Option<PathBuf>,
    /// Re-entry only. Also export what the engine proposes after each answer
    /// to a proposed check. This changes the prediction file, so it is off
    /// unless asked for.
    #[arg(long)]
    follow_up_checks: bool,
    /// Action task only. Also export the runner-up share and each listed
    /// alternative's share of support and ordering score. This changes the
    /// prediction file, so it is off unless asked for.
    #[arg(long)]
    action_margins: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Memory {
    key: String,
    text: String,
    role: String,
    episode: String,
    step: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    key: String,
    text: String,
    #[serde(default)]
    events: Vec<(String, String)>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    key: String,
    text: String,
}

#[derive(Serialize, Default)]
struct Prediction {
    key: String,
    methods: BTreeMap<String, Vec<String>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    support: BTreeMap<String, actions::Support>,
    #[serde(skip_serializing_if = "Option::is_none")]
    trace: Option<traces::TraceProof>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    patterns: BTreeMap<String, Vec<[String; 4]>>,
}

impl Prediction {
    fn record(&mut self, name: impl Into<String>, keys: Vec<String>) -> Result<()> {
        ensure!(
            keys.iter().collect::<HashSet<_>>().len() == keys.len(),
            "duplicate prediction"
        );
        ensure!(
            self.methods.insert(name.into(), keys).is_none(),
            "duplicate method"
        );
        Ok(())
    }
}

struct Replay {
    history: Vec<Memory>,
    queries: Vec<Query>,
    predictions: Vec<Prediction>,
}

fn read<T: DeserializeOwned>(file: &Path) -> Result<Vec<T>> {
    let data = BufReader::new(File::open(file).with_context(|| file.display().to_string())?);
    data.lines()
        .enumerate()
        .map(|(i, line)| {
            serde_json::from_str(&line?)
                .with_context(|| format!("{} line {}", file.display(), i + 1))
        })
        .collect()
}

impl Replay {
    fn open(inputs: &Path) -> Result<Self> {
        let history: Vec<Memory> = read(&inputs.join("history.jsonl"))?;
        let queries: Vec<Query> = read(&inputs.join("queries.jsonl"))?;
        ensure!(!history.is_empty() && !queries.is_empty(), "empty replay");
        let mut keys = HashSet::new();
        let mut seen = HashSet::new();
        let mut last = None;
        for m in &history {
            ensure!(keys.insert(&m.key), "duplicate record key");
            if m.step == 0 {
                ensure!(seen.insert(&m.episode), "split or repeated episode");
            } else {
                ensure!(last == Some((&m.episode, m.step - 1)), "gap in episode");
            }
            last = Some((&m.episode, m.step));
        }
        let mut predictions = Vec::with_capacity(queries.len());
        for q in &queries {
            ensure!(keys.insert(&q.key), "duplicate query key");
            predictions.push(Prediction {
                key: q.key.clone(),
                ..Default::default()
            });
        }
        Ok(Self {
            history,
            queries,
            predictions,
        })
    }

    fn save(&self, output: &Path) -> Result<()> {
        let methods = &self.predictions[0].methods;
        ensure!(!methods.is_empty(), "no methods to score");
        let pending = output.with_extension("jsonl.pending");
        ensure!(pending != output);
        let mut out = BufWriter::new(File::create(&pending)?);
        for row in &self.predictions {
            ensure!(row.methods.keys().eq(methods.keys()), "incomplete run");
            serde_json::to_writer(&mut out, row)?;
            out.write_all(b"\n")?;
        }
        out.flush()?;
        drop(out);
        fs::rename(pending, output)?;
        eprintln!(
            "{} queries, {} methods",
            self.predictions.len(),
            methods.len()
        );
        Ok(())
    }
}

/// Materialize unmodified input rows through the production schema and
/// triggers in a fresh local database. Episode-relative ordinal seconds
/// encode order only. No event is allowed to overlap the retrieval clock.
fn fixture(history: &[Memory], root: &Path) -> Result<(Brain, RecognitionContext)> {
    use chrono::{DateTime, Duration, SecondsFormat, Utc};
    let brain = Brain::open(root)?;
    let mut db = rusqlite::Connection::open(root.join("memory.db"))?;
    let tx = db.transaction()?;
    let start: DateTime<Utc> = "2000-01-01T00:00:00Z".parse()?;
    let mut dates = HashMap::new();
    let mut insert = tx.prepare(
        "INSERT INTO memories(id,key,episode_id,wing,content,content_hash,created_at,updated_at,visibility)
         VALUES (?1,?1,?2,?3,?4,?5,?6,?6,'public')")?;
    for row in history {
        ensure!(row.step < 86400, "episode too long for synthetic clock");
        let time = dates.entry(row.step).or_insert_with(|| {
            (start + Duration::seconds(i64::from(row.step)))
                .to_rfc3339_opts(SecondsFormat::Secs, true)
        });
        let hash = blake3::hash(row.text.as_bytes()).to_hex();
        insert.execute(rusqlite::params![
            row.key,
            row.episode,
            row.role,
            row.text,
            hash.as_str(),
            time.as_str()
        ])?;
    }
    drop(insert);
    tx.commit()?;
    Ok((
        brain,
        RecognitionContext::empty().with_now(start + Duration::days(1)),
    ))
}

fn elapsed(section: &str, start: Instant) {
    eprintln!("{} {:.3}s", section, start.elapsed().as_secs_f64());
}

fn run(args: &Args) -> Result<()> {
    let start = Instant::now();
    ensure!(
        !args.output.starts_with(&args.inputs),
        "write results outside inputs"
    );
    ensure!(
        args.prefix_vectors.is_none() || (args.task == Task::WorkflowContext && !args.no_vectors),
        "prefix vectors require workflow-context with embeddings"
    );
    let mut replay = Replay::open(&args.inputs)?;
    eprintln!(
        "{} records and {} queries",
        replay.history.len(),
        replay.queries.len()
    );
    ensure!(
        args.iteration == 0 || args.task == Task::Locations,
        "iteration only applies to locations"
    );
    if let Some(trace) = &args.trace {
        ensure!(
            matches!(args.task, Task::Mem2act | Task::Operations),
            "stage trace only applies to mem2act and operations"
        );
        ensure!(
            !trace.starts_with(&args.inputs),
            "write trace outside inputs"
        );
    }
    match args.task {
        Task::Locations => return traces::locations::run(args, &replay),
        Task::Mem2act | Task::Operations | Task::Transfer => documents::run(args, &mut replay)?,
        Task::Abcd => actions::run(args, &mut replay)?,
        Task::WorkflowReturns => return actions::returns::measure(args, &replay),
        Task::WorkflowCues => return actions::cues::measure(args, &replay),
        Task::WorkflowContext => return actions::context::run(args, &replay),
        Task::Reentry | Task::Relabel => traces::run(args, &mut replay)?,
    }
    replay.save(&args.output)?;
    elapsed("overall", start);
    Ok(())
}

fn main() -> Result<()> {
    run(&Args::parse())
}

#[cfg(test)]
#[path = "agent_memory/replay_tests.rs"]
mod replay_tests;
