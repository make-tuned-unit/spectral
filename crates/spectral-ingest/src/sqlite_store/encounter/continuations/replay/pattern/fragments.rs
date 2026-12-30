//! A clipped template can omit words, but every parameter must be retained.
//! Membership in a posting only nominates a possible observation.
use super::super::{align, FragmentLocation, FragmentPath};
use super::{
    normalize_template, Arc, EpisodeIndex, ParameterRule, PatternEnding, PatternPath, Patterns,
    Query, ReplayEpisode, MAX_STEPS,
};

/// Possible prior placements under word deletion and consistent relabeling.
/// The words may omit important context, including negation. Inspect the
/// original records and parameter differences before interpreting a match.
#[derive(Debug)]
pub struct PatternFragmentReplay<'a> {
    pub episodes: Vec<ReplayEpisode<'a, PatternEnding<'a>>>,
}

impl<'a> PatternFragmentReplay<'a> {
    /// A sole possible endpoint can have multiple placements in a loop.
    pub fn unique_ending(&self) -> Option<&PatternEnding<'a>> {
        let [run] = self.episodes.as_slice() else {
            return None;
        };
        let [end] = run.endings.as_slice() else {
            return None;
        };
        Some(end)
    }

    /// A single compatible placement of the records, including differences.
    pub fn unique_path(&self) -> Option<PatternPath<'a>> {
        self.unique_ending()?.unique_path()
    }
}

fn group(ends: Vec<PatternEnding<'_>>) -> ReplayEpisode<'_, PatternEnding<'_>> {
    ReplayEpisode::group(ends, |e| e.following().first())
}

enum Visit<'v, 'a> {
    Evidence(&'v mut dyn FnMut(usize, PatternEnding<'a>) -> bool),
    Paths(&'v mut dyn FnMut(FragmentPath<'a>) -> bool),
}

// Already tokenized lowercase words and decimal IDs have the same
// normalization under the full grammar. Use borrowed slices until we need
// an explanation or a search over multiple substitutions. Anything else,
// including mixed tokens, punctuation and larger windows, takes the full path.
struct Simple<'q> {
    words: [&'q str; 64],
    starts: [usize; MAX_STEPS + 1],
    counts: [usize; MAX_STEPS],
    values: [&'q str; MAX_STEPS],
}

impl<'q> Simple<'q> {
    fn parse(observations: &[&'q str]) -> Option<Self> {
        let mut out = Self {
            words: [""; 64],
            starts: [0; MAX_STEPS + 1],
            counts: [0; MAX_STEPS],
            values: [""; MAX_STEPS],
        };
        let (mut words, mut values) = (0, 0);
        for (i, text) in observations.iter().enumerate() {
            for token in text.split_ascii_whitespace() {
                *out.words.get_mut(words)? = if token.bytes().all(|b| b.is_ascii_lowercase()) {
                    token
                } else if token.bytes().all(|b| b.is_ascii_digit()) {
                    *out.values.get_mut(values)? = token;
                    values += 1;
                    out.counts[i] += 1;
                    "<num>"
                } else {
                    return None;
                };
                words += 1;
            }
            if words == out.starts[i] {
                return None;
            }
            out.starts[i + 1] = words;
        }
        Some(out)
    }

    fn accepts(&self, mask: u32, row: &[usize], parameters: &[Box<[usize]>]) -> bool {
        let mut seen = [0; MAX_STEPS];
        for (i, &symbol) in super::bits(mask)
            .flat_map(|j| parameters[row[j]].iter())
            .enumerate()
        {
            // The word matcher has already checked the number of slots.
            for (j, &other) in seen[..i].iter().enumerate() {
                if (other == symbol) != (self.values[j] == self.values[i]) {
                    return false;
                }
            }
            seen[i] = symbol;
        }
        true
    }
}

fn query(observations: &[&str]) -> Arc<Query> {
    let steps = observations
        .iter()
        .map(|&s| (s.to_owned(), normalize_template(s)))
        .collect();
    Arc::new(Query::new(steps, ParameterRule::OneToOne))
}

impl EpisodeIndex {
    /// Locate 2–16 normalized observations in a complete episode catalogue.
    /// Within each record ordinary words may be missing. All parameter slots
    /// must remain in order, with the same normalized types and stems. Require
    /// one consistent bijection of their values throughout each placement.
    /// Permit 0–16 omitted records in total between the observations.
    ///
    /// Use only when the sensor preserves every parameter. A changed quantity,
    /// a missing negation or similar text can still change the meaning.
    /// No result is evidence of identity, success or actual use.
    pub fn replay_pattern_fragments(
        &self,
        observations: &[&str],
        max_skipped: usize,
    ) -> Option<PatternFragmentReplay<'_>> {
        let mut episodes = Vec::new();
        let mut active = None;
        let mut ends = Vec::new();
        self.visit_pattern_fragments(observations, max_skipped, |episode, end| {
            if active != Some(episode) {
                if !ends.is_empty() {
                    episodes.push(group(std::mem::take(&mut ends)));
                }
                active = Some(episode);
                ends = Vec::with_capacity(1);
            }
            ends.push(end);
            true
        });
        if ends.is_empty() {
            return None;
        }
        episodes.push(group(ends));
        Some(PatternFragmentReplay { episodes })
    }

    /// Same matching rules as [Self::replay_pattern_fragments]. Stop at
    /// the second verified ending. A sole ending retains all its paths.
    pub fn pattern_fragment_location(
        &self,
        observations: &[&str],
        max_skipped: usize,
    ) -> Option<FragmentLocation<'_, PatternFragmentReplay<'_>>> {
        let mut first = None;
        let mut second = None;
        self.visit_pattern_fragments(observations, max_skipped, |_, end| {
            if first.is_none() {
                first = Some(end);
                true
            } else {
                second = Some(end.last());
                false
            }
        });
        let end = first?;
        Some(match second {
            Some(other) => FragmentLocation::Ambiguous([end.last(), other]),
            None => FragmentLocation::Unique(PatternFragmentReplay {
                episodes: vec![group(vec![end])],
            }),
        })
    }

    /// Stream the placements from [Self::replay_pattern_fragments] without
    /// building explanation objects. Return false to stop. A loop can produce
    /// many placements at the same ending. For uniqueness use
    /// [Self::pattern_fragment_location]. The visitor sees no paths for
    /// invalid inputs or an impossible window.
    pub fn visit_pattern_fragment_paths<'a>(
        &'a self,
        observations: &[&str],
        max_skipped: usize,
        mut visit: impl FnMut(FragmentPath<'a>) -> bool,
    ) {
        self.search_pattern_fragments(observations, max_skipped, Visit::Paths(&mut visit))
    }

    fn visit_pattern_fragments<'a>(
        &'a self,
        observations: &[&str],
        max_skipped: usize,
        mut visit: impl FnMut(usize, PatternEnding<'a>) -> bool,
    ) {
        self.search_pattern_fragments(observations, max_skipped, Visit::Evidence(&mut visit))
    }

    fn search_pattern_fragments<'a>(
        &'a self,
        observations: &[&str],
        max_skipped: usize,
        mut visit: Visit<'_, 'a>,
    ) {
        let n = observations.len();
        if !(2..=MAX_STEPS).contains(&n) || max_skipped > MAX_STEPS {
            return;
        }
        let simple = match visit {
            Visit::Paths(_) => Simple::parse(observations),
            Visit::Evidence(_) => None,
        };
        let mut inputs = simple.is_none().then(|| query(observations));
        if inputs
            .as_ref()
            .is_some_and(|q| q.steps.iter().any(|(_, s)| s.template.is_empty()))
        {
            return;
        }
        let patterns = self
            .patterns
            .get_or_init(|| Patterns::build(&self.literals, &self.episodes));
        let parameters = patterns.parameters(&self.literals, &self.episodes);
        let index = patterns.slot_words(&self.literals, parameters);
        let mut words = Vec::with_capacity(8 * n);
        let mut starts = [0; MAX_STEPS + 1];
        let mut counts = [0; MAX_STEPS];
        let mut anchor = None;
        let mut fewest = usize::MAX;
        for i in 0..n {
            let mut add = |word: &str, count| {
                let (id, hits) = index.lookup(word, count)?;
                if hits.len() <= fewest {
                    fewest = hits.len();
                    anchor = Some((i, hits));
                }
                words.push(id);
                Some(())
            };
            if let Some(s) = &simple {
                counts[i] = s.counts[i];
                for &word in &s.words[s.starts[i]..s.starts[i + 1]] {
                    if add(word, counts[i]).is_none() {
                        return;
                    }
                }
            } else {
                let step = &inputs.as_ref().unwrap().steps[i].1;
                counts[i] = step.parameters.len();
                for word in step.template.split_whitespace() {
                    if add(word, counts[i]).is_none() {
                        return;
                    }
                }
            }
            starts[i + 1] = words.len();
        }
        let Some((offset, anchors)) = anchor else {
            return;
        };
        // Literals escape '<'. Every placeholder in the cue must therefore
        // match a placeholder, and equal counts ensure none can be skipped.
        let matches = |id: usize, cue: usize| {
            parameters[id].len() == counts[cue]
                && index.covers(patterns.pattern(id), &words[starts[cue]..starts[cue + 1]])
        };
        self.visit_anchors(anchors, offset, n - 1, max_skipped, |episode, end| {
            let literals = self.literals.row(episode);
            if !matches(literals[end], n - 1) {
                return true;
            }
            let Some(bounds) = align(&self.episodes[episode], end, n, max_skipped, |j, i| {
                matches(literals[j], i)
            }) else {
                return true;
            };
            let row = &literals[end + 1 - bounds.span.len()..=end];
            if let (Some(s), Visit::Paths(emit)) = (&simple, &mut visit) {
                if bounds.earliest == bounds.latest {
                    return !s.accepts(bounds.earliest, row, parameters)
                        || emit(FragmentPath(bounds.path(bounds.earliest)));
                }
            }
            let inputs = inputs.get_or_insert_with(|| query(observations));
            let fragment_choices = (bounds.earliest != bounds.latest)
                .then(|| Box::new(bounds.choices(|cue, _, j| matches(row[j], cue))));
            let candidate = PatternEnding {
                bounds,
                row,
                parameters,
                patterns,
                inputs: Arc::clone(inputs),
                single: None,
                fragment_choices,
            };
            let Some(found) = candidate.verified() else {
                return true;
            };
            match &mut visit {
                Visit::Evidence(emit) => emit(episode, found),
                Visit::Paths(emit) => found
                    .placements()
                    .all(|mask| emit(FragmentPath(bounds.path(mask)))),
            }
        });
    }
}

#[cfg(test)]
mod tests;
