//! Partial text is evidence of a possible location only. A word can be
//! absent from the probe because it was omitted, including a negation.
use super::super::{FragmentWords, Position};
use super::{
    align, EncounterMemory, EpisodeIndex, Masks, ReplayEnding, ReplayEpisode, ReplayPath, MAX_STEPS,
};

/// One compatible placement of partial observations. Inspect the full
/// historical text before interpreting a shortened message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FragmentPath<'a>(ReplayPath<'a>);

impl<'a> FragmentPath<'a> {
    /// Original records, one per probe, in observation order.
    pub fn matched(self) -> impl Iterator<Item = &'a EncounterMemory> {
        self.0.matched()
    }

    /// Historical records skipped between observations and the index of
    /// the observation immediately after each gap.
    pub fn omitted(self) -> impl Iterator<Item = (usize, &'a EncounterMemory)> {
        self.0.omitted()
    }

    /// Later historical records. This is neither a prediction nor feedback.
    pub fn following(self) -> &'a [EncounterMemory] {
        self.0.following()
    }
}

/// One possible final position, even if earlier observations fit several
/// places. The masks refer only to historical positions, never probe text.
#[derive(Debug, PartialEq, Eq)]
pub struct FragmentEnding<'a> {
    bounds: ReplayEnding<'a>,
    choices: [u32; MAX_STEPS],
}

impl<'a> FragmentEnding<'a> {
    /// Source record at this position.
    pub fn last(&self) -> &'a EncounterMemory {
        self.bounds.last()
    }

    /// Later records in the same prior episode.
    pub fn following(&self) -> &'a [EncounterMemory] {
        self.bounds.following()
    }

    /// Positions shared by all placements at this ending. A fixed source
    /// still need not say the same thing as the fragment.
    pub fn fixed_records(&self) -> impl Iterator<Item = Option<&'a EncounterMemory>> {
        self.bounds.fixed_records()
    }

    /// A single placement of records. Within a record, the same word can
    /// appear more than once. No unique within-record offset is inferred.
    pub fn unique_path(&self) -> Option<FragmentPath<'a>> {
        self.bounds.unique_path().map(FragmentPath)
    }

    /// Enumerate compatible record placements lazily. A loop can have many.
    pub fn paths(&self) -> impl Iterator<Item = FragmentPath<'a>> + '_ {
        Masks::new(self.choices, self.bounds.earliest)
            .map(|mask| FragmentPath(self.bounds.path(mask)))
    }
}

/// All compatible historical runs. Positions are grouped by episode.
/// The outcomes describe actual successors, including conflict or absence.
/// Partial-text matches never contribute votes to exact or pattern history.
#[derive(Debug, PartialEq, Eq)]
pub struct FragmentReplay<'a> {
    pub episodes: Vec<ReplayEpisode<'a, FragmentEnding<'a>>>,
}

impl<'a> FragmentReplay<'a> {
    /// The only possible historical ending under these word and gap rules.
    pub fn unique_ending(&self) -> Option<&FragmentEnding<'a>> {
        let [episode] = self.episodes.as_slice() else {
            return None;
        };
        let [end] = episode.endings.as_slice() else {
            return None;
        };
        Some(end)
    }

    /// Return a placement only when every record position is fixed.
    pub fn unique_path(&self) -> Option<FragmentPath<'a>> {
        self.unique_ending()?.unique_path()
    }
}

fn contains(record: &str, probe: &[&str]) -> bool {
    let mut tokens = record.split_whitespace();
    probe.iter().all(|&word| tokens.any(|token| token == word))
}

impl EpisodeIndex {
    /// Locate 2–16 shortened messages. Every whitespace-delimited token
    /// must occur byte for byte and in order in its own historical record.
    /// Extra words may occur anywhere in that record. At most 16 whole
    /// historical records can be skipped between the observations in total.
    ///
    /// All matching episodes are retained. A match does not establish
    /// semantic agreement. Inspect the original wording, especially omitted
    /// negations, values and speaker labels. The first valid call builds a
    /// word index shared by subsequent probes on this snapshot.
    pub fn replay_fragments(
        &self,
        observations: &[&str],
        max_skipped: usize,
    ) -> Option<FragmentReplay<'_>> {
        if !(2..=MAX_STEPS).contains(&observations.len())
            || max_skipped > MAX_STEPS
            || observations.iter().any(|text| text.trim().is_empty())
        {
            return None;
        }
        let words = self
            .fragments
            .get_or_init(|| FragmentWords::build(&self.episodes));
        let last = observations.len() - 1;
        let mut rarest: Option<(usize, &[Position])> = None;
        let mut probes = Vec::with_capacity(observations.len());
        for (i, text) in observations.iter().enumerate() {
            let probe: Vec<_> = text.split_whitespace().collect();
            for token in &probe {
                let positions = words.positions(token)?;
                // Prefer later anchors at equal frequency to shorten the walk.
                if rarest.is_none_or(|(_, old)| positions.len() <= old.len()) {
                    rarest = Some((i, positions));
                }
            }
            probes.push(probe);
        }
        let (offset, anchors) = rarest?;
        let mut episodes = Vec::new();
        let mut current = Vec::new();
        let mut active = None;
        self.visit_anchors(anchors, offset, last, max_skipped, |episode, end| {
            let history = &self.episodes[episode];
            let matches = |step: usize, cue: usize| contains(&history[step].content, &probes[cue]);
            // Hash collisions may widen the scan. Even an anchor on the
            // final record must pass a full ordered word check.
            if !matches(end, last) {
                return true;
            }
            let Some(bounds) = align(history, end, probes.len(), max_skipped, matches) else {
                return true;
            };
            let choices = bounds.choices(|cue, first, j| {
                first == j || contains(&bounds.span[j].content, &probes[cue])
            });
            if active != Some(episode) {
                if !current.is_empty() {
                    episodes.push(group(std::mem::take(&mut current)));
                }
                active = Some(episode);
            }
            current.push(FragmentEnding { bounds, choices });
            true
        });
        if current.is_empty() {
            return None;
        }
        episodes.push(group(current));
        Some(FragmentReplay { episodes })
    }
}

fn group(ends: Vec<FragmentEnding<'_>>) -> ReplayEpisode<'_, FragmentEnding<'_>> {
    ReplayEpisode::group(ends, |end| end.following().first())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(n: usize, content: &str) -> EncounterMemory {
        EncounterMemory {
            id: n.to_string(),
            key: n.to_string(),
            content: content.to_owned(),
            created_at: None,
            source: None,
            visibility: "public".into(),
        }
    }

    #[test]
    fn every_short_fragment_path_agrees_with_all_subsets() {
        // Word membership alone cannot tell the first two records apart.
        // Short and long probes for the same position need different masks.
        let texts = ["a b", "b a", "a x a", "b"];
        let cues = ["a", "b", "a b", "b a", "a a"];
        let mut history = EpisodeIndex::default();
        for i in 0..64 {
            history.add(
                (0..6)
                    .map(|j| row(i * 6 + j, texts[(i >> j) % 4]))
                    .collect(),
            );
        }
        // Enumerate possible locations independently of hashes or rare anchors.
        for first in cues {
            for second in cues {
                for third in cues {
                    let probes = [first, second, third];
                    for skipped in [0, 1, 3] {
                        let mut expected = Vec::new();
                        for rows in &history.episodes {
                            for a in 0..4 {
                                for b in a + 1..5 {
                                    for c in b + 1..6 {
                                        if c - a > 2 + skipped {
                                            continue;
                                        }
                                        let path = [&rows[a], &rows[b], &rows[c]];
                                        if path.iter().zip(probes).all(|(r, p)| match p {
                                            "a" => r.content != "b",
                                            "b" => r.content != "a x a",
                                            "a a" => r.content == "a x a",
                                            _ => r.content == p,
                                        }) {
                                            expected.push(path.map(|r| r.id.as_str()));
                                        }
                                    }
                                }
                            }
                        }
                        let replay = history.replay_fragments(&probes, skipped);
                        let mut found = Vec::new();
                        if let Some(replay) = replay {
                            for run in replay.episodes {
                                for end in run.endings {
                                    let paths: Vec<_> = end.paths().collect();
                                    assert_eq!(end.unique_path().is_some(), paths.len() == 1);
                                    for (i, fixed) in end.fixed_records().enumerate() {
                                        let candidate = paths[0].matched().nth(i).unwrap();
                                        assert_eq!(
                                            fixed,
                                            paths
                                                .iter()
                                                .all(|p| p.matched().nth(i) == Some(candidate))
                                                .then_some(candidate)
                                        );
                                    }
                                    for p in paths {
                                        assert!(p.omitted().count() <= skipped);
                                        let triple: [&str; 3] = p
                                            .matched()
                                            .map(|r| r.id.as_str())
                                            .collect::<Vec<_>>()
                                            .try_into()
                                            .unwrap();
                                        found.push(triple);
                                    }
                                }
                            }
                        }
                        found.sort_unstable();
                        expected.sort_unstable();
                        assert_eq!(found, expected, "{probes:?}, budget {skipped}");
                    }
                }
            }
        }
    }

    #[test]
    fn boundaries_multiplicity_and_case_are_literal() {
        let mut history = EpisodeIndex::default();
        history.add(vec![
            row(0, "Ash\u{2003}lost a token"),
            row(1, "état 42 prêt"),
            row(2, "review"),
        ]);
        let check = |first: &str, last: &str| history.replay_fragments(&[first, last], 0);
        let good = check("Ash token", "état prêt")
            .unwrap()
            .unique_path()
            .unwrap();
        assert_eq!(good.following()[0].content, "review");
        for bad in [
            "",
            " ",
            "ash token",
            "token Ash",
            "Ash to",
            "token token",
            "ASH",
        ] {
            assert!(check(bad, "état").is_none());
        }
        assert!(check("Ash", "État").is_none());
        assert!(check("Ash", "4").is_none());
        assert!(history.replay_fragments(&["Ash"], 0).is_none());
        assert!(history.replay_fragments(&["Ash"; 17], 0).is_none());
        assert!(history.replay_fragments(&["Ash", "prêt"], 17).is_none());
        // Appending invalidates the lazy postings. Equal texts in a second
        // episode must invalidate the previous unique location as well.
        history.add(vec![row(3, "Ash lost a token"), row(4, "état prêt")]);
        let result = history.replay_fragments(&["Ash", "prêt"], 0).unwrap();
        assert_eq!(result.episodes.len(), 2);
        assert!(result.unique_ending().is_none());
    }

    #[test]
    fn large_loops_and_concurrent_first_probes_are_bounded() {
        let mut history = EpisodeIndex::default();
        history.add(
            (0..32)
                .map(|i| row(i, if i == 31 { "end now" } else { "pulse pulse" }))
                .collect(),
        );
        let mut probes = ["pulse"; 16];
        probes[15] = "end";
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    let replay = history.replay_fragments(&probes, 16).unwrap();
                    let only = replay.unique_ending().unwrap();
                    assert!(only.unique_path().is_none());
                    assert_eq!(only.paths().take(2).count(), 2);
                    assert_eq!(only.fixed_records().flatten().count(), 1);
                    assert_eq!(only.last().key, "31");
                });
            }
        });
    }
}
