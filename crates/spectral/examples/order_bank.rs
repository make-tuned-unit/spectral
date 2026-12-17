//! Replay an unlabelled bank through the actual scoped brain, then compare
//! with the independent fingerprint index using the same opaque IDs.
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, Utc};
use spectral::{
    recognition::{
        order::OrderModel, InMemoryRecognitionStore, RecognitionConfig, RecognitionEngine,
    },
    Brain, RecognitionContext, RememberOpts, Visibility,
};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, BufRead},
    path::PathBuf,
    time::Instant,
};

fn timed<T>(f: impl FnOnce() -> T) -> (T, u128) {
    let start = Instant::now();
    let value = f();
    (value, start.elapsed().as_nanos())
}

fn words(s: &str) -> HashSet<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let path = PathBuf::from(args.next().context("order_bank MODEL [--consensus]")?);
    let load = |path| OrderModel::from_bytes(&fs::read(path)?).context("invalid model");
    let model = load(path.clone())?;
    let controls = match args.next() {
        Some(flag) if flag == "--consensus" => Some([
            load(path.with_file_name("bag.model"))?,
            load(path.with_file_name("literal.model"))?,
        ]),
        Some(_) => anyhow::bail!("expected --consensus"),
        None => None,
    };
    ensure!(args.next().is_none());
    let mut lines = io::stdin().lock().lines();
    let bank: Vec<String> = serde_json::from_str(&lines.next().context("missing bank")??)?;
    let dir = tempfile::tempdir()?;
    let start: DateTime<Utc> = "2025-01-01T00:00:00Z".parse()?;
    let mut ids = HashMap::new();
    let mut reference = RecognitionEngine::new(
        InMemoryRecognitionStore::default(),
        RecognitionConfig::default(),
    );
    // The ordinary scorer breaks exact ties by ID. Inspect one extra
    // position in a separate index to detect a tie at the five-hit limit.
    let mut config = RecognitionConfig::default();
    config.score.max_traces = if controls.is_some() { 33 } else { 6 };
    let mut numbered = RecognitionEngine::new(InMemoryRecognitionStore::default(), config);
    {
        let writer = Brain::open(dir.path())?;
        for (i, text) in bank.iter().enumerate() {
            let key = blake3::hash(&(i as u64).to_le_bytes()).to_hex().to_string();
            let saved = writer.remember_with(
                &key,
                text,
                RememberOpts {
                    visibility: Visibility::Public,
                    created_at: Some(start + Duration::seconds(i as i64)),
                    ..Default::default()
                },
            )?;
            ensure!(saved.derivation_warnings.is_empty());
            reference.enroll(&saved.memory_id, text)?;
            numbered.enroll(&i.to_string(), text)?;
            ensure!(ids.insert(saved.memory_id, i).is_none());
        }
    }
    let brain = Brain::open(dir.path())?;
    let ctx = RecognitionContext::empty().with_now(start + Duration::seconds(bank.len() as i64));
    for (n, line) in lines.enumerate() {
        let probe: String = serde_json::from_str(&line?)?;
        if let Some([bag, literal]) = &controls {
            let legacy =
                || timed(|| brain.review_recognition(&probe, Visibility::Public, &ctx, &model));
            let current =
                || timed(|| brain.review_consensus(&probe, Visibility::Public, &ctx, &model));
            let ((before, old_ns), (after, new_ns)) = if n % 2 == 0 {
                (legacy(), current())
            } else {
                let second = current();
                (legacy(), second)
            };
            let (ordinary, old) = before?;
            let (hits, live) = after?;
            ensure!(serde_json::to_vec(&ordinary)? == serde_json::to_vec(&hits)?);
            let (_, opaque) = reference.recognize_for_review(&probe)?;
            let expected = opaque
                .review(&probe, &model, |id| ids.get(id).map(|&i| bank[i].as_str()))
                .context("missing opaque ID")?;
            ensure!(live == expected);
            let (ranked, numeric) = numbered.recognize_for_review(&probe)?;
            let resolve = |id: &str| bank.get(id.parse::<usize>().ok()?).map(String::as_str);
            let remapped = numeric
                .review(&probe, &model, resolve)
                .context("missing numbered ID")?;
            let mut a: Vec<_> = live.sources.iter().map(|(id, r)| (ids[id], r)).collect();
            let mut b: Vec<_> = remapped
                .sources
                .iter()
                .map(|(id, r)| (id.parse::<usize>().unwrap(), r))
                .collect();
            a.sort_by_key(|x| x.0);
            b.sort_by_key(|x| x.0);
            ensure!(a == b && live.agreement() == remapped.agreement());
            ensure!(
                live.candidates == remapped.candidates
                    && live.omitted_boundary == remapped.omitted_boundary
            );

            // Export tie lengths and numeric margins only. Rebuild the gate
            // independently, including truncated controls and rank 33.
            let mut groups = Vec::new();
            let mut margins = Vec::new();
            let observed = words(&probe);
            for (i, trace) in ranked.traces.iter().enumerate() {
                if i == 0 || trace.score != ranked.traces[i - 1].score {
                    groups.push(0);
                }
                *groups.last_mut().unwrap() += 1;
                let prior = resolve(&trace.memory_id).context("unknown trace")?;
                let keys = words(prior);
                let overlap = observed.intersection(&keys).count();
                let union = observed.union(&keys).count();
                let votes = if union > 0 && overlap as f64 / union as f64 >= 0.6 {
                    [bag, literal, &model].map(|m| m.review(prior, &probe).map(|r| r.margin))
                } else {
                    [None; 3]
                };
                ensure!(votes.iter().all(|v| v.is_some() == votes[0].is_some()));
                margins.push(votes[0].map(|_| votes));
            }
            println!(
                "{}",
                serde_json::json!([
                    old.agreement(),
                    live.agreement(),
                    remapped.agreement(),
                    live.candidates,
                    live.omitted_boundary,
                    groups,
                    margins
                ])
            );
            eprintln!("{old_ns} {new_ns}");
            continue;
        }
        let expected = reference.recognize(&probe)?;
        let check = model
            .review_traces(&probe, &expected, |id| {
                ids.get(id).map(|&i| bank[i].as_str())
            })
            .context("missing reference")?;
        let (hits, audit) = brain.review_recognition(&probe, Visibility::Public, &ctx, &model)?;
        ensure!(hits
            .traces
            .iter()
            .map(|t| &t.memory_id)
            .eq(expected.traces.iter().map(|t| &t.memory_id)));
        ensure!((hits.familiarity - expected.familiarity).abs() < 1e-10 && audit == check);
        let other = numbered.recognize(&probe)?;
        let tied = other.traces.len() > 5 && other.traces[4].score == other.traces[5].score;
        let indexed = model
            .review_traces(&probe, &other, |id| {
                bank.get(id.parse::<usize>().ok()?).map(String::as_str)
            })
            .context("missing numbered reference")?;
        ensure!(hits.traces.iter().map(|t| t.score).eq(other
            .traces
            .iter()
            .take(5)
            .map(|t| t.score)));
        let mut opaque: Vec<_> = hits.traces.iter().map(|t| ids[&t.memory_id]).collect();
        let mut numeric: Vec<_> = other
            .traces
            .iter()
            .take(5)
            .map(|t| t.memory_id.parse::<usize>())
            .collect::<Result<_, _>>()?;
        opaque.sort_unstable();
        numeric.sort_unstable();
        let changed = opaque != numeric;
        ensure!(!changed || tied);
        println!(
            "{}",
            serde_json::json!([
                hits.familiarity,
                audit.agreement(),
                indexed.agreement(),
                tied,
                changed
            ])
        );
    }
    ensure!(brain.count_retrieval_events()? == 0);
    Ok(())
}
