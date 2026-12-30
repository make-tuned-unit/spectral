use super::*;
use crate::sqlite_store::encounter::EncounterMemory;

fn add(index: &mut EpisodeIndex, rows: &[&str]) {
    let ep = index.episodes.len();
    index.add(
        rows.iter()
            .enumerate()
            .map(|(i, text)| {
                let key = format!("{ep}/{i}");
                EncounterMemory {
                    id: key.clone(),
                    key,
                    content: text.to_string(),
                    created_at: None,
                    source: None,
                    visibility: "public".into(),
                }
            })
            .collect(),
    );
}

fn streamed(index: &EpisodeIndex, cues: &[&str], gap: usize) -> Vec<Vec<String>> {
    let mut paths = vec![];
    index.visit_pattern_fragment_paths(cues, gap, |path| {
        paths.push(path.matched().map(|m| m.key.clone()).collect());
        true
    });
    paths.sort();
    paths
}

#[test]
fn compare_every_length_and_aliasing_in_small_loops() {
    let mut index = EpisodeIndex::default();
    let history = [0, 1, 1, 2, 0, 2, 1, 0];
    let records = ["first rack 5", "second rack 6", "other rack 5"];
    add(&mut index, &history.map(|i| records[i]));
    for n in 2..=6 {
        for bits in 0..1 << n {
            let cues: Vec<_> = (0..n)
                .map(|i| {
                    if bits & (1 << i) == 0 {
                        "rack 73"
                    } else {
                        "rack 42"
                    }
                })
                .collect();
            for gap in 0..=3 {
                let mut oracle = Vec::new();
                for mask in 1usize..1 << history.len() {
                    if mask.count_ones() as usize != n {
                        continue;
                    }
                    let steps: Vec<_> = (0..history.len())
                        .filter(|i| mask & (1 << i) != 0)
                        .collect();
                    if steps[n - 1] - steps[0] + 1 > n + gap {
                        continue;
                    }
                    if (0..n).all(|i| {
                        (0..i).all(|j| {
                            (cues[i] == cues[j])
                                == ((history[steps[i]] == 1) == (history[steps[j]] == 1))
                        })
                    }) {
                        oracle.push(steps.iter().map(|s| format!("0/{s}")).collect::<Vec<_>>());
                    }
                }
                oracle.sort();
                let mut full = Vec::new();
                if let Some(r) = index.replay_pattern_fragments(&cues, gap) {
                    for e in r.episodes.iter().flat_map(|ep| &ep.endings) {
                        for p in e.paths() {
                            full.push(p.matched().map(|m| m.key.clone()).collect::<Vec<_>>());
                        }
                    }
                    assert_eq!(r.unique_path().is_some(), oracle.len() == 1);
                }
                full.sort();
                assert_eq!(oracle, full);
                assert_eq!(oracle, streamed(&index, &cues, gap));
                let ends = oracle
                    .iter()
                    .map(|p| p.last().unwrap())
                    .collect::<std::collections::BTreeSet<_>>();
                let result = index.pattern_fragment_location(&cues, gap);
                match result {
                    None => assert!(ends.is_empty()),
                    Some(FragmentLocation::Unique(r)) => {
                        assert_eq!(ends.len(), 1);
                        assert!(ends.contains(&r.unique_ending().unwrap().last().key));
                    }
                    Some(FragmentLocation::Ambiguous([a, b])) => {
                        assert!(
                            ends.len() > 1
                                && a != b
                                && ends.contains(&a.key)
                                && ends.contains(&b.key)
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn changing_a_binding_cannot_be_rescued_by_an_extraneous_number_or_a_literal_tag() {
    let mut index = EpisodeIndex::default();
    add(&mut index, &["rack 9 and 10", "exit 9"]);
    add(&mut index, &["rack <num>", "exit 9"]);
    add(&mut index, &["rack 9", "exit 8"]);
    add(&mut index, &["rack-9", "exit 9"]);
    let cues = ["rack 42", "exit 42"];
    assert!(index.pattern_fragment_location(&cues, 1).is_none());
    assert!(streamed(&index, &cues, 1).is_empty());
    let indexed = streamed(&index, &["rack-42", "exit 42"], 1);
    assert_eq!(indexed, vec![vec!["3/0", "3/1"]]);
    // The lazily built word and parameter catalogs must follow additions.
    add(&mut index, &["rack old 5", "gap", "exit 5"]);
    assert_eq!(streamed(&index, &cues, 1), vec![vec!["4/0", "4/2"]]);
    for invalid in [
        &["rack 42"][..],
        &["rack 42", "..."][..],
        &["rack 42"; 17][..],
    ] {
        assert!(streamed(&index, invalid, 1).is_empty());
        assert!(index.replay_pattern_fragments(invalid, 1).is_none());
    }
    assert!(streamed(&index, &cues, 17).is_empty());
}

#[test]
fn unstable_positions_are_resolved_before_reporting_a_unique_ending() {
    let mut index = EpisodeIndex::default();
    add(
        &mut index,
        &["old rack 1", "rack spare 2", "rack new 2", "check 2"],
    );
    let cues = ["rack 7", "check 7"];
    let replay = index.replay_pattern_fragments(&cues, 2).unwrap();
    assert!(replay.unique_path().is_none());
    let ending = replay.unique_ending().unwrap();
    assert_eq!(ending.paths().count(), 2);
    assert_eq!(
        streamed(&index, &cues, 2),
        vec![vec!["0/1", "0/3"], vec!["0/2", "0/3"]]
    );
    let other = ["rack 8", "check 7"];
    let path = index
        .replay_pattern_fragments(&other, 2)
        .unwrap()
        .unique_path()
        .unwrap();
    assert_eq!(path.matched().next().unwrap().key, "0/0");
    assert_eq!(
        path.variations[0].parameter_diffs,
        vec![("8".into(), "1".into())]
    );
    assert_eq!(path.omitted().count(), 2);
}

#[test]
fn narrow_and_full_grammars_agree_and_visitors_can_stop_early() {
    let mut index = EpisodeIndex::default();
    add(&mut index, &["arrêt 3", "server-3 paused"]);
    let wide = "rack 7 ".repeat(36);
    add(&mut index, &[&wide, "ok 7"]);
    let mut numbers = EpisodeIndex::default();
    add(&mut numbers, &["rack 3"; 32]);
    let mut count = 0;
    numbers.visit_pattern_fragment_paths(&["rack 14"; 16], 16, |_| {
        count += 1;
        count < 3
    });
    assert_eq!(count, 3);
    for cues in [["ARRÊT 88", "server-88"], [&wide, "ok 7"]] {
        assert_eq!(streamed(&index, &cues, 0).len(), 1);
        assert!(index
            .replay_pattern_fragments(&cues, 0)
            .unwrap()
            .unique_path()
            .is_some());
    }
}
