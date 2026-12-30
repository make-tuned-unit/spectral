//! Compare exact action paths on the same public fixture. The independent
//! control indexes every occurrence of one action, without using Spectral.
use super::{
    events, fixture, Action, Args, HashMap, HashSet, Memory, Public, Replay, WorkflowConfig,
};
use anyhow::{ensure, Result};
use serde_json::json;
use std::io::{BufWriter, Write};
use std::time::Instant;

#[derive(Default)]
struct Episode {
    actions: Vec<usize>,
    rows: Vec<usize>,
}

#[derive(Default)]
struct Control<'a> {
    ids: HashMap<&'a str, usize>,
    episodes: Vec<Episode>,
    by_last: Vec<Vec<(usize, usize)>>,
}

impl<'a> Control<'a> {
    fn build(history: &'a [Memory]) -> Self {
        let mut all = Self::default();
        for (row, event) in history.iter().enumerate() {
            if event.step == 0 {
                all.episodes.push(Episode::default());
            }
            if event.role != "action" {
                continue;
            }
            let id = *all.ids.entry(&event.text).or_insert_with(|| {
                all.by_last.push(Vec::new());
                all.by_last.len() - 1
            });
            let ep = all.episodes.len() - 1;
            let run = &mut all.episodes[ep];
            all.by_last[id].push((ep, run.actions.len()));
            run.actions.push(id);
            run.rows.push(row);
        }
        all
    }

    // First matching window in each episode, anchored on its final action.
    fn lookup(&self, path: &[usize]) -> Vec<(usize, Option<usize>)> {
        let mut out = Vec::new();
        let mut prev = None;
        for &(ep, pos) in &self.by_last[*path.last().unwrap()] {
            let run = &self.episodes[ep];
            if prev != Some(ep) && run.actions[..=pos].ends_with(path) {
                prev = Some(ep);
                out.push((
                    run.rows[pos + 1 - path.len()],
                    run.rows.get(pos + 1).copied(),
                ));
            }
        }
        out
    }
}

pub(crate) fn measure(args: &Args, replay: &Replay) -> Result<()> {
    let root = tempfile::tempdir()?;
    let history = &replay.history;
    let (brain, ctx) = fixture(history, root.path())?;
    let start = Instant::now();
    let index = brain.workflow_index_with(
        Public,
        &ctx,
        "observation",
        "action",
        WorkflowConfig::latest_action(),
    )?;
    let build_ns = start.elapsed().as_nanos();
    let start = Instant::now();
    let control = Control::build(history);
    let control_build_ns = start.elapsed().as_nanos();
    let mut rows = Vec::new();
    let mut cold_ns = None;
    for q in &replay.queries {
        let mut cursor = index.cursor();
        let events = events(q)?;
        let valid = cursor.extend(&events)?;
        let mut checks = Vec::new();
        if valid {
            let actions: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    Action(a) => Some(*a),
                    _ => None,
                })
                .collect();
            let ids: Vec<_> = actions.iter().map(|a| control.ids[a]).collect();
            let mut seen = HashSet::new();
            for (i, &target) in actions.iter().enumerate().rev() {
                if !seen.insert(target) || i + 1 == actions.len() {
                    continue;
                }
                if cold_ns.is_none() {
                    let start = Instant::now();
                    std::hint::black_box(cursor.return_path(target).unwrap());
                    cold_ns = Some(start.elapsed().as_nanos());
                }
                let start = Instant::now();
                let hit = cursor.return_path(target).unwrap();
                let ns = start.elapsed().as_nanos();
                let mut sources: Vec<_> = hit.witnesses().collect();
                let materialized_ns = start.elapsed().as_nanos();
                let start = Instant::now();
                let mut expected = control.lookup(&ids[i..]);
                let control_ns = start.elapsed().as_nanos();
                ensure!(hit.span == actions.len() - i && hit.episodes() == expected.len());
                // Episode order in SQLite can differ from the replay file.
                sources.sort_unstable_by_key(|s| &s.prior[0].memory.key);
                expected.sort_unstable_by_key(|&(row, _)| &history[row].key);
                let mut returning = 0;
                let mut unfinished = 0;
                for (w, (row, next)) in sources.into_iter().zip(expected) {
                    let records = history[row..]
                        .iter()
                        .take_while(|r| r.episode == history[row].episode)
                        .take(next.map_or(usize::MAX, |n| n - row));
                    ensure!(records
                        .map(|r| &r.key)
                        .eq(w.prior.iter().map(|r| &r.memory.key)));
                    ensure!(next.map(|n| &history[n].key) == w.next.map(|s| &s.memory.key));
                    returning += usize::from(next.is_some_and(|n| history[n].text == target));
                    unfinished += usize::from(next.is_none());
                }
                ensure!(hit.returning() == returning && hit.unfinished() == unfinished);
                checks.push(json!({"span":hit.span,"episodes":hit.episodes(),
                    "returning":returning,"unfinished":unfinished,"ns":ns,"materialized_ns":materialized_ns,"control_ns":control_ns}));
            }
        }
        rows.push(json!({"key":q.key,"valid":valid,"checks":checks}));
    }
    let mut writer = BufWriter::new(std::fs::File::create_new(&args.output)?);
    writeln!(
        writer,
        "{}",
        json!({"queries":rows.len(),"build_ns":build_ns,
        "control_build_ns":control_build_ns,"cold_ns":cold_ns})
    )?;
    for row in rows {
        writeln!(writer, "{row}")?;
    }
    writer.flush()?;
    Ok(())
}
