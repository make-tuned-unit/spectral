//! Exact greedy evidence packing. The short, facet-aware prefix uses the
//! full scan. For wide packs the tail has monotone priorities in each byte
//! regime, so a pair of lazy queues can skip rescoring unaffected records.
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet};

#[derive(Clone, Copy)]
pub(super) struct Candidate<'a> {
    pub id: usize,
    pub key: &'a str,
    pub cost: usize,
    pub digest: Option<&'a [u8; 32]>,
    pub episode: Option<usize>,
    pub score: f64,
    pub first_bonus: f64,
    pub direct: bool,
    /// Query facets this candidate can cover and those it may earn credit for.
    pub covers: u32,
    pub earns: u32,
}

#[derive(Clone, Copy)]
pub(super) struct Policy<'a> {
    pub messages: usize,
    pub bytes: usize,
    pub lexical: usize,
    pub episodes: usize,
    pub diversity: bool,
    pub spread: bool,
    pub facets: &'a [f64],
}

struct Pack<'a> {
    policy: Policy<'a>,
    total_idf: f64,
    counts: Vec<usize>,
    covered: u32,
    room: usize,
    picked: Vec<usize>,
}

#[derive(Debug, Clone, Copy)]
struct Priority<'a> {
    index: usize,
    score: f64,
    rank: usize,
    key: &'a str,
}

impl Ord for Priority<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.score
            .total_cmp(&other.score)
            .then_with(|| other.rank.cmp(&self.rank))
            .then_with(|| other.key.cmp(self.key))
    }
}
impl PartialOrd for Priority<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for Priority<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Priority<'_> {}

impl Pack<'_> {
    fn needs_more(&self) -> bool {
        self.picked.len() < self.policy.messages && self.room > 0
    }

    fn byte_tight(&self) -> bool {
        self.picked.len() >= 8
            && self.policy.bytes < usize::MAX
            && self.room < (self.policy.messages - self.picked.len()).saturating_mul(250)
    }

    fn priority<'a>(&self, index: usize, c: &Candidate<'a>, tight_bytes: bool) -> Priority<'a> {
        let count = c.episode.map_or(0, |ep| self.counts[ep]);
        let first = if count == 0 { c.first_bonus } else { 1.0 };
        let tight = self.policy.messages <= 12;
        let diversity = if self.policy.diversity && !c.direct {
            if tight {
                match count {
                    0 | 1 => 1.0,
                    2 => 0.78,
                    _ => 0.55,
                }
            } else {
                match count {
                    0..=2 => 1.0,
                    3 => 0.80,
                    _ => 0.62,
                }
            }
        } else if self.policy.spread {
            if tight && count >= 1 {
                if count == 1 {
                    0.88
                } else {
                    0.68
                }
            } else if !tight && count >= 3 {
                0.84
            } else {
                1.0
            }
        } else {
            1.0
        };
        let mut facet = 1.0;
        if (1..10).contains(&self.picked.len()) && self.covered != 0 {
            let mut bits = c.earns & !self.covered;
            if bits != 0 {
                let mut idf = 0.0;
                while bits != 0 {
                    idf += self.policy.facets[bits.trailing_zeros() as usize];
                    bits &= bits - 1;
                }
                facet += 0.15 * (idf / self.total_idf).clamp(0.0, 0.75);
            }
        }
        let cap = self.policy.bytes;
        let size = if tight_bytes && c.cost > 350 {
            (350.0 / c.cost as f64).powf(0.35)
        } else if !self.picked.is_empty()
            && self.policy.messages >= 10
            && cap < usize::MAX
            && c.cost > 1200
            && c.cost.saturating_mul(2) > cap
        {
            (1200.0 / c.cost as f64).powf(0.40)
        } else if self.picked.len() >= 3
            && self.policy.messages >= 10
            && cap < usize::MAX
            && c.cost > 900
            && c.cost.saturating_mul(3) > self.room
        {
            (900.0 / c.cost as f64).powf(0.30)
        } else {
            1.0
        };
        Priority {
            index,
            score: c.score * first * diversity * facet * size,
            rank: if c.id < self.policy.lexical {
                c.id
            } else {
                usize::MAX
            },
            key: c.key,
        }
    }

    fn select(&mut self, c: &Candidate<'_>) {
        self.room -= c.cost;
        if let Some(ep) = c.episode {
            self.counts[ep] += 1;
        }
        self.covered |= c.covers;
        self.picked.push(c.id);
    }

    fn scan(&mut self, candidates: &[Candidate<'_>], indices: &mut Vec<usize>) -> bool {
        let tight = self.byte_tight();
        let mut best = None;
        for (pos, &i) in indices.iter().enumerate() {
            let c = &candidates[i];
            if c.cost > self.room {
                continue;
            }
            let p = self.priority(i, c, tight);
            if best.is_none_or(|(_, score)| p > score) {
                best = Some((pos, p));
            }
        }
        let Some((pos, _)) = best else {
            return false;
        };
        let c = &candidates[indices.swap_remove(pos)];
        self.select(c);
        if let Some(hash) = c.digest {
            indices.retain(|&j| candidates[j].digest != Some(hash));
        }
        true
    }

    fn tail(&mut self, candidates: &[Candidate<'_>], indices: &[usize]) {
        // A candidate can regain its normal size weight when average bytes
        // per remaining slot rise. Keep the two regimes in separate queues.
        // Within a regime only three changes are possible after rank ten:
        // the first-episode bonus expires, the diversity factor falls, or
        // the penalty for a large fraction of remaining space activates.
        // Each change can only decrease priority. A fresh maximum is exact.
        let mut queues: [Option<BinaryHeap<Priority<'_>>>; 2] = [None, None];
        let mut taken = vec![false; candidates.len()];
        let mut digests = HashSet::new();
        while self.needs_more() {
            let tight = self.byte_tight();
            let queue = queues[usize::from(tight)].get_or_insert_with(|| {
                indices
                    .iter()
                    .copied()
                    .filter(|&i| !taken[i] && candidates[i].cost <= self.room)
                    .map(|i| self.priority(i, &candidates[i], tight))
                    .collect()
            });
            let Some(mut best) = queue.peek_mut() else {
                break;
            };
            let i = best.index;
            let c = &candidates[i];
            if taken[i] || c.cost > self.room || c.digest.is_some_and(|d| digests.contains(d)) {
                std::collections::binary_heap::PeekMut::pop(best);
                continue;
            }
            let updated = self.priority(i, c, tight);
            debug_assert!(updated <= *best);
            if updated < *best {
                *best = updated;
                continue;
            }
            std::collections::binary_heap::PeekMut::pop(best);
            self.select(c);
            taken[i] = true;
            if let Some(hash) = c.digest {
                digests.insert(hash);
            }
        }
    }
}

impl Policy<'_> {
    pub(super) fn select(&self, candidates: &[Candidate<'_>]) -> Vec<usize> {
        let wide = self.messages >= 64 && candidates.len() >= 192;
        self.run(candidates, wide)
    }

    fn run(&self, candidates: &[Candidate<'_>], wide: bool) -> Vec<usize> {
        let mut pack = Pack {
            policy: *self,
            total_idf: self.facets.iter().sum::<f64>().max(1e-6),
            counts: vec![0; self.episodes],
            covered: 0,
            room: self.bytes,
            picked: Vec::with_capacity(self.messages.min(candidates.len())),
        };
        let mut indices: Vec<_> = (0..candidates.len()).collect();
        while pack.needs_more() && !indices.is_empty() {
            if wide && pack.picked.len() >= 10 {
                pack.tail(candidates, &indices);
                break;
            }
            if !pack.scan(candidates, &mut indices) {
                break;
            }
        }
        pack.picked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lazy_tail_matches_complete_rescoring_across_budget_changes() {
        let mut seed = 421usize;
        let mut random = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed >> 8
        };
        let keys: Vec<_> = (0..307)
            .map(|i| format!("key-{}", (i * 29) % 307))
            .collect();
        let hashes: Vec<[u8; 32]> = (0..109).map(|i| [i as u8; 32]).collect();
        let idfs = [3.15, 2.1, 1.0, 0.73, 0.4];
        for round in 0..18 {
            let candidates: Vec<_> = keys
                .iter()
                .enumerate()
                .map(|(i, k)| {
                    let ep = random() % 30;
                    let mask = (random() as u32) & 31;
                    let cost = match random() % 7 {
                        0 => 1,
                        1 => 350,
                        2 => 351,
                        3 => 901,
                        4 => 1201,
                        5 => 1 + random() % 3000,
                        _ => 2 + random() % 50,
                    };
                    Candidate {
                        key: k,
                        id: i,
                        cost,
                        episode: (ep != 0).then_some(ep),
                        first_bonus: if i % 3 == 0 { 1.10 } else { 1.0 },
                        digest: (round % 2 == 0).then_some(&hashes[random() % hashes.len()]),
                        score: 1.0 + (random() % 20) as f64 / 5.0,
                        direct: random() % 2 == 0,
                        covers: if i % 3 == 0 { 0 } else { mask },
                        earns: if i % 5 == 0 { 0 } else { mask },
                    }
                })
                .collect();
            for (messages, bytes) in [
                (0, 10),
                (6, 6000),
                (12, 1_900),
                (50, 11_000),
                (64, 16_000),
                (100, 24_991),
                (128, 38_000),
                (256, 100_001),
                (usize::MAX, 170_001),
                (usize::MAX, usize::MAX),
            ] {
                let policy = Policy {
                    messages,
                    bytes,
                    lexical: round * 14,
                    episodes: 30,
                    spread: round % 4 >= 2,
                    diversity: round % 4 != 0,
                    facets: &idfs,
                };
                let reference = policy.run(&candidates, false);
                assert_eq!(
                    policy.run(&candidates, true),
                    reference,
                    "round={round}, count={messages}, bytes={bytes}"
                );
                assert_eq!(policy.select(&candidates), reference);
            }
        }
    }
}
