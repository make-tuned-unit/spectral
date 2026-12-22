//! One counterbalanced round on the same blinded observations as re-entry.
//! Measure warm calls. Report fixture materialization and index costs separately.
//! Each method must prove absence, a unique endpoint, or two distinct endpoints.
use super::{
    fixture, validate, windows, Args, Public, Replay, Run, Window, OBSERVED, OMITTED, WIDTH,
};
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use spectral::{EpisodeIndex, ReplayLocation};
use std::collections::HashMap;
use std::hint::black_box;
use std::time::Instant;

type Probe<'a> = [&'a str; OBSERVED];
type Words = [usize; OBSERVED];
type Keys<'a> = [Option<&'a str>; 2];

fn first_two<'a>(mut endpoints: impl Iterator<Item = &'a str>) -> Keys<'a> {
    [endpoints.next(), endpoints.next()]
}

// An exact three-state query always ends at the current state. Greedily
// consume two earlier states backwards. One position cannot count twice.
fn matches<T: Eq>(window: &[T], q: &[T; 3]) -> bool {
    let end = window.len() - 1;
    if window[end] != q[2] {
        return false;
    }
    let Some(second) = window[1..end].iter().rposition(|s| *s == q[1]) else {
        return false;
    };
    window[..=second].contains(&q[0])
}

struct Indexed<'a> {
    key: &'a str,
    symbols: [usize; WIDTH],
    len: usize,
}

impl Indexed<'_> {
    fn states(&self) -> &[usize] {
        &self.symbols[..self.len]
    }
}

#[derive(Default)]
struct Postings<'a> {
    ids: HashMap<&'a str, usize>,
    rows: Vec<Indexed<'a>>,
    // One entry per *window* containing the symbol. Never count a loop twice.
    lists: Vec<Vec<usize>>,
}

impl<'a> Postings<'a> {
    fn new(docs: &[Window<'a>]) -> Self {
        let mut out = Self::default();
        for (i, doc) in docs.iter().enumerate() {
            let mut row = Indexed {
                key: doc.key,
                symbols: [0; WIDTH],
                len: doc.states.len(),
            };
            for (j, &state) in doc.states.iter().enumerate() {
                let id = *out.ids.entry(state).or_insert_with(|| {
                    out.lists.push(Vec::new());
                    out.lists.len() - 1
                });
                if out.lists[id].last() != Some(&i) {
                    out.lists[id].push(i);
                }
                row.symbols[j] = id;
            }
            out.rows.push(row);
        }
        out
    }

    fn encode(&self, q: Probe<'_>) -> Option<Words> {
        Some([
            *self.ids.get(q[0])?,
            *self.ids.get(q[1])?,
            *self.ids.get(q[2])?,
        ])
    }

    fn rarest(&self, q: Probe<'_>) -> Keys<'a> {
        let Some(words) = self.encode(q) else {
            return [None; 2];
        };
        let rarest = words
            .iter()
            .map(|&w| &self.lists[w])
            .min_by_key(|list| list.len())
            .unwrap();
        first_two(rarest.iter().filter_map(|&i| {
            let row = &self.rows[i];
            matches(row.states(), &words).then_some(row.key)
        }))
    }

    /// Fixed-length upper bound on precomputation. Materialize all ordered
    /// triples, including ones that are never queried, without using probes.
    fn table(&self) -> HashMap<Words, Keys<'a>> {
        let mut out = HashMap::new();
        for row in &self.rows {
            let end = row.len - 1;
            for j in 1..end {
                for i in 0..j {
                    let triple = [row.symbols[i], row.symbols[j], row.symbols[end]];
                    let pair = out.entry(triple).or_insert([None; 2]);
                    if pair[0].is_none() {
                        pair[0] = Some(row.key);
                    } else if pair[1].is_none() && pair[0] != Some(row.key) {
                        pair[1] = Some(row.key);
                    }
                }
            }
        }
        out
    }
}

fn locate<'a>(index: &'a EpisodeIndex, q: Probe<'_>) -> Keys<'a> {
    match index.replay_location(&q, OMITTED) {
        None => [None; 2],
        Some(ReplayLocation::Unique(one)) => [Some(one.last().key.as_str()), None],
        Some(ReplayLocation::Ambiguous(pair)) => pair.map(|end| Some(end.last().key.as_str())),
    }
}

fn full<'a>(index: &'a EpisodeIndex, q: Probe<'_>) -> Keys<'a> {
    let Some(found) = index.replay(&q, OMITTED) else {
        return [None; 2];
    };
    first_two(
        found
            .episodes
            .iter()
            .flat_map(|ep| ep.endings.iter().map(|end| end.last().key.as_str())),
    )
}

/// Calibrate the number of *whole* passes with one untimed-for-results
/// verification pass. Compare keys outside timing. Keep all calls observable.
fn measure<'a>(
    probes: &[Probe<'_>],
    expected: &[Keys<'a>],
    answer: impl Fn(Probe<'_>) -> Keys<'a>,
) -> Result<Value> {
    let mut batch = vec![[None; 2]; probes.len()];
    let run = |batch: &mut [Keys<'a>]| {
        for (&query, result) in black_box(probes).iter().zip(batch.iter_mut()) {
            *result = answer(query);
        }
        black_box(batch);
    };
    let start = Instant::now();
    run(&mut batch);
    let warm_ns = start.elapsed().as_nanos().max(1);
    ensure!(batch == expected, "wrong warmup witnesses");
    let passes = 50_000_000_u128.div_ceil(warm_ns).clamp(1, 128) as usize;
    let start = Instant::now();
    for _ in 0..passes {
        run(&mut batch);
    }
    let wall_ns = start.elapsed().as_nanos();
    ensure!(batch == expected, "wrong measured witnesses");
    Ok(json!({"passes":passes,"wall_ns":wall_ns,"warm_ns":warm_ns}))
}

const METHODS: [&str; 6] = [
    "ordered_scan",
    "last_posting",
    "rarest_window",
    "triple_table",
    "spectral_location",
    "spectral_full",
];

fn order(iteration: usize) -> [&'static str; 6] {
    // Balanced Latin square. Every arm precedes every other arm equally often.
    [0, 1, 5, 2, 4, 3].map(|i| METHODS[(i + iteration % METHODS.len()) % METHODS.len()])
}

pub(crate) fn run(args: &Args, replay: &Replay) -> Result<()> {
    ensure!(
        args.run == Run::Both,
        "locations always compares all exact methods"
    );
    validate(replay)?;
    let probes: Vec<Probe<'_>> = replay
        .queries
        .iter()
        .map(|q| std::array::from_fn(|i| q.events[i].1.as_str()))
        .collect();
    let root = tempfile::tempdir()?;
    let start = Instant::now();
    let (brain, ctx) = fixture(&replay.history, root.path())?;
    let fixture_ns = start.elapsed().as_nanos();
    let start = Instant::now();
    let index = brain.episode_index(Public, &ctx)?;
    let snapshot_ns = start.elapsed().as_nanos();

    // Same episode and time order as the database. All controls get
    // pre-separated observations, and a five-state maximum window for free at query time.
    let start = Instant::now();
    let positions: HashMap<_, _> = replay
        .history
        .iter()
        .map(|m| (m.key.as_str(), (m.episode.as_str(), m.step)))
        .collect();
    let mut docs = windows(&replay.history)?;
    docs.sort_unstable_by_key(|w| positions[w.key]);
    let windows_ns = start.elapsed().as_nanos();
    let start = Instant::now();
    let mut by_last = HashMap::<&str, Vec<usize>>::new();
    for (i, w) in docs.iter().enumerate() {
        by_last
            .entry(w.states[w.states.len() - 1])
            .or_default()
            .push(i);
    }
    let last_ns = start.elapsed().as_nanos();
    let start = Instant::now();
    let postings = Postings::new(&docs);
    let postings_ns = start.elapsed().as_nanos();
    let start = Instant::now();
    let table = postings.table();
    let table_ns = start.elapsed().as_nanos();

    let expected: Vec<_> = probes.iter().map(|&q| locate(&index, q)).collect();
    let mut timings = serde_json::Map::new();
    let order = order(args.iteration);
    for method in order {
        let times = match method {
            "ordered_scan" => measure(&probes, &expected, |q| {
                first_two(
                    docs.iter()
                        .filter(|w| matches(&w.states, &q))
                        .map(|w| w.key),
                )
            })?,
            "last_posting" => measure(&probes, &expected, |q| {
                first_two(
                    by_last
                        .get(q[2])
                        .into_iter()
                        .flatten()
                        .filter_map(|&i| matches(&docs[i].states, &q).then_some(docs[i].key)),
                )
            })?,
            "rarest_window" => measure(&probes, &expected, |q| postings.rarest(q))?,
            "triple_table" => measure(&probes, &expected, |q| {
                postings
                    .encode(q)
                    .and_then(|ids| table.get(&ids))
                    .copied()
                    .unwrap_or_default()
            })?,
            "spectral_location" => measure(&probes, &expected, |q| locate(&index, q))?,
            "spectral_full" => measure(&probes, &expected, |q| full(&index, q))?,
            _ => unreachable!(),
        };
        timings.insert(method.to_owned(), times);
    }
    let report = json!({
        "iteration":args.iteration,"order":order,"witnesses":expected,"timings":timings,
        "windows":docs.len(),"triples":table.len(),"observations":postings.ids.len(),
        "setup_ns":{"fixture":fixture_ns,"eligible_sql_snapshot":snapshot_ns,"windows":windows_ns,
                    "last_additional":last_ns,"postings_additional":postings_ns,"table_additional":table_ns},
    });
    let pending = args.output.with_extension("json.pending");
    ensure!(pending != args.output);
    std::fs::write(&pending, serde_json::to_vec(&report)?)?;
    std::fs::rename(pending, &args.output)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_controls_agree_with_all_ordered_placements_in_loops() {
        let symbols = ["X", "Y"];
        let words =
            |n: usize, bits: usize| (0..n).map(|i| symbols[(bits >> i) & 1]).collect::<Vec<_>>();
        let mut keys = Vec::new();
        let mut rows = Vec::new();
        for width in OBSERVED..=WIDTH {
            for code in 0..(1 << width) {
                keys.push(format!("{width}:{code}"));
                rows.push(words(width, code));
            }
        }
        let docs: Vec<_> = rows
            .iter()
            .zip(&keys)
            .map(|(states, key)| Window {
                key,
                states: states.clone(),
            })
            .collect();
        let index = Postings::new(&docs);
        let table = index.table();
        for code in 0..8 {
            let q: Probe<'_> = words(3, code).try_into().unwrap();
            let expected = first_two(docs.iter().filter_map(|doc| {
                let row = &doc.states;
                let end = row.len() - 1;
                let found =
                    (0..end).any(|i| ((i + 1)..end).any(|j| [row[i], row[j], row[end]] == q));
                assert_eq!(matches(row, &q), found);
                found.then_some(doc.key)
            }));
            assert_eq!(index.rarest(q), expected);
            assert_eq!(table[&index.encode(q).unwrap()], expected);
        }
        assert_eq!(index.rarest(["Z", "X", "X"]), [None; 2]);
    }

    #[test]
    fn one_block_balances_order_and_every_ordered_pair() {
        let mut pairs = std::collections::HashSet::new();
        for i in 0..METHODS.len() {
            let row = order(i);
            let mut expected = METHODS;
            expected.sort_unstable();
            let mut actual = row;
            actual.sort_unstable();
            assert_eq!(expected, actual);
            assert_eq!(row, order(i + METHODS.len()));
            for pair in row.windows(2) {
                assert!(pairs.insert((pair[0], pair[1])));
            }
        }
        assert_eq!(pairs.len(), METHODS.len() * (METHODS.len() - 1));
    }
}
