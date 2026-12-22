//! Exact Jaccard join over lowercase, whitespace-separated word sets.
//! Duplicate review and consolidation can share the same pass.

use spectral_core::review::ReviewRecord;
use std::collections::HashMap;

fn word_sets(rows: &[&ReviewRecord]) -> (Vec<Vec<usize>>, usize) {
    let mut ids = HashMap::<String, usize>::new();
    let mut counts = Vec::new();
    let mut sets = Vec::with_capacity(rows.len());
    for row in rows {
        let lower = row.content.to_lowercase();
        let mut terms = Vec::new();
        for term in lower.split_whitespace() {
            let id = *ids.get(term).unwrap_or(&ids.len());
            if id == ids.len() {
                ids.insert(term.to_string(), id);
                counts.push(0_usize);
            }
            terms.push(id);
        }
        terms.sort_unstable();
        terms.dedup();
        for &t in &terms {
            counts[t] += 1;
        }
        sets.push(terms);
    }
    drop(ids);
    // One shared total order, rare words first. Map to ranks once, so
    // intersection and postings need only a single integer per word.
    let mut order: Vec<_> = (0..counts.len()).collect();
    order.sort_unstable_by_key(|&id| (counts[id], id));
    for (rank, id) in order.into_iter().enumerate() {
        counts[id] = rank;
    }
    for terms in &mut sets {
        for t in terms.iter_mut() {
            *t = counts[*t];
        }
        terms.sort_unstable();
    }
    (sets, counts.len())
}

fn jaccard(mut a: &[usize], mut b: &[usize]) -> f64 {
    use std::cmp::Ordering;
    let total = a.len() + b.len();
    let mut common = 0;
    while let (Some(left), Some(right)) = (a.first(), b.first()) {
        match left.cmp(right) {
            Ordering::Less => a = &a[1..],
            Ordering::Greater => b = &b[1..],
            Ordering::Equal => {
                common += 1;
                a = &a[1..];
                b = &b[1..];
            }
        }
    }
    if common == 0 {
        return 0.0;
    }
    common as f64 / (total - common) as f64
}

/// If Jaccard >= t, at least t * len words of each set must match. Omit
/// only tails too short to contain all those matches. Under a common
/// ordering the first shared word must then appear in *both* prefixes.
/// Compare the quotient directly, so equality at a floating boundary has
/// exactly the same meaning as in the final test.
fn prefix(len: usize, minimum: f64) -> usize {
    if len == 0 {
        return 0;
    }
    let mut omit = (minimum * len as f64) as usize;
    while omit > 0 && (omit as f64 / len as f64) >= minimum {
        omit -= 1;
    }
    len - omit
}

pub(super) fn visit(rows: &[&ReviewRecord], minimum: f64, mut emit: impl FnMut(usize, usize, f64)) {
    if rows.len() < 2 || minimum > 1.0 || minimum.is_nan() {
        return;
    }
    let (sets, n) = word_sets(rows);
    // The caller may include disjoint or even empty documents. No posting
    // can witness zero overlap. Tiny groups also cost less without an index.
    if minimum <= 0.0 || sets.len() <= 8 {
        for (j, b) in sets.iter().enumerate() {
            for (i, a) in sets[..j].iter().enumerate() {
                let overlap = jaccard(a, b);
                if overlap >= minimum {
                    emit(i, j, overlap);
                }
            }
        }
        return;
    }
    let mut postings = vec![Vec::<usize>::new(); n];
    let mut seen = vec![usize::MAX; sets.len()];
    for (j, b) in sets.iter().enumerate() {
        for &term in &b[..prefix(b.len(), minimum)] {
            for &i in &postings[term] {
                if seen[i] == j {
                    continue;
                }
                seen[i] = j;
                let a = &sets[i];
                let upper = a.len().min(b.len()) as f64 / a.len().max(b.len()) as f64;
                if upper >= minimum {
                    let overlap = jaccard(a, b);
                    if overlap >= minimum {
                        emit(i, j, overlap);
                    }
                }
            }
            postings[term].push(j);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spectral_core::visibility::Visibility;
    use std::collections::{BTreeMap, HashSet};

    fn memory(content: String) -> ReviewRecord {
        ReviewRecord {
            content,
            key: String::new(),
            wing: None,
            hall: None,
            visibility: Visibility::Private,
            decision_polarity: None,
            entity_density: None,
            temporal_specificity: None,
        }
    }

    #[test]
    fn indexed_join_matches_every_pair_including_equality_and_empty_cases() {
        let mut rows: Vec<_> = [
            "",
            " \n",
            "HELLO WORLD",
            "hello\tworld world",
            "hello there",
            "Kelvin Kelvin",
            "kelvin",
        ]
        .map(|s| memory(s.into()))
        .into();
        let mut seed = 4u64;
        for k in 0..130 {
            let mut s = String::new();
            for _ in 0..k % 31 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                s.push_str(&format!("  w{}", (seed >> 32) % (5 + k % 32)));
            }
            rows.push(memory(s));
        }
        let refs: Vec<_> = rows.iter().collect();
        let bags: Vec<HashSet<String>> = rows
            .iter()
            .map(|r| {
                r.content
                    .to_lowercase()
                    .split_whitespace()
                    .map(String::from)
                    .collect()
            })
            .collect();
        let mut all = BTreeMap::new();
        for (j, b) in bags.iter().enumerate() {
            for (i, a) in bags[..j].iter().enumerate() {
                let score = a.intersection(b).count() as f64 / a.union(b).count().max(1) as f64;
                all.insert((i, j), score);
            }
        }
        for minimum in [
            -1.0,
            0.0,
            0.01,
            1.0 / 3.0,
            0.45,
            0.5,
            0.58,
            0.6,
            1.0,
            1.01,
            f64::NAN,
        ] {
            let mut got = BTreeMap::new();
            visit(&refs, minimum, |i, j, score| {
                assert!(got.insert((i, j), score).is_none());
            });
            let expected = all
                .iter()
                .filter(|(_, s)| **s >= minimum)
                .map(|(k, v)| (*k, *v))
                .collect::<BTreeMap<_, _>>();
            assert_eq!(got.len(), expected.len(), "{minimum}");
            assert_eq!(got, expected);
        }
    }
}
