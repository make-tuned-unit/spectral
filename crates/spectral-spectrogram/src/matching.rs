//! Cross-wing resonance matching.
//!
//! Given a query memory's spectral fingerprint, finds memories in OTHER wings
//! whose fingerprints are "harmonically similar" — same action_type and
//! comparable values on multiple dimensions within configurable tolerances.

use crate::types::SpectralFingerprint;
use spectral_ingest::sqlite_store::encounter::StoredDimensions;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// A match found by cross-wing resonance search.
#[derive(Debug, Clone)]
pub struct ResonantMatch {
    pub memory_id: String,
    /// Overall resonance score, 0.0 to 1.0.
    pub resonance_score: f64,
    /// Which dimensions matched within tolerance.
    pub matched_dimensions: Vec<String>,
}

/// Tolerance thresholds for dimension matching.
#[derive(Debug, Clone)]
pub struct MatchTolerances {
    pub entity_density: f64,
    pub decision_polarity: f64,
    pub causal_depth: f64,
    pub emotional_valence: f64,
    pub temporal_specificity: f64,
    pub novelty: f64,
    /// Minimum number of dimensions that must match (besides action_type).
    pub min_matching_dimensions: usize,
}

impl Default for MatchTolerances {
    fn default() -> Self {
        Self {
            entity_density: 0.3,
            decision_polarity: 0.4,
            causal_depth: 0.3,
            emotional_valence: 0.4,
            temporal_specificity: 0.3,
            novelty: 0.3,
            min_matching_dimensions: 3,
        }
    }
}

/// Find memories whose spectral fingerprints resonate with the query fingerprint.
///
/// Resonance requires matching action_type plus at least `min_matching_dimensions`
/// numeric dimensions within the configured tolerances.
pub fn find_resonant(
    query: &SpectralFingerprint,
    candidates: &[SpectralFingerprint],
    max_results: usize,
    tolerances: &MatchTolerances,
) -> Vec<ResonantMatch> {
    rank(query, candidates, max_results, tolerances, true)
}

/// Historical novelty values depend on an unscoped wing corpus. Omit that
/// dimension entirely when comparing stored fingerprints in a shared view.
pub fn find_resonant_shared(
    query: &SpectralFingerprint,
    candidates: &[SpectralFingerprint],
    max_results: usize,
    tolerances: &MatchTolerances,
) -> Vec<ResonantMatch> {
    rank(query, candidates, max_results, tolerances, false)
}

fn rank(
    query: &SpectralFingerprint,
    candidates: &[SpectralFingerprint],
    max_results: usize,
    tolerances: &MatchTolerances,
    include_novelty: bool,
) -> Vec<ResonantMatch> {
    if max_results == 0 {
        return Vec::new();
    }
    let values = |fp: &SpectralFingerprint| StoredDimensions {
        action_type: fp.action_type,
        entity_density: fp.entity_density,
        decision_polarity: fp.decision_polarity,
        causal_depth: fp.causal_depth,
        emotional_valence: fp.emotional_valence,
        temporal_specificity: fp.temporal_specificity,
        novelty: include_novelty.then_some(fp.novelty),
    };
    let seed = values(query);
    let mut best = BinaryHeap::new();
    for (i, candidate) in candidates.iter().enumerate() {
        if candidate.memory_id == query.memory_id {
            continue;
        }
        let Some(evidence) = compare(seed, values(candidate), tolerances) else {
            continue;
        };
        // Stable full-sort ties preserve the input position, even for
        // duplicate IDs carrying distinct profiles.
        let entry = (
            Reverse(evidence.units()),
            candidate.memory_id.as_str(),
            i,
            evidence.mask,
        );
        if best.len() < max_results {
            best.push(entry);
        } else if let Some(mut last) = best.peek_mut() {
            if entry < *last {
                *last = entry;
            }
        }
    }
    best.into_sorted_vec()
        .into_iter()
        .map(|(units, id, _, mask)| ResonantMatch {
            memory_id: id.to_owned(),
            resonance_score: f64::from(units.0) / 30.0,
            matched_dimensions: DIMENSIONS
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, name)| (*name).to_owned())
                .collect(),
        })
        .collect()
}

const DIMENSIONS: [&str; 6] = [
    "entity_density",
    "decision_polarity",
    "causal_depth",
    "emotional_valence",
    "temporal_specificity",
    "novelty",
];

struct Agreement {
    mask: u8,
    includes_novelty: bool,
}

impl Agreement {
    // A thirtieth represents both fifths and sixths exactly. Rank with
    // integers and convert to the original fraction only for delivery.
    fn units(&self) -> u32 {
        self.mask.count_ones() * if self.includes_novelty { 5 } else { 6 }
    }
}

fn compare(a: StoredDimensions, b: StoredDimensions, t: &MatchTolerances) -> Option<Agreement> {
    let polarity = a.decision_polarity * b.decision_polarity;
    if a.action_type != b.action_type || polarity.is_nan() || polarity < 0.0 {
        return None;
    }
    let close = |x: f64, y: f64, tol: f64| (x - y).abs() <= tol;
    let novelty = a.novelty.zip(b.novelty);
    let flags = [
        close(a.entity_density, b.entity_density, t.entity_density),
        close(
            a.decision_polarity,
            b.decision_polarity,
            t.decision_polarity,
        ),
        close(a.causal_depth, b.causal_depth, t.causal_depth),
        close(
            a.emotional_valence,
            b.emotional_valence,
            t.emotional_valence,
        ),
        close(
            a.temporal_specificity,
            b.temporal_specificity,
            t.temporal_specificity,
        ),
        novelty.is_some_and(|(x, y)| close(x, y, t.novelty)),
    ];
    let mask = flags
        .into_iter()
        .enumerate()
        .fold(0u8, |mask, (i, ok)| mask | (u8::from(ok) << i));
    (mask.count_ones() as usize >= t.min_matching_dimensions).then_some(Agreement {
        mask,
        includes_novelty: novelty.is_some(),
    })
}

/// Best match to any seed, for SqliteStore::visit_profile_neighbors.
/// That reader supplies each eligible non-seed ID once. Only the best
/// requested IDs are retained, with deterministic byte-order ties.
pub struct ProfileNeighbors<'a> {
    tolerances: &'a MatchTolerances,
    limit: usize,
    best: BinaryHeap<(Reverse<u32>, String)>,
}

impl<'a> ProfileNeighbors<'a> {
    pub fn new(tolerances: &'a MatchTolerances, limit: usize) -> Self {
        Self {
            tolerances,
            limit,
            best: BinaryHeap::new(),
        }
    }

    pub fn consider(&mut self, seeds: &[StoredDimensions], id: &str, profile: StoredDimensions) {
        if self.limit == 0 {
            return;
        }
        let mut best = None;
        for &seed in seeds {
            if let Some(agreement) = compare(seed, profile, self.tolerances) {
                let score = agreement.units();
                best = Some(score.max(best.unwrap_or(0)));
                if score == 30 {
                    break;
                }
            }
        }
        let Some(score) = best.map(Reverse) else {
            return;
        };
        if self.best.len() < self.limit {
            self.best.push((score, id.to_owned()));
        } else if let Some(mut last) = self.best.peek_mut() {
            if (score, id) < (last.0, last.1.as_str()) {
                last.0 = score;
                id.clone_into(&mut last.1);
            }
        }
    }

    pub fn finish(self) -> Vec<(String, f64)> {
        self.best
            .into_sorted_vec()
            .into_iter()
            .map(|(Reverse(n), id)| (id, f64::from(n) / 30.0))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ActionType;
    use chrono::Utc;

    fn make_fp(
        id: &str,
        action: ActionType,
        ed: f64,
        ev: f64,
        cd: f64,
        nv: f64,
    ) -> SpectralFingerprint {
        SpectralFingerprint {
            memory_id: id.into(),
            entity_density: ed,
            action_type: action,
            decision_polarity: 0.0,
            causal_depth: cd,
            emotional_valence: ev,
            temporal_specificity: 0.0,
            novelty: nv,
            peak_dimensions: vec![],
            created_at: Utc::now(),
        }
    }

    #[test]
    fn matching_finds_resonance() {
        let query = make_fp("q", ActionType::Decision, 0.5, 0.3, 0.4, 0.5);
        let candidates = vec![
            make_fp("c1", ActionType::Decision, 0.5, 0.3, 0.4, 0.5), // should match
            make_fp("c2", ActionType::Task, 0.5, 0.3, 0.4, 0.5),     // wrong action_type
            make_fp("c3", ActionType::Decision, 0.99, 0.99, 0.99, 0.99), // too different
        ];
        let strict = MatchTolerances {
            entity_density: 0.1,
            emotional_valence: 0.1,
            causal_depth: 0.1,
            novelty: 0.1,
            ..MatchTolerances::default()
        };
        let results = find_resonant(&query, &candidates, 10, &strict);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].memory_id, "c1");
    }

    #[test]
    fn matching_excludes_self() {
        let query = make_fp("q", ActionType::Decision, 0.5, 0.3, 0.4, 0.5);
        let candidates = vec![make_fp("q", ActionType::Decision, 0.5, 0.3, 0.4, 0.5)];
        let results = find_resonant(&query, &candidates, 10, &MatchTolerances::default());
        assert!(results.is_empty());
    }

    #[test]
    fn bounded_ranking_matches_a_stable_full_sort_in_both_views() {
        let mut q = make_fp("seed", ActionType::Decision, 0.65, 0.25, 0.4, 0.8);
        q.decision_polarity = 0.2;
        let mut rows = Vec::new();
        for i in (0..359).rev() {
            let mut r = make_fp(
                &format!("item{}", i % 100),
                if i % 9 == 0 {
                    ActionType::Task
                } else {
                    ActionType::Decision
                },
                (i % 11) as f64 / 10.0,
                (i % 7) as f64 / 3.0 - 1.0,
                (i % 8) as f64 / 7.0,
                (i % 5) as f64 / 4.0,
            );
            r.decision_polarity = (i % 6) as f64 / 5.0 - 0.4;
            r.temporal_specificity = (i % 4) as f64 / 4.0;
            rows.push(r);
        }
        rows.push(q.clone());
        for shared in [false, true] {
            for min in 0..=7 {
                let t = MatchTolerances {
                    min_matching_dimensions: min,
                    ..Default::default()
                };
                let mut expected = Vec::new();
                for r in &rows {
                    if r.memory_id == q.memory_id
                        || r.action_type != q.action_type
                        || r.decision_polarity * q.decision_polarity < 0.0
                    {
                        continue;
                    }
                    let mut matched = Vec::new();
                    for (name, x, y, tolerance) in [
                        (
                            "entity_density",
                            q.entity_density,
                            r.entity_density,
                            t.entity_density,
                        ),
                        (
                            "decision_polarity",
                            q.decision_polarity,
                            r.decision_polarity,
                            t.decision_polarity,
                        ),
                        (
                            "causal_depth",
                            q.causal_depth,
                            r.causal_depth,
                            t.causal_depth,
                        ),
                        (
                            "emotional_valence",
                            q.emotional_valence,
                            r.emotional_valence,
                            t.emotional_valence,
                        ),
                        (
                            "temporal_specificity",
                            q.temporal_specificity,
                            r.temporal_specificity,
                            t.temporal_specificity,
                        ),
                        ("novelty", q.novelty, r.novelty, t.novelty),
                    ] {
                        if shared && name == "novelty" {
                            continue;
                        }
                        if (x - y).abs() <= tolerance {
                            matched.push(name.to_owned());
                        }
                    }
                    if matched.len() >= min {
                        let score = matched.len() as f64 / if shared { 5.0 } else { 6.0 };
                        expected.push((score, r.memory_id.clone(), matched));
                    }
                }
                expected.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                for k in [0, 1, 3, 24, 359, usize::MAX] {
                    let search = if shared {
                        find_resonant_shared
                    } else {
                        find_resonant
                    };
                    let found: Vec<_> = search(&q, &rows, k, &t)
                        .into_iter()
                        .map(|m| (m.resonance_score, m.memory_id, m.matched_dimensions))
                        .collect();
                    assert_eq!(
                        found,
                        expected[..k.min(expected.len())],
                        "{shared} {min} {k}"
                    );
                }
            }
        }
    }
}
