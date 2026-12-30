//! Partial text is evidence of a possible location only. A word can be
//! absent from the probe because it was omitted, including a negation.
use super::super::{FragmentWords, Position};
use super::{
    align, EncounterMemory, EpisodeIndex, Masks, ReplayEnding, ReplayEpisode, ReplayPath, MAX_STEPS,
};

/// One compatible placement of partial observations. Inspect the full
/// historical text before interpreting a shortened message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FragmentPath<'a>(pub(super) ReplayPath<'a>);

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

/// Evidence about the final record of a shortened sequence. A single
/// ending may still have several paths or contradict an observation.
#[derive(Debug, PartialEq, Eq)]
pub enum FragmentLocation<'a, T = FragmentReplay<'a>> {
    /// The complete replay (or turn map) for the sole possible ending.
    Unique(T),
    /// The first two distinct final records in snapshot order. These are
    /// witnesses of ambiguity, never a vote or an exhaustive list.
    Ambiguous([&'a EncounterMemory; 2]),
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
        let mut episodes = Vec::new();
        let mut current = Vec::new();
        let mut active = None;
        self.visit_fragments(observations, max_skipped, |episode, ending| {
            if active != Some(episode) {
                if !current.is_empty() {
                    episodes.push(group(std::mem::take(&mut current)));
                }
                // Most episodes have a single ending. Avoid reserving
                // four sets of path masks on the first push.
                current = Vec::with_capacity(1);
                active = Some(episode);
            }
            current.push(ending);
            true
        });
        if current.is_empty() {
            return None;
        }
        episodes.push(group(current));
        Some(FragmentReplay { episodes })
    }

    /// Check whether shortened messages have one possible final record.
    /// Applies [Self::replay_fragments] rules. Stops at two different
    /// endings, even within one episode. A unique answer has been checked
    /// against the whole candidate set and includes all earlier placements.
    /// Invalid observations and no match both return None.
    pub fn fragment_location(
        &self,
        observations: &[&str],
        max_skipped: usize,
    ) -> Option<FragmentLocation<'_>> {
        let mut first = None;
        let mut second = None;
        self.visit_fragments(observations, max_skipped, |_, ending| {
            if first.is_some() {
                second = Some(ending.last());
                return false;
            }
            first = Some(ending);
            true
        });
        let first = first?;
        Some(match second {
            Some(other) => FragmentLocation::Ambiguous([first.last(), other]),
            None => FragmentLocation::Unique(FragmentReplay {
                episodes: vec![group(vec![first])],
            }),
        })
    }

    // Both consumers use exactly the same endpoint order and verification.
    fn visit_fragments<'a>(
        &'a self,
        observations: &[&str],
        max_skipped: usize,
        mut visit: impl FnMut(usize, FragmentEnding<'a>) -> bool,
    ) {
        if !(2..=MAX_STEPS).contains(&observations.len())
            || max_skipped > MAX_STEPS
            || observations.iter().any(|text| text.trim_start().is_empty())
        {
            return;
        }
        let words = self
            .fragments
            .get_or_init(|| FragmentWords::build(&self.episodes));
        let last = observations.len() - 1;
        let mut rarest: Option<(usize, &[Position])> = None;
        // One buffer for all the words. Bounds restart at each message.
        let mut tokens = Vec::with_capacity(4 * observations.len());
        let mut starts = [0; MAX_STEPS + 1];
        for (i, text) in observations.iter().enumerate() {
            let mut next = 0;
            for token in text.split_whitespace() {
                let Some(positions) = words.positions(token, &mut next) else {
                    return;
                };
                if rarest.is_none_or(|(_, old)| positions.len() <= old.len()) {
                    rarest = Some((i, positions));
                }
                tokens.push(token);
            }
            starts[i + 1] = tokens.len();
        }
        let Some((offset, anchors)) = rarest else {
            return;
        };
        let probe = |i: usize| &tokens[starts[i]..starts[i + 1]];
        // Repeated boilerplate across runs has the same byte-verified
        // literal ID. Remember one hit and one miss per cue in this query.
        let mut hits = [usize::MAX; MAX_STEPS];
        let mut misses = [usize::MAX; MAX_STEPS];
        self.visit_anchors(anchors, offset, last, max_skipped, |episode, end| {
            let history = &self.episodes[episode];
            let mut matches = |step: usize, cue: usize| {
                if anchors.len() < 8 {
                    return contains(&history[step].content, probe(cue));
                }
                let id = self.literals.row(episode)[step];
                if hits[cue] == id {
                    return true;
                }
                if misses[cue] == id {
                    return false;
                }
                let found = contains(&history[step].content, probe(cue));
                if found {
                    hits[cue] = id;
                } else {
                    misses[cue] = id;
                }
                found
            };
            // A posting alone can never establish an ordered word match.
            if !matches(end, last) {
                return true;
            }
            let Some(bounds) = align(history, end, observations.len(), max_skipped, &mut matches)
            else {
                return true;
            };
            let choices = bounds.choices(|cue, first, j| {
                first == j || contains(&bounds.span[j].content, probe(cue))
            });
            visit(episode, FragmentEnding { bounds, choices })
        });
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
                        let mut endings = replay
                            .iter()
                            .flat_map(|r| &r.episodes)
                            .flat_map(|run| &run.endings)
                            .map(|end| end.last());
                        match history.fragment_location(&probes, skipped) {
                            None => assert!(replay.is_none()),
                            Some(FragmentLocation::Unique(only)) => {
                                assert!(only.unique_ending().is_some());
                                assert_eq!(Some(&only), replay.as_ref());
                            }
                            Some(FragmentLocation::Ambiguous([one, two])) => {
                                assert_eq!(Some(one), endings.next());
                                assert_eq!(Some(two), endings.next());
                                assert_ne!(one.id, two.id);
                            }
                        }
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
    fn late_witnesses_and_repeated_words_survive_position_bounds() {
        let mut history = EpisodeIndex::default();
        // All the distractors contain both words. Many reuse the same
        // literal ID. Their order or multiplicity is wrong.
        for i in 0..32 {
            history.add(vec![
                row(i * 2, if i == 0 { "a b a" } else { "a a b" }),
                row(i * 2 + 1, "close now"),
            ]);
        }
        let probes = ["a b a", "close"];
        let Some(FragmentLocation::Unique(one)) = history.fragment_location(&probes, 0) else {
            panic!("only the first run fits");
        };
        assert_eq!(one.unique_ending().unwrap().last().key, "1");
        history.add(vec![row(64, "a b a"), row(65, "close now")]);
        let Some(FragmentLocation::Ambiguous([a, b])) = history.fragment_location(&probes, 0)
        else {
            panic!("the last candidate is the second witness");
        };
        assert_eq!((a.key.as_str(), b.key.as_str()), ("1", "65"));
    }

    #[test]
    fn loops_distinguish_final_records_from_paths() {
        let mut history = EpisodeIndex::default();
        history.add(vec![
            row(0, "begin again"),
            row(1, "begin again"),
            row(2, "ready now"),
            row(3, "ready now"),
            row(4, "ready now"),
        ]);
        // One location can be reached in multiple ways. Two locations
        // can also be in the same episode and have identical text.
        let probes = ["begin", "ready"];
        let Some(FragmentLocation::Ambiguous([a, b])) = history.fragment_location(&probes, 2)
        else {
            panic!("two distinct final records are enough");
        };
        assert_eq!((a.key.as_str(), b.key.as_str()), ("2", "3"));
        assert_eq!(
            history.replay_fragments(&probes, 2).unwrap().episodes[0]
                .endings
                .len(),
            3
        );
        // The consumer itself stops even though more candidates exist.
        let mut visits = 0;
        history.visit_fragments(&probes, 2, |_, _| {
            visits += 1;
            visits < 2
        });
        assert_eq!(visits, 2);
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
        assert!(history.fragment_location(&["Ash", "prêt"], 17).is_none());
        assert!(history.fragment_location(&["Ash", "  "], 0).is_none());
        assert!(history.fragment_location(&["Ash"; 17], 0).is_none());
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
                    let Some(FragmentLocation::Unique(replay)) =
                        history.fragment_location(&probes, 16)
                    else {
                        panic!("many paths to one final record");
                    };
                    assert_eq!(replay, history.replay_fragments(&probes, 16).unwrap());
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
