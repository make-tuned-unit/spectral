//! The canonicalizer as it was before it kept a prepared alias index,
//! word for word. Every result must stay the same.
use super::*;
use crate::ontology::{Ontology, OntologyEntity};

#[derive(Debug)]
pub struct Reference<'a> {
    ontology: &'a Ontology,
    fuzzy_threshold: f64,
}

impl<'a> Reference<'a> {
    /// Create a new canonicalizer with the default fuzzy threshold (0.85).
    pub fn new(ontology: &'a Ontology) -> Self {
        Self {
            ontology,
            fuzzy_threshold: DEFAULT_FUZZY_THRESHOLD,
        }
    }

    /// Set a custom fuzzy matching threshold (0.0–1.0).
    pub fn with_fuzzy_threshold(mut self, threshold: f64) -> Self {
        self.fuzzy_threshold = threshold;
        self
    }

    /// Resolve all mentions in a text against the ontology.
    pub fn canonicalize(&self, text: &str) -> CanonicalizeResult {
        if text.is_empty() {
            return CanonicalizeResult {
                matched: vec![],
                unresolved: vec![],
            };
        }

        let aliases = self.build_alias_index();
        let words = extract_words(text);

        if words.is_empty() {
            return CanonicalizeResult {
                matched: vec![],
                unresolved: vec![],
            };
        }

        let max_alias_words = aliases.iter().map(|a| a.word_count).max().unwrap_or(1);
        let mut consumed = vec![false; words.len()];
        let mut matched = Vec::new();
        let mut unresolved = Vec::new();

        // Phase 1: exact matches, longest first
        for window_size in (1..=max_alias_words.min(words.len())).rev() {
            for start in 0..=words.len().saturating_sub(window_size) {
                if consumed[start..start + window_size].iter().any(|c| *c) {
                    continue;
                }
                let span_start = words[start].0;
                let span_end = words[start + window_size - 1].1;
                let candidate = &text[span_start..span_end];
                let candidate_lower = candidate.to_lowercase();

                if let Some(entry) = aliases.iter().find(|a| a.alias_lower == candidate_lower) {
                    let entity_id = self.ontology.entity_id_for(entry.entity);
                    matched.push(MatchedMention {
                        mention: candidate.to_string(),
                        span: (span_start, span_end),
                        entity_id,
                        entity_type: entry.entity.entity_type.clone(),
                        canonical: entry.entity.canonical.clone(),
                        match_kind: MatchKind::Exact,
                    });
                    for c in consumed.iter_mut().skip(start).take(window_size) {
                        *c = true;
                    }
                }
            }
        }

        // Phase 2: fuzzy matching on unconsumed words
        for (i, &(start, end)) in words.iter().enumerate() {
            if consumed[i] {
                continue;
            }
            let word = &text[start..end];
            if word.len() < MIN_WORD_LEN {
                continue;
            }

            let (best_score, best_entity) = self.best_fuzzy_match(word);

            if best_score >= self.fuzzy_threshold {
                let entity = best_entity.unwrap();
                let entity_id = self.ontology.entity_id_for(entity);
                matched.push(MatchedMention {
                    mention: word.to_string(),
                    span: (start, end),
                    entity_id,
                    entity_type: entity.entity_type.clone(),
                    canonical: entity.canonical.clone(),
                    match_kind: MatchKind::Fuzzy { score: best_score },
                });
            } else if best_score >= NEAREST_THRESHOLD {
                let entity = best_entity.unwrap();
                unresolved.push(UnresolvedMention {
                    mention: word.to_string(),
                    span: (start, end),
                    nearest: Some(NearestMatch {
                        canonical: entity.canonical.clone(),
                        entity_type: entity.entity_type.clone(),
                        score: best_score,
                    }),
                });
            }
            // Words with best_score < 0.5 are silently ignored (common words)
        }

        CanonicalizeResult {
            matched,
            unresolved,
        }
    }

    /// Resolve a single mention without span tracking.
    /// Returns None if no match meets the threshold.
    pub fn resolve_one(&self, mention: &str) -> Option<MatchedMention> {
        let mention_lower = mention.to_lowercase();

        // Try exact match first
        for entity in &self.ontology.entities {
            let all_aliases = std::iter::once(&entity.canonical).chain(entity.aliases.iter());
            for alias in all_aliases {
                if alias.to_lowercase() == mention_lower {
                    let entity_id = self.ontology.entity_id_for(entity);
                    return Some(MatchedMention {
                        mention: mention.to_string(),
                        span: (0, mention.len()),
                        entity_id,
                        entity_type: entity.entity_type.clone(),
                        canonical: entity.canonical.clone(),
                        match_kind: MatchKind::Exact,
                    });
                }
            }
        }

        // Try fuzzy match
        let (best_score, best_entity) = self.best_fuzzy_match(mention);
        if best_score >= self.fuzzy_threshold {
            let entity = best_entity.unwrap();
            let entity_id = self.ontology.entity_id_for(entity);
            return Some(MatchedMention {
                mention: mention.to_string(),
                span: (0, mention.len()),
                entity_id,
                entity_type: entity.entity_type.clone(),
                canonical: entity.canonical.clone(),
                match_kind: MatchKind::Fuzzy { score: best_score },
            });
        }

        None
    }

    /// Find the nearest match for a mention (for error reporting).
    pub fn find_nearest(&self, mention: &str) -> Option<NearestMatch> {
        let (best_score, best_entity) = self.best_fuzzy_match(mention);
        if best_score >= NEAREST_THRESHOLD {
            let entity = best_entity.unwrap();
            Some(NearestMatch {
                canonical: entity.canonical.clone(),
                entity_type: entity.entity_type.clone(),
                score: best_score,
            })
        } else {
            None
        }
    }

    fn best_fuzzy_match(&self, mention: &str) -> (f64, Option<&'a OntologyEntity>) {
        let mention_lower = mention.to_lowercase();
        let mut best_score = 0.0f64;
        let mut best_entity: Option<&'a OntologyEntity> = None;

        for entity in &self.ontology.entities {
            let all_aliases = std::iter::once(&entity.canonical).chain(entity.aliases.iter());
            for alias in all_aliases {
                let score =
                    strsim::normalized_damerau_levenshtein(&mention_lower, &alias.to_lowercase());
                if score > best_score {
                    best_score = score;
                    best_entity = Some(entity);
                }
            }
        }

        (best_score, best_entity)
    }

    fn build_alias_index(&self) -> Vec<AliasEntry<'a>> {
        let mut entries = Vec::new();
        for entity in &self.ontology.entities {
            // Canonical is implicitly an alias
            let canonical_lower = entity.canonical.to_lowercase();
            let word_count = canonical_lower.split_whitespace().count();
            entries.push(AliasEntry {
                alias_lower: canonical_lower,
                word_count,
                entity,
            });
            for alias in &entity.aliases {
                let alias_lower = alias.to_lowercase();
                let word_count = alias_lower.split_whitespace().count();
                entries.push(AliasEntry {
                    alias_lower,
                    word_count,
                    entity,
                });
            }
        }
        entries
    }
}

struct AliasEntry<'a> {
    alias_lower: String,
    word_count: usize,
    entity: &'a OntologyEntity,
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const NAMES: &[&str] = &[
    "Alice",
    "alice",
    "Bob Smith",
    "Carol",
    "Caroline",
    "Spectral",
    "spectral-graph",
    "İstanbul",
    "Straße",
    "STRASSE",
    "Ünïcödé",
    "O'Neil",
    "Jo",
    "Al",
    "",
    " ",
    "New York City",
    "Person12 Smith12",
    "Person21 Smith21",
    "Dana",
    "Dane",
    "Zoë",
];

fn edit(rng: &mut Rng, word: &str) -> String {
    let mut chars: Vec<char> = word.chars().collect();
    for _ in 0..rng.below(3) {
        let at = rng.below(chars.len() + 1);
        match rng.below(4) {
            0 => chars.insert(at, ['a', 'e', 'x', 'İ', 'ß'][rng.below(5)]),
            1 if at < chars.len() => {
                chars.remove(at);
            }
            2 if at < chars.len() => chars[at] = chars[at].to_ascii_uppercase(),
            3 if at + 1 < chars.len() => chars.swap(at, at + 1),
            _ => {}
        }
    }
    chars.into_iter().collect()
}

fn ontology(rng: &mut Rng) -> Ontology {
    let mut entities = Vec::new();
    for e in 0..rng.below(9) {
        let canonical = NAMES[rng.below(NAMES.len())].to_owned();
        let canonical = if e % 3 == 0 {
            format!("{canonical} {e}")
        } else {
            canonical
        };
        let count = rng.below(3);
        let aliases = (0..count)
            .map(|_| NAMES[rng.below(NAMES.len())].to_owned())
            .collect();
        entities.push(OntologyEntity {
            entity_type: ["person", "place"][e % 2].into(),
            canonical,
            aliases,
            visibility: Default::default(),
        });
    }
    Ontology {
        version: 1,
        entities,
        predicates: Vec::new(),
    }
}

#[test]
fn results_equal_the_reference() {
    for seed in 1..=300u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let ont = ontology(&mut rng);
        let prepared = AliasIndex::new(&ont);
        for threshold in [0.85, 0.01, 0.3, 0.5, 0.7, 0.95, 1.0, f64::NAN] {
            let old = Reference::new(&ont).with_fuzzy_threshold(threshold);
            let new = Canonicalizer::new(&ont).with_fuzzy_threshold(threshold);
            let shared = Canonicalizer::prepared(&ont, &prepared).with_fuzzy_threshold(threshold);
            for _ in 0..12 {
                let mut words = Vec::new();
                for _ in 0..1 + rng.below(5) {
                    let base = NAMES[rng.below(NAMES.len())];
                    words.push(edit(&mut rng, base));
                }
                let text = words.join([" ", ", ", " and "][rng.below(3)]);
                let expected = format!("{:?}", old.canonicalize(&text));
                assert_eq!(format!("{:?}", new.canonicalize(&text)), expected, "{text}");
                assert_eq!(format!("{:?}", shared.canonicalize(&text)), expected);
                for mention in [text.as_str(), words[0].as_str(), "", " ", "a", "İ", "ß"] {
                    let expected = format!("{:?}", old.resolve_one(mention));
                    assert_eq!(
                        format!("{:?}", new.resolve_one(mention)),
                        expected,
                        "{mention}"
                    );
                    assert_eq!(format!("{:?}", shared.resolve_one(mention)), expected);
                    let expected = format!("{:?}", old.find_nearest(mention));
                    assert_eq!(
                        format!("{:?}", new.find_nearest(mention)),
                        expected,
                        "{mention}"
                    );
                }
            }
        }
    }
}

/// The reference panicked here: a mention unlike every name scored 0.0,
/// which a threshold of zero accepted, with no entity to return.
#[test]
fn a_zero_threshold_matches_nothing_instead_of_panicking() {
    let empty = Ontology {
        version: 1,
        entities: Vec::new(),
        predicates: Vec::new(),
    };
    let c = Canonicalizer::new(&empty).with_fuzzy_threshold(0.0);
    assert!(c.resolve_one("anything").is_none());
    assert!(c.find_nearest("anything").is_none());
    let result = c.canonicalize("nothing matches here");
    assert!(result.matched.is_empty() && result.unresolved.is_empty());
    let ont = Ontology::from_toml(
        "version = 1\n[[entity]]\ntype = \"person\"\ncanonical = \"abc\"\nvisibility = \"private\"\n",
    )
    .unwrap();
    let c = Canonicalizer::new(&ont).with_fuzzy_threshold(0.0);
    assert!(c.resolve_one("xyz").is_none());
    assert_eq!(c.resolve_one("abd").unwrap().canonical, "abc");
}
