//! Select replies within a scoped Dialogue snapshot. Positions refer to
//! that snapshot only. Never look up additional records or change provenance.
use crate::DialogueTurn;
use chrono::DateTime;
use spectral_recognition::content_keys;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};

/// Optional preferences for short, speaker-labelled conversation excerpts.
/// The prefix is a textual hint only. It cannot authenticate a speaker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplyRanking {
    /// Prefer replies by a single speaker named in the query.
    Speaker,
    /// Use recognition key coverage in the message and its linked question.
    Content,
    /// Apply both preferences to the existing Dialogue rank.
    Combined,
    /// Weight recognition keys by how few visible turns contain them.
    /// Includes speaker labels and uses no statistics outside this pool.
    LocalIdf,
}

fn parts(text: &str) -> (Option<&str>, &str) {
    let Some((label, body)) = text.split_once(':') else {
        return (None, text);
    };
    let label = label.trim();
    if label.len() <= 80
        && label.chars().any(char::is_alphabetic)
        && label
            .chars()
            .all(|c| c.is_alphanumeric() || " .-’'_".contains(c))
        && body.starts_with(char::is_whitespace)
    {
        (Some(label), body.trim())
    } else {
        (None, text)
    }
}

fn named_speaker<'a>(query: &str, parts: &[(Option<&'a str>, &str)]) -> Option<&'a str> {
    let words = |s: &str| {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase)
            .collect::<Vec<_>>()
    };
    let question = words(query);
    let mut speaker: Option<&str> = None;
    let mut examined = HashSet::new();
    for label in parts.iter().filter_map(|(label, _)| *label) {
        if !examined.insert(label) {
            continue;
        }
        let name = words(label);
        if question.windows(name.len()).any(|w| w == name) {
            if speaker.is_some_and(|s| !s.eq_ignore_ascii_case(label)) {
                return None;
            }
            speaker = Some(label);
        }
    }
    speaker
}

fn question(body: &str) -> bool {
    body.ends_with(['?', '？'])
}

fn later(reply: &DialogueTurn, anchor: &DialogueTurn) -> bool {
    let time = |turn: &DialogueTurn| {
        turn.memory
            .created_at
            .as_deref()
            .and_then(|v| DateTime::parse_from_rfc3339(v).ok())
    };
    matches!((time(reply), time(anchor)), (Some(a), Some(b)) if a > b)
}

// Keep the weakest chosen record at the top. Compare weight / (8 + index)
// exactly, breaking ties in favor of the earlier Dialogue position.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Candidate {
    index: usize,
    weight: u128,
}

impl Ord for Candidate {
    fn cmp(&self, other: &Self) -> Ordering {
        (other.weight * (8 + self.index as u128))
            .cmp(&(self.weight * (8 + other.index as u128)))
            .then(self.index.cmp(&other.index))
    }
}

impl PartialOrd for Candidate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

// Compute frequency only for keys in the query. A repeated key (including
// the speaker's own name in the body) counts once per visible message.
fn local_idf(query: &str, pool: &[DialogueTurn]) -> (u128, Vec<u128>) {
    let mut terms = HashMap::new();
    for key in content_keys(query) {
        let index = terms.len();
        terms.entry(key).or_insert((usize::MAX, index));
    }
    let mut support = vec![0; pool.len()];
    if terms.is_empty() {
        return (0, support);
    }
    let mut frequencies = vec![0usize; terms.len()];
    let mut matches = Vec::new();
    for (i, turn) in pool.iter().enumerate() {
        for key in content_keys(&turn.memory.content) {
            if let Some((last, index)) = terms.get_mut(&key) {
                if *last == i {
                    continue;
                }
                *last = i;
                frequencies[*index] += 1;
                matches.push((i, *index));
            }
        }
    }
    // Integer log gives an extra point per halving of document frequency.
    // Unobserved keys supply no evidence and do not dilute real matches.
    let weights: Vec<u128> = frequencies
        .into_iter()
        .map(|df| {
            pool.len()
                .checked_div(df)
                .map_or(0, |ratio| u128::from(1 + ratio.ilog2()))
        })
        .collect();
    for (i, index) in matches {
        support[i] += weights[index];
    }
    (weights.iter().sum(), support)
}

impl ReplyRanking {
    /// Reorder one existing snapshot and return up to `limit` messages.
    /// No new sources enter the pool. A neighbor keeps its original
    /// anchor even if the anchor falls outside the excerpt.
    pub fn select(self, query: &str, pool: Vec<DialogueTurn>, limit: usize) -> Vec<DialogueTurn> {
        if limit == 0 || pool.is_empty() {
            return Vec::new();
        }
        if query.trim().is_empty() {
            return pool.into_iter().take(limit).collect();
        }
        let messages = pool
            .iter()
            .map(|t| parts(&t.memory.content))
            .collect::<Vec<_>>();
        let best = if self == Self::LocalIdf {
            let (keys, weights) = local_idf(query, &pool);
            if keys == 0 {
                return pool.into_iter().take(limit).collect();
            }
            select_ranked(
                &pool,
                &messages,
                limit,
                keys,
                true,
                |i| weights[i],
                |i| {
                    if question(messages[i].1) {
                        3
                    } else {
                        4
                    }
                },
            )
        } else {
            let speaker = named_speaker(query, &messages);
            // Each query key records the last message that matched it. This
            // counts distinct keys without building a fresh set per message.
            let mut query_keys: HashMap<_, _> = content_keys(query)
                .into_iter()
                .map(|k| (k, usize::MAX))
                .collect();
            if let Some(name) = speaker {
                for key in content_keys(name) {
                    query_keys.remove(&key);
                }
            }
            let keys = query_keys.len().max(1) as u128;
            let use_content = self != Self::Speaker && !query_keys.is_empty();
            let mut cache = vec![None; pool.len()];
            let overlap = |i: usize| {
                if !use_content {
                    return 0;
                }
                *cache[i].get_or_insert_with(|| {
                    let mut count = 0_u128;
                    for key in content_keys(messages[i].1) {
                        if let Some(seen) = query_keys.get_mut(&key) {
                            if *seen != i {
                                *seen = i;
                                count += 1;
                            }
                        }
                    }
                    count
                })
            };
            select_ranked(&pool, &messages, limit, keys, use_content, overlap, |i| {
                let (label, body) = messages[i];
                let mut factor = 1;
                if self != Self::Content {
                    if matches!((speaker, label), (Some(a), Some(b)) if a.eq_ignore_ascii_case(b)) {
                        factor *= 2;
                    }
                    if !question(body) {
                        factor *= 2;
                    }
                }
                factor
            })
        };
        let mut records: Vec<_> = pool.into_iter().map(Some).collect();
        best.into_sorted_vec()
            .into_iter()
            .map(|c| {
                records[c.index]
                    .take()
                    .expect("distinct Dialogue positions")
            })
            .collect()
    }
}

fn select_ranked(
    pool: &[DialogueTurn],
    messages: &[(Option<&str>, &str)],
    limit: usize,
    keys: u128,
    use_content: bool,
    mut overlap: impl FnMut(usize) -> u128,
    factor: impl Fn(usize) -> u128,
) -> BinaryHeap<Candidate> {
    let anchors: HashMap<_, _> = pool
        .iter()
        .enumerate()
        .filter(|(_, t)| t.via.is_none())
        .map(|(i, t)| (t.memory.id.as_str(), i))
        .collect();
    let mut best = BinaryHeap::with_capacity(limit.min(pool.len()));
    for (i, turn) in pool.iter().enumerate() {
        let body = messages[i].1;
        let factor = factor(i);
        let candidate = |support| Candidate {
            index: i,
            weight: factor * (keys + support),
        };
        // Even perfect coverage can add at most twice the key count.
        // An excluded question can still supply support to a later
        // reply through the lazy cache, so do not discard its link.
        if best.len() == limit
            && best
                .peek()
                .is_some_and(|worst| candidate(2 * keys) >= *worst)
        {
            continue;
        }
        let mut support = 2 * overlap(i);
        if use_content && support < keys && !question(body) {
            if let Some(&j) = turn.via.as_deref().and_then(|id| anchors.get(id)) {
                if question(messages[j].1) && later(turn, &pool[j]) {
                    support = support.max(overlap(j));
                }
            }
        }
        best.push(candidate(support));
        if best.len() > limit {
            best.pop();
        }
    }
    best
}
