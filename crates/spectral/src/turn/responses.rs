//! A read-only second pass for finding a reply to a multi-statement query.
//! The first pass already accounts for corpus rarity. Here a source gets
//! credit for addressing a cue early, only once per distinct content key.

use spectral_recognition::for_each_content_key;
use std::collections::BTreeMap;

/// Only this prefix of the initial ranking may change order.
pub const RESPONSE_DEPTH: usize = 32;

/// A checkable correspondence in the two streams returned by
/// [spectral_recognition::content_keys]. Both positions are zero-based.
#[derive(Debug, Clone, PartialEq)]
pub struct ResponseCue {
    pub key: String,
    pub query_position: usize,
    pub body_position: usize,
}

/// Explanation for one hit, in final delivery order. Scores are specific
/// to this shortlist and cannot establish identity or agreement.
#[derive(Debug, Clone, PartialEq)]
pub struct ResponseRank {
    /// One-based position in the original routed list.
    pub original_rank: usize,
    pub score: f64,
    /// Contribution of the initial rank and body length.
    pub prior: f64,
    pub shared_keys: usize,
    /// Largest individual contribution, breaking ties by lexical key.
    pub strongest: Option<ResponseCue>,
}

struct Term {
    first: usize,
    weight: f64,
}

struct Cues {
    terms: BTreeMap<String, Term>,
    len: usize,
    norm: f64,
}

impl Cues {
    fn new(text: &str) -> Self {
        let mut terms = BTreeMap::<String, Term>::new();
        let mut len = 0;
        for_each_content_key(text, |key| {
            if let Some(t) = terms.get_mut(key) {
                t.weight += 1.0;
            } else {
                terms.insert(
                    key.to_owned(),
                    Term {
                        first: len,
                        weight: 1.0,
                    },
                );
            }
            len += 1;
        });
        let mut sum = 0.0;
        for term in terms.values_mut() {
            term.weight = 1.0 + term.weight.ln();
            sum += term.weight * term.weight;
        }
        Self {
            terms,
            len,
            norm: sum.sqrt().max(1.0),
        }
    }
}

fn discount(position: usize) -> f64 {
    64.0 / (64.0 + position as f64)
}

/// Rank the first [RESPONSE_DEPTH] already authorized bodies from a TF-IDF
/// search. The result is in decreasing score order, with original ranks as
/// tie breakers. Supply bodies without titles. Keep the remaining tail in
/// its original order. For automatic routing see [super::TurnPlan::with_responses].
pub fn rank_responses(query: &str, bodies: &[&str]) -> Vec<ResponseRank> {
    let query = Cues::new(query);
    let mut ranks = Vec::with_capacity(bodies.len().min(RESPONSE_DEPTH));
    for (i, text) in bodies.iter().take(RESPONSE_DEPTH).enumerate() {
        let body = Cues::new(text);
        let prior = 24.0 / (24.0 + i as f64) * (1.0 + discount(body.len));
        let mut overlap = 0.0;
        let mut peak = 0.0;
        let mut strongest = None;
        let mut shared_keys = 0;
        for (key, term) in &body.terms {
            if let Some(cue) = query.terms.get(key) {
                shared_keys += 1;
                let value = cue.weight * discount(cue.first) * discount(term.first);
                overlap += value;
                if value > peak {
                    peak = value;
                    strongest = Some(ResponseCue {
                        key: key.clone(),
                        query_position: cue.first,
                        body_position: term.first,
                    });
                }
            }
        }
        ranks.push(ResponseRank {
            original_rank: i + 1,
            prior,
            score: prior + 6.0 * overlap / (body.norm * query.norm),
            shared_keys,
            strongest,
        });
    }
    ranks.sort_unstable_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.original_rank.cmp(&b.original_rank))
    });
    ranks
}

// Apply a permutation without cloning large memory contents. Only delivered
// sources can enter a receipt. The rank explanations follow the same prefix.
pub(super) fn select(
    query: &str,
    hits: &mut Vec<spectral_ingest::MemoryHit>,
    limit: usize,
) -> Vec<ResponseRank> {
    let bodies = hits
        .iter()
        .take(RESPONSE_DEPTH)
        .map(|hit| {
            hit.content
                .split_once('\n')
                .map_or(hit.content.as_str(), |(_, body)| body)
        })
        .collect::<Vec<_>>();
    let mut ranks = rank_responses(query, &bodies);
    let mut dest = [0; RESPONSE_DEPTH];
    for (i, rank) in ranks.iter().enumerate() {
        dest[rank.original_rank - 1] = i;
    }
    for i in 0..ranks.len() {
        while dest[i] != i {
            let j = dest[i];
            hits.swap(i, j);
            dest.swap(i, j);
        }
    }
    hits.truncate(limit);
    ranks.truncate(limit);
    ranks
}
