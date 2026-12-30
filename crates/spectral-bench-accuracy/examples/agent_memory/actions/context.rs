//! Offline adviser for a recorded next action. Fit separately at each latest
//! action, using the first such position per historical episode. A vector
//! supplies features only. Output names come exclusively from source records.
use super::super::vectors;
use super::{elapsed, events, linear, read, Args, Decision, Replay, WorkflowEvent};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufWriter, Write};
use std::time::Instant;

type Row = Vec<(u32, f32)>;

#[derive(Default)]
struct ContextRows<'a> {
    train: Vec<(View<'a>, &'a str, &'a str)>,
    queries: Vec<(usize, View<'a>)>,
}

#[derive(Clone, Default)]
struct View<'a> {
    path: Vec<&'a str>,
    lines: Vec<&'a str>,
    boundary: usize,
}

impl<'a> View<'a> {
    fn advance(&mut self, action: &'a str) {
        self.path.push(action);
        self.boundary = self.lines.len();
    }
}

#[derive(Serialize, Default)]
struct Answer<'a> {
    key: &'a str,
    // Representative source ID and relative score for each recorded branch.
    entries: Vec<(&'a str, f32)>,
}

fn contexts(replay: &Replay) -> Result<BTreeMap<Option<&str>, ContextRows<'_>>> {
    let mut states = BTreeMap::<_, ContextRows>::new();
    let mut seen = HashSet::new();
    let mut known = HashSet::new();
    let mut view = View::default();
    for m in &replay.history {
        if m.step == 0 {
            view = View::default();
            seen.clear();
        }
        match m.role.as_str() {
            "observation" => view.lines.push(&m.text),
            "action" => {
                let state = view.path.last().copied();
                if seen.insert(state) {
                    states
                        .entry(state)
                        .or_default()
                        .train
                        .push((view.clone(), &m.text, &m.key));
                }
                known.insert(m.text.as_str());
                view.advance(&m.text);
            }
            _ => anyhow::bail!("unknown history event"),
        }
    }
    for (id, q) in replay.queries.iter().enumerate() {
        let mut view = View::default();
        for e in events(q)? {
            match e {
                WorkflowEvent::Observation(text) => view.lines.push(text),
                WorkflowEvent::Action(action) => view.advance(action),
            }
        }
        if !q.events.is_empty() && view.path.iter().all(|a| known.contains(a)) {
            if let Some(state) = states.get_mut(&view.path.last().copied()) {
                state.queries.push((id, view));
            }
        }
    }
    Ok(states)
}

#[derive(Default)]
struct Bank {
    docs: HashMap<String, Vec<f32>>,
    queries: Vec<Vec<f32>>,
}

fn embeddings(args: &Args, replay: &Replay) -> Result<Bank> {
    let mut bank = Bank::default();
    if args.no_vectors {
        return Ok(bank);
    }
    let local = args.inputs.join("decisions.jsonl");
    let path = args.prefix_vectors.as_ref().unwrap_or(&local);
    let docs: Vec<Decision> = read(path)?;
    let rows = vectors::load(path, docs.len())?;
    for (doc, row) in docs.into_iter().zip(rows) {
        if let Some(old) = bank.docs.get(&doc.text) {
            ensure!(*old == row, "conflicting vectors for identical history");
        } else {
            bank.docs.insert(doc.text, row);
        }
    }
    ensure!(!bank.docs.is_empty(), "empty embedding bank");
    if args.prefix_vectors.is_none() {
        // Identical text in separate encoder batches can round differently.
        // Always use the query's own vector and preserve the training matrix.
        bank.queries = vectors::load(&args.inputs.join("queries.jsonl"), replay.queries.len())?;
    }
    Ok(bank)
}

// Keep bigrams inside their own recorded observation. The four fields are
// all observations, observations since the last action, the current line
// since the action, and the latest line per explicit speaker label.
fn terms(
    view: &View<'_>,
    vocab: &mut HashMap<String, u32>,
    mut emit: impl FnMut((usize, u32, u32)),
) {
    let mut labels = HashSet::new();
    for (i, &line) in view.lines.iter().enumerate().rev() {
        let (label, body) = line.split_once(": ").unwrap_or(("", line));
        let keep = [
            true,
            i >= view.boundary,
            i >= view.boundary && i + 1 == view.lines.len(),
            !label.is_empty() && labels.insert(label),
        ];
        let mut prev = 1;
        for word in body
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '\'')
            .filter(|s| !s.is_empty())
        {
            let next = vocab.len() as u32 + 3;
            let id = *vocab.entry(word.to_lowercase()).or_insert(next);
            for (f, _) in keep.iter().enumerate().filter(|(_, yes)| **yes) {
                emit((f, id, 0));
                emit((f, prev, id));
            }
            prev = id;
        }
        for (f, _) in keep.iter().enumerate().filter(|(_, yes)| **yes) {
            emit((f, prev, 2));
        }
    }
}

struct Column {
    field: usize,
    bigram: bool,
    n: usize,
    counts: Vec<usize>,
    weight: f32,
}

impl Column {
    fn finish(&mut self, base: &[usize], n: usize) {
        if self.n < 2 {
            return;
        }
        // Downweight cues whose action distribution resembles the state prior.
        let d = self.n as f32;
        let mut common = 0.;
        for (&count, &prior) in self.counts.iter().zip(base) {
            let p = prior as f32 / n as f32;
            let q = count as f32 / d;
            common += p * q / (p + q);
        }
        let contrast = (2. - 4. * common).max(0.) * d / (d + 10.);
        self.weight = (1. + ((n as f32 + 1.) / (d + 1.)).ln())
            * (0.02 + contrast).sqrt()
            * if self.bigram { 0.8 } else { 1. };
    }
}

fn matrix(
    state: &ContextRows<'_>,
    bank: &Bank,
    labels: &[usize],
    classes: usize,
) -> Result<(Vec<Row>, usize)> {
    let n = state.train.len();
    let mut rows = Vec::with_capacity(n + state.queries.len());
    let mut vocab = HashMap::new();
    let mut index = HashMap::new();
    let mut cols = Vec::new();
    let mut base = vec![0; classes];
    let views = || {
        state
            .train
            .iter()
            .map(|x| &x.0)
            .chain(state.queries.iter().map(|x| &x.1))
    };
    for (i, view) in views().enumerate() {
        let mut ids = Vec::new();
        terms(view, &mut vocab, |key| {
            if i < n {
                let id = *index.entry(key).or_insert_with(|| {
                    let id = cols.len() as u32;
                    cols.push(Column {
                        field: key.0,
                        bigram: key.2 != 0,
                        n: 0,
                        counts: vec![0; classes],
                        weight: 0.,
                    });
                    id
                });
                ids.push(id);
            } else if let Some(&id) = index.get(&key) {
                ids.push(id)
            }
        });
        ids.sort_unstable();
        let mut row = Row::new();
        if i < n {
            base[labels[i]] += 1
        }
        for id in ids {
            if let Some((_, x)) = row.last_mut().filter(|e| e.0 == id) {
                *x += 1.;
                continue;
            }
            row.push((id, 1.));
            if i < n {
                let slot = &mut cols[id as usize];
                slot.n += 1;
                slot.counts[labels[i]] += 1;
            }
        }
        rows.push(row);
    }
    for c in &mut cols {
        c.finish(&base, n);
    }
    let mut width = 0u32;
    let mut compact = Vec::new();
    for c in &cols {
        compact.push(width);
        width += u32::from(c.weight > 0.);
    }
    let mut paths = HashMap::new();
    let mut structural = HashMap::new();
    for (i, (row, view)) in rows.iter_mut().zip(views()).enumerate() {
        let mut norms = [0f32; 4];
        row.retain(|&(id, _)| cols[id as usize].weight > 0.);
        for (id, x) in row.iter_mut() {
            let c = &cols[*id as usize];
            *x = (1. + x.ln()) * c.weight;
            norms[c.field] += *x * *x;
        }
        for (id, x) in row.iter_mut() {
            let f = cols[*id as usize].field;
            *x *= [1., 1., 0.8, 0.8][f] / norms[f].sqrt();
            *id = compact[*id as usize];
        }
        let recent = view.lines.len() - view.boundary;
        let path_id = paths.len();
        if i < n {
            paths.entry(view.path.as_slice()).or_insert(path_id);
        }
        for (field, (value, scale)) in [
            (0, 0.3),
            (usize::from(recent == 0), 0.5),
            (
                paths
                    .get(view.path.as_slice())
                    .copied()
                    .unwrap_or(usize::MAX),
                0.5,
            ),
            (view.path.len(), 0.3),
            (recent.min(6), 0.23),
        ]
        .into_iter()
        .enumerate()
        {
            if i < n {
                structural.entry((field, value)).or_insert_with(|| {
                    width += 1;
                    width - 1
                });
            }
            if let Some(&id) = structural.get(&(field, value)) {
                row.push((id, scale));
            }
        }
    }
    if let Some(first) = bank.docs.values().next() {
        for (i, (row, view)) in rows.iter_mut().zip(views()).enumerate() {
            let dense = if i < n || bank.queries.is_empty() {
                bank.docs
                    .get(&view.lines.join("\n"))
                    .context("missing observed prefix vector")?
            } else {
                &bank.queries[state.queries[i - n].0]
            };
            row.extend(
                dense
                    .iter()
                    .enumerate()
                    .map(|(j, x)| (width + j as u32, 1.5 * x)),
            );
        }
        width += first.len() as u32;
    }
    Ok((rows, width as usize))
}

fn predict<'a>(state: &ContextRows<'a>, bank: &Bank, out: &mut [Answer<'a>]) -> Result<()> {
    if state.queries.is_empty() {
        return Ok(());
    }
    let mut names = HashMap::new();
    let mut representatives = Vec::new();
    let labels: Vec<usize> = state
        .train
        .iter()
        .map(|&(_, name, key)| {
            *names.entry(name).or_insert_with(|| {
                representatives.push(key);
                representatives.len() - 1
            })
        })
        .collect();
    let classes = names.len();
    ensure!(
        classes <= linear::WIDTH,
        "too many actions at decision point"
    );
    if classes == 1 {
        for &(q, _) in &state.queries {
            out[q].entries.push((representatives[0], 1.));
        }
        return Ok(());
    }
    let (rows, width) = matrix(state, bank, &labels, classes)?;
    let (training, queries) = rows.split_at(labels.len());
    let model = linear::fit(training, &labels, classes, width)?;
    for (x, &(q, _)) in queries.iter().zip(&state.queries) {
        let p = linear::probabilities(&model, 1., x, classes);
        ensure!(
            p[..classes].iter().all(|v| v.is_finite()),
            "invalid context score"
        );
        let dest = &mut out[q].entries;
        dest.extend(representatives.iter().copied().zip(p));
        dest.sort_by(|a, b| b.1.total_cmp(&a.1));
    }
    Ok(())
}

pub(crate) fn run(args: &Args, replay: &Replay) -> Result<()> {
    let start = Instant::now();
    let bank = embeddings(args, replay)?;
    let states = contexts(replay)?;
    let mut out: Vec<_> = replay
        .queries
        .iter()
        .map(|q| Answer {
            key: &q.key,
            entries: Vec::new(),
        })
        .collect();
    elapsed("prepare contexts", start);
    let start = Instant::now();
    for state in states.values() {
        predict(state, &bank, &mut out)?;
    }
    elapsed("fit and score contexts", start);
    let mut file = BufWriter::new(std::fs::File::create_new(&args.output)?);
    for row in out {
        serde_json::to_writer(&mut file, &row)?;
        writeln!(file)?;
    }
    file.flush()?;
    Ok(())
}
