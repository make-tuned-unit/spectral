//! A message already belongs to the snapshot. Keep positions, not another
//! copy of the entire message. A hash only locates possible matches. The
//! representative record decides equality, including on a hash collision.
use super::{template_only, EncounterMemory, Position};
use hashbrown::{DefaultHashBuilder, HashTable};
use std::collections::HashMap;
use std::hash::BuildHasher;
use std::sync::{Arc, OnceLock};

mod slot_words;
use slot_words::SlotWords;

#[derive(Default)]
enum Positions {
    #[default]
    Empty,
    One(Position),
    Several(Vec<Position>),
}

impl Positions {
    fn push(&mut self, p: Position) {
        match self {
            Self::Empty => *self = Self::One(p),
            Self::One(first) => *self = Self::Several(vec![*first, p]),
            Self::Several(list) => list.push(p),
        }
    }

    fn rows(&self) -> &[Position] {
        match self {
            Self::Empty => &[],
            Self::One(p) => std::slice::from_ref(p),
            Self::Several(list) => list,
        }
    }
}

// Min and max word offsets over the entire snapshot are necessary bounds,
// never proof of a match. Repetitions update the bounds even though a
// position appears just once. Hash collisions only widen the bounds.
struct FragmentTerm {
    hash: u64,
    first: u32,
    last: u32,
    positions: Positions,
}

#[derive(Default)]
pub(super) struct FragmentWords {
    hashes: DefaultHashBuilder,
    words: HashTable<FragmentTerm>,
}

impl FragmentWords {
    pub(super) fn build(episodes: &[Vec<EncounterMemory>]) -> Self {
        let mut index = Self::default();
        for (episode, history) in episodes.iter().enumerate() {
            for (end, record) in history.iter().enumerate() {
                for (offset, token) in record.content.split_whitespace().enumerate() {
                    let offset = u32::try_from(offset).unwrap_or(u32::MAX);
                    let hash = index.hashes.hash_one(token);
                    let term = index
                        .words
                        .entry(hash, |t| t.hash == hash, |t| t.hash)
                        .or_insert_with(|| FragmentTerm {
                            hash,
                            first: offset,
                            last: offset,
                            positions: Positions::Empty,
                        })
                        .into_mut();
                    term.first = term.first.min(offset);
                    term.last = term.last.max(offset);
                    if !term
                        .positions
                        .rows()
                        .last()
                        .is_some_and(|p| p.episode == episode && p.end == end)
                    {
                        term.positions.push(Position { episode, end });
                    }
                }
            }
        }
        index
    }

    /// Advance a lower bound for the next token's ordinal within one
    /// record. Saturation can admit extra candidates but cannot lose one.
    pub(super) fn positions(&self, word: &str, next: &mut u32) -> Option<&[Position]> {
        let hash = self.hashes.hash_one(word);
        let term = self.words.find(hash, |t| t.hash == hash)?;
        if *next > term.last {
            return None;
        }
        *next = term.first.max(*next).saturating_add(1);
        Some(term.positions.rows())
    }
}

struct Term {
    hash: u64,
    occurrences: Positions,
}

impl Term {
    fn text<'a>(&self, episodes: &'a [Vec<EncounterMemory>]) -> &'a str {
        let first = self.occurrences.rows()[0];
        &episodes[first.episode][first.end].content
    }
}

/// IDs are assigned in episode order and never depend on table iteration.
#[derive(Default)]
pub(super) struct Literals {
    // Only a per-snapshot lookup hint. A hit always needs exact bytes.
    // These values never become an identity, a rank or a stored fingerprint.
    hashes: DefaultHashBuilder,
    ids: HashTable<usize>,
    terms: Vec<Term>,
    sequence: Vec<Vec<usize>>,
}

impl Literals {
    pub(super) fn append(&mut self, episodes: &[Vec<EncounterMemory>]) {
        let episode = self.sequence.len();
        let mut row = Vec::with_capacity(episodes[episode].len());
        for (end, event) in episodes[episode].iter().enumerate() {
            let hash = self.hashes.hash_one(&event.content);
            row.push(self.insert(hash, episodes, Position { episode, end }));
        }
        self.sequence.push(row);
    }

    fn insert(&mut self, hash: u64, episodes: &[Vec<EncounterMemory>], at: Position) -> usize {
        let text = &episodes[at.episode][at.end].content;
        let entry = self.ids.entry(
            hash,
            |&id| self.terms[id].text(episodes) == text,
            |&id| self.terms[id].hash,
        );
        let id = *entry
            .or_insert_with(|| {
                let id = self.terms.len();
                self.terms.push(Term {
                    hash,
                    occurrences: Positions::Empty,
                });
                id
            })
            .get();
        self.terms[id].occurrences.push(at);
        id
    }

    fn find(&self, hash: u64, episodes: &[Vec<EncounterMemory>], text: &str) -> Option<usize> {
        self.ids
            .find(hash, |&id| self.terms[id].text(episodes) == text)
            .copied()
    }

    pub(super) fn id(&self, episodes: &[Vec<EncounterMemory>], text: &str) -> Option<usize> {
        self.find(self.hashes.hash_one(text), episodes, text)
    }

    pub(super) fn positions(&self, id: usize) -> &[Position] {
        self.terms[id].occurrences.rows()
    }

    pub(super) fn row(&self, episode: usize) -> &[usize] {
        &self.sequence[episode]
    }
}

/// Built on the first structural comparison. Normalize each distinct
/// literal once, retain each template once and share the literal sequence.
#[derive(Default)]
pub(super) struct Patterns {
    lookup: HashMap<Arc<str>, usize>,
    names: Vec<Arc<str>>,
    by_literal: Vec<usize>,
    occurrences: Vec<Positions>,
    parameters: OnceLock<Vec<Box<[usize]>>>,
    slot_words: OnceLock<SlotWords>,
}

impl Patterns {
    pub(super) fn build(literals: &Literals, episodes: &[Vec<EncounterMemory>]) -> Self {
        let mut out = Self {
            by_literal: Vec::with_capacity(literals.terms.len()),
            ..Self::default()
        };
        for term in &literals.terms {
            let label = template_only(term.text(episodes));
            let id = if let Some(&id) = out.lookup.get(label.as_str()) {
                id
            } else {
                let id = out.names.len();
                let name = Arc::<str>::from(label);
                out.lookup.insert(Arc::clone(&name), id);
                out.names.push(name);
                out.occurrences.push(Positions::Empty);
                id
            };
            out.by_literal.push(id);
        }
        // Posting lists must stay in chronological order, even if several
        // literals in a loop collapse onto the same structural pattern.
        for (episode, row) in literals.sequence.iter().enumerate() {
            for (end, &literal) in row.iter().enumerate() {
                out.occurrences[out.by_literal[literal]].push(Position { episode, end });
            }
        }
        out
    }

    // Local symbols for equality only. Build on demand for a one-to-one
    // comparison, without retaining another copy of each parameter string.
    pub(super) fn parameters(
        &self,
        literals: &Literals,
        episodes: &[Vec<EncounterMemory>],
    ) -> &[Box<[usize]>] {
        self.parameters.get_or_init(|| {
            let mut symbols = HashMap::new();
            literals
                .terms
                .iter()
                .map(|term| {
                    super::normalize_template(term.text(episodes))
                        .parameters
                        .into_iter()
                        .map(|value| {
                            let id = symbols.len();
                            *symbols.entry(value).or_insert(id)
                        })
                        .collect()
                })
                .collect()
        })
    }

    pub(super) fn slot_words(
        &self,
        literals: &Literals,
        parameters: &[Box<[usize]>],
    ) -> &SlotWords {
        self.slot_words
            .get_or_init(|| SlotWords::build(self, literals, parameters))
    }

    pub(super) fn id(&self, name: &str) -> Option<usize> {
        self.lookup.get(name).copied()
    }

    pub(super) fn positions(&self, id: usize) -> &[Position] {
        self.occurrences[id].rows()
    }

    pub(super) fn pattern(&self, literal: usize) -> usize {
        self.by_literal[literal]
    }

    pub(super) fn name(&self, literal: usize) -> &str {
        &self.names[self.pattern(literal)]
    }
}

#[cfg(test)]
mod tests {
    use super::super::EpisodeIndex;
    use super::*;

    fn episode(n: usize, texts: &[&str]) -> Vec<EncounterMemory> {
        texts
            .iter()
            .enumerate()
            .map(|(i, &text)| {
                let key = format!("e{n}-{i}");
                EncounterMemory {
                    id: key.clone(),
                    key,
                    content: text.to_owned(),
                    created_at: None,
                    source: None,
                    visibility: "public".to_owned(),
                }
            })
            .collect()
    }

    #[test]
    fn even_a_shared_table_hash_requires_byte_equality() {
        let episodes = [episode(0, &["retry", "Retry", "retry", " retry", "Retry"])];
        let mut table = Literals::default();
        let insert =
            |table: &mut Literals, end| table.insert(1, &episodes, Position { episode: 0, end });
        for (end, id) in [0, 1, 0, 2, 1].into_iter().enumerate() {
            assert_eq!(insert(&mut table, end), id);
        }
        assert_eq!(table.find(1, &episodes, "retry"), Some(0));
        assert_eq!(table.find(1, &episodes, "Retry"), Some(1));
        assert_eq!(table.find(1, &episodes, "RETRY"), None);
        assert_eq!(
            table.positions(0).iter().map(|p| p.end).collect::<Vec<_>>(),
            [0, 2]
        );
    }

    #[test]
    fn structural_index_is_lazy_and_never_reorders_collapsed_loops() {
        let mut idx = EpisodeIndex::default();
        idx.add(episode(
            0,
            &[
                "open", "row 1", "restore", "open", "row 2", "stop", "open", "row 1", "restore",
            ],
        ));
        idx.add(episode(1, &["open", "row 7", "restore"]));
        assert!(idx.compare(&["open", "row 2"]).is_some());
        assert!(idx.replay(&["open", "row 1"], 1).is_some());
        assert!(idx.patterns.get().is_none());
        let check = || {
            let found = idx
                .compare_patterns(&["open", "row 10"])
                .unwrap()
                .sequence
                .unwrap();
            assert_eq!(found.episodes(), 2);
            assert_eq!(found.conflicts.len(), 1);
            let [a, b] = &found.conflicts[0];
            assert_eq!(a.next.key, "e0-2");
            assert_eq!(b.next.key, "e0-5");
            assert_eq!(
                b.variations[0].parameter_diffs,
                [("10".to_owned(), "2".to_owned())]
            );
            assert!(found.majority().is_none());
        };
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(check);
            }
        });
        assert!(idx.patterns.get().is_some());
        idx.add(episode(2, &["open", "row 6", "restore"]));
        assert!(idx.patterns.get().is_none());
        let now = idx
            .compare_patterns(&["open", "row 1"])
            .unwrap()
            .sequence
            .unwrap();
        assert_eq!(now.episodes(), 3);
        assert_eq!(now.majority().unwrap().template, "restore");
    }
}
