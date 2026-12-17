//! Compare direct search hits and their short, overlapping neighborhoods.
//! No source outside the scoped windows enters the scorer. A term found
//! in several nearby records can support a passage even if no individual
//! message contains the entire query.
use crate::DialogueTurn;
use serde::{Deserialize, Serialize};
use spectral_recognition::for_each_content_key;
use std::collections::HashMap;

mod fit;
pub use fit::PassageExample;

/// Choose the feature family before training. All modes use the same
/// candidate windows and the same delivery budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PassageCues {
    /// Rank, distance, own content and query-key rarity in the candidate set.
    Individual,
    /// Include nearby hits and the distribution of matching terms.
    Neighborhood,
    /// As in Neighborhood with simple lowercase alphanumeric tokens.
    Literal,
}

impl PassageCues {
    fn visit(self, text: &str, mut visit: impl FnMut(&str)) {
        if self == Self::Literal {
            for word in text
                .split(|c: char| !c.is_alphanumeric())
                .filter(|s| !s.is_empty())
            {
                visit(&word.to_lowercase());
            }
        } else {
            for_each_content_key(text, visit);
        }
    }
}

/// An optional, supervised relevance model for passages in long dialogue.
/// Inference requires only the weights and the current delivery candidates.
#[derive(Clone, Debug)]
pub struct PassageModel {
    cues: PassageCues,
    weights: Row,
}

// Indices are local to a single read. Overlapping windows do not add
// multiple votes to the same observation.
struct Entry<'a> {
    turn: &'a DialogueTurn,
    direct: Option<usize>,
    closest: usize,
    rank: usize,
    matches: u64,
    speaker: u64,
    pairs: usize,
    words: usize,
    prev: Option<usize>,
    next: Option<usize>,
}

struct Pool<'a> {
    entries: Vec<Entry<'a>>,
    frequencies: [usize; 64],
    nkeys: usize,
}

impl<'a> Pool<'a> {
    fn new(query: &str, groups: &'a [Vec<DialogueTurn>], cues: PassageCues) -> Self {
        let mut keys = HashMap::new();
        cues.visit(query, |key| {
            let index = keys.len();
            if index < 64 && !keys.contains_key(key) {
                keys.insert(key.to_owned(), index);
            }
        });
        let mask = |key: &str| keys.get(key).map_or(0, |i| 1u64 << *i);
        let mut entries: Vec<Entry<'a>> = Vec::new();
        let mut known: HashMap<&str, usize> = HashMap::new();
        let mut frequencies = [0; 64];
        for (rank, group) in groups.iter().enumerate() {
            let Some(mid) = group.iter().position(|t| t.via.is_none()) else {
                continue;
            };
            let mut previous: Option<usize> = None;
            for (j, t) in group.iter().enumerate() {
                let dist = j.abs_diff(mid);
                let idx = *known.entry(&t.memory.id).or_insert_with(|| {
                    let (speaker, body) = t
                        .memory
                        .content
                        .split_once(": ")
                        .unwrap_or(("", &t.memory.content));
                    let mut name = 0;
                    cues.visit(speaker, |key| name |= mask(key));
                    let mut words = 0;
                    let mut matched = 0;
                    let mut pairs = 0;
                    let mut last = 0u64;
                    cues.visit(body, |k| {
                        words += 1;
                        let bit = mask(k);
                        matched |= bit;
                        if bit != 0 && last << 1 == bit {
                            pairs += 1;
                        }
                        last = bit;
                    });
                    let mut bits = matched | name;
                    while bits != 0 {
                        frequencies[bits.trailing_zeros() as usize] += 1;
                        bits &= bits - 1;
                    }
                    let i = entries.len();
                    entries.push(Entry {
                        turn: t,
                        direct: None,
                        closest: dist,
                        rank,
                        matches: matched,
                        speaker: name,
                        pairs,
                        words,
                        prev: None,
                        next: None,
                    });
                    i
                });
                let entry = &mut entries[idx];
                if dist < entry.closest {
                    entry.closest = dist;
                    entry.turn = t;
                }
                if j == mid {
                    entry.direct = Some(rank);
                }
                if let Some(p) = previous {
                    entry.prev = Some(p);
                    entries[p].next = Some(idx);
                }
                previous = Some(idx);
            }
        }
        Self {
            entries,
            frequencies,
            nkeys: keys.len(),
        }
    }

    // Traverse actual links only. Concatenating ranked windows would
    // accidentally make two unrelated episodes adjacent.
    fn neighbors(&self, i: usize) -> impl Iterator<Item = (usize, usize)> + '_ {
        [true, false].into_iter().flat_map(move |before| {
            let mut at = i;
            (1..=8).map_while(move |d| {
                let e = &self.entries[at];
                at = if before { e.prev? } else { e.next? };
                Some((d, at))
            })
        })
    }

    fn rarity(&self, mut mask: u64) -> f64 {
        let mut total = 0.0;
        while mask != 0 {
            let df = self.frequencies[mask.trailing_zeros() as usize];
            total += ((self.entries.len() as f64 + 1.0) / df as f64).ln();
            mask &= mask - 1;
        }
        total
    }

    fn features(&self, i: usize, cues: PassageCues) -> Row {
        let e = &self.entries[i];
        let mut row = [0.0; WIDTH];
        let n = self.nkeys.max(1) as f64;
        let own = e.matches | e.speaker;
        let matches = own.count_ones() as usize;
        let body = e.matches.count_ones() as usize;
        let rank = e.direct.unwrap_or(40);
        row[..LOCAL].copy_from_slice(&[
            1.0,
            flag(e.direct.is_some()),
            flag(rank == 0),
            flag(rank < 4),
            strength(rank),
            strength(e.rank),
            flag(e.rank == 0),
            1.0 / (1 + e.closest) as f64,
            size(e.words),
            size(matches),
            size(body),
            size(e.pairs),
            matches as f64 / n,
            body as f64 / n,
            flag(body > 0),
            flag(body > 1),
            flag(e.speaker != 0),
            flag(matches > 0 && matches == self.nkeys),
            flag(e.matches & 1 != 0),
            flag(self.nkeys > 0 && e.matches & (1 << (self.nkeys - 1)) != 0),
            self.rarity(own) / n,
            self.rarity(e.matches) / n,
        ]);
        if cues == PassageCues::Individual {
            return row;
        }
        let mut rings = [Support::default(); 2];
        for (d, j) in self.neighbors(i) {
            let other = &self.entries[j];
            let mask = other.matches | other.speaker;
            for r in &mut rings[usize::from(d > 2)..] {
                r.all |= mask;
                r.body |= other.matches;
                r.count += 1;
                r.support += mask.count_ones() as usize;
                r.repeats |= own & mask;
                if let Some(k) = other.direct {
                    r.total += strength(k);
                    r.peak = r.peak.max(strength(k));
                    r.anchors += 1;
                }
            }
        }
        for (dest, r) in row[LOCAL..].chunks_exact_mut(RING).zip(rings) {
            let union = own | r.all;
            dest.copy_from_slice(&[
                size(r.count),
                size(r.anchors),
                r.total.ln_1p(),
                r.peak,
                size(r.support),
                size(r.repeats.count_ones() as usize),
                r.body.count_ones() as f64 / n,
                union.count_ones() as f64 / n,
                self.rarity(r.all) / n,
                self.rarity(union) / n,
                flag(union != 0 && union.count_ones() as usize == self.nkeys),
            ]);
        }
        row
    }
}

#[derive(Clone, Copy, Default)]
struct Support {
    all: u64,
    body: u64,
    repeats: u64,
    count: usize,
    support: usize,
    anchors: usize,
    total: f64,
    peak: f64,
}

fn flag(v: bool) -> f64 {
    f64::from(u8::from(v))
}
fn strength(rank: usize) -> f64 {
    4.0 / (4 + rank) as f64
}
fn size(n: usize) -> f64 {
    (n as f64).ln_1p()
}

// Format 1 records fixed-point weights in this feature order.
const LOCAL: usize = 22;
const RING: usize = 11;
const WIDTH: usize = LOCAL + 2 * RING;
type Row = [f64; WIDTH];
const SCALE: f64 = 2048.0;

fn logit(row: &Row, weights: &Row) -> f64 {
    row.iter().zip(weights).map(|(x, w)| x * w).sum()
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    version: u32,
    cues: PassageCues,
    weights: Vec<i16>,
}
/// How to spend a limited delivery budget.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PassagePacking {
    /// Keep the strongest individual evidence first.
    Ranked,
    /// Prefer direct evidence and discount nearby repetitions on
    /// two out of three picks. Keep one pick for unmodified relevance.
    #[default]
    Spread,
}

impl PassageModel {
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let w: Wire = serde_json::from_slice(bytes).ok()?;
        if w.version != 1 {
            return None;
        }
        let values: [i16; WIDTH] = w.weights.try_into().ok()?;
        Some(Self {
            cues: w.cues,
            weights: values.map(|x| f64::from(x) / SCALE),
        })
    }

    /// Export coefficients only. No query, speaker or transcript is retained.
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(&Wire {
            version: 1,
            cues: self.cues,
            weights: self
                .weights
                .iter()
                .map(|v| (v * SCALE).round() as i16)
                .collect(),
        })
        .expect("integer model")
    }

    /// Select from chronologically ordered windows. Each must have a
    /// single direct hit and at most eight neighbors on either side.
    /// Use the scoped turn plan to construct these from a live brain.
    pub fn select(
        &self,
        query: &str,
        groups: &[Vec<DialogueTurn>],
        max_turns: usize,
        max_bytes: usize,
        packing: PassagePacking,
    ) -> Vec<DialogueTurn> {
        if max_turns == 0 || max_bytes == 0 || query.trim().is_empty() {
            return vec![];
        }
        let pool = Pool::new(query, groups, self.cues);
        let scores: Vec<_> = (0..pool.entries.len())
            .map(|i| {
                let odds = logit(&pool.features(i, self.cues), &self.weights);
                1.0 / (1.0 + (-odds).exp())
            })
            .collect();
        let mut spread: Vec<_> = scores
            .iter()
            .zip(&pool.entries)
            .map(|(&s, e)| if e.direct.is_some() { 1.5 * s } else { s })
            .collect();
        let mut used = vec![false; scores.len()];
        let mut remaining = max_bytes;
        let mut result = Vec::new();
        while result.len() < max_turns && remaining > 0 {
            let priority = if packing == PassagePacking::Spread && result.len() % 3 != 1 {
                &spread
            } else {
                &scores
            };
            let mut best = None;
            let mut top = -1.0;
            for (i, e) in pool.entries.iter().enumerate() {
                let cost = e.turn.memory.content.len() + 1;
                if used[i] || cost > remaining {
                    continue;
                }
                let value = priority[i];
                if value > top {
                    best = Some(i);
                    top = value;
                }
            }
            let Some(i) = best else { break };
            let turn = pool.entries[i].turn;
            used[i] = true;
            remaining -= turn.memory.content.len() + 1;
            result.push(turn.clone());
            if packing == PassagePacking::Spread {
                for (d, j) in pool.neighbors(i) {
                    spread[j] *= 1.0 - 0.4 * (9 - d) as f64 / 8.0;
                }
            }
        }
        result
    }
}
