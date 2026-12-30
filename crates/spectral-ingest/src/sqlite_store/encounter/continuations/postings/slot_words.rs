//! Occurrences of a normalized word at a given parameter count.
//! Each distinct template stores its word sequence only once.
use super::{Literals, Patterns, Position, Positions};
use hashbrown::HashMap;

#[derive(Default)]
pub(in super::super) struct SlotWords {
    ids: HashMap<Box<str>, usize>,
    templates: Vec<Box<[usize]>>,
    postings: HashMap<(usize, usize), Positions>,
}

impl SlotWords {
    pub(super) fn build(
        patterns: &Patterns,
        literals: &Literals,
        parameters: &[Box<[usize]>],
    ) -> Self {
        let mut index = Self::default();
        for name in &patterns.names {
            let words = name
                .split_whitespace()
                .map(|word| {
                    if let Some(&id) = index.ids.get(word) {
                        return id;
                    }
                    let id = index.ids.len();
                    index.ids.insert(word.into(), id);
                    id
                })
                .collect();
            index.templates.push(words);
        }
        for (episode, row) in literals.sequence.iter().enumerate() {
            for (end, &literal) in row.iter().enumerate() {
                let count = parameters[literal].len();
                for &word in &index.templates[patterns.pattern(literal)] {
                    let hits = index.postings.entry((word, count)).or_default();
                    if !hits
                        .rows()
                        .last()
                        .is_some_and(|p| p.episode == episode && p.end == end)
                    {
                        hits.push(Position { episode, end });
                    }
                }
            }
        }
        index
    }

    pub(in super::super) fn lookup(
        &self,
        word: &str,
        count: usize,
    ) -> Option<(usize, &[Position])> {
        let id = *self.ids.get(word)?;
        Some((id, self.postings.get(&(id, count))?.rows()))
    }

    pub(in super::super) fn covers(&self, template: usize, words: &[usize]) -> bool {
        let stored = &self.templates[template];
        if stored.len() < words.len() {
            return false;
        }
        let mut remaining = stored.iter();
        words.iter().all(|word| remaining.any(|next| next == word))
    }
}
