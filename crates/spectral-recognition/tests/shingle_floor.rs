//! Both SQLite paths skip shingle candidates that the scorer would ignore,
//! and look up signatures only for the rest. Every answer must equal one
//! scored from the complete candidate list.
use rusqlite::Connection;
use spectral_recognition::{
    fingerprint_stimulus, minhash::shingle_set, score_candidates, RecognitionConfig,
    RecognitionEngine, RecognitionResult, RecognitionScope, RecognitionStore,
    SqliteRecognitionStore,
};
use std::collections::{HashMap, HashSet};

type Engine = RecognitionEngine<SqliteRecognitionStore>;

/// A small deterministic generator, so a failure can be repeated.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
        ((self.0 >> 33) % sides as u64) as usize
    }

    /// Few words, the first ones often, so that texts share many shingles.
    fn text(&mut self, words: usize) -> String {
        const WORDS: [&str; 14] = [
            "the", "harbor", "ferry", "of", "ledger", "to", "Robin", "violin", "invoice", "42",
            "delayed", "gate", "Terminal", "approved",
        ];
        let words: Vec<_> = (0..words)
            .map(|_| {
                let within = 2 + self.roll(WORDS.len() - 1);
                WORDS[self.roll(within)]
            })
            .collect();
        words.join(" ")
    }
}

fn id(i: usize) -> String {
    match i % 3 {
        0 => format!(
            "{:016x}",
            (i as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ),
        1 => format!("visit-{i}"),
        _ => format!("{}", 100_000 + i),
    }
}

/// Every candidate, from the query that checks and returns all of them.
fn reference(
    store: &SqliteRecognitionStore,
    cfg: &RecognitionConfig,
    cue: &str,
    scope: Option<&HashSet<String>>,
) -> RecognitionResult {
    let prints = fingerprint_stimulus(cue, cfg);
    let mut pairs = store.lookup_pairs(&prints.pair_hashes).unwrap();
    let mut grams = store.lookup_grams(&prints.gram_hashes).unwrap();
    if let Some(scope) = scope {
        for rows in [&mut pairs, &mut grams] {
            rows.retain(|m| scope.contains(&m.memory_id));
            let mut holders: HashMap<u64, HashSet<String>> = HashMap::new();
            for m in rows.iter() {
                let ids = holders.entry(m.hash).or_default();
                ids.insert(m.memory_id.clone());
            }
            for m in rows {
                m.doc_frequency = holders[&m.hash].len();
            }
        }
    }
    let mut shingles = Vec::new();
    if cfg.minhash.weight > 0.0 {
        let probe = shingle_set(cue, cfg.minhash.shingle);
        shingles = store.shingle_matches(&probe).unwrap();
        shingles.retain(|m| scope.is_none_or(|s| s.contains(&m.memory_id)));
    }
    score_candidates(
        &prints,
        &pairs,
        &grams,
        &shingles,
        scope.map_or_else(|| store.enrolled_count().unwrap(), HashSet::len),
        &cfg.score,
        cfg.minhash.weight,
        cfg.minhash.min_similarity,
    )
}

fn bytes(r: &RecognitionResult) -> String {
    serde_json::to_string(r).unwrap()
}

/// Returns how many compared answers rested on shingles, and how many of the
/// scoped ones had an incomplete memory above the floor.
fn compare_everywhere(seed: u64, text_layout: bool, incomplete: bool) -> (usize, usize) {
    let mut dice = Dice(seed);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recognition.db");
    if text_layout {
        SqliteRecognitionStore::create_text_layout(&path).unwrap();
    }
    let mut writer = Engine::new(
        SqliteRecognitionStore::open(&path).unwrap(),
        RecognitionConfig::default(),
    );
    let mut texts: Vec<String> = Vec::new();
    for i in 0..90 {
        // Every fourth text repeats an earlier one, so classes exceed any
        // limit on how many of their members are scored.
        let text = match i % 4 {
            3 => texts[dice.roll(3)].clone(),
            _ => {
                let words = 1 + dice.roll(24);
                dice.text(words)
            }
        };
        writer.enroll(&id(i), &text).unwrap();
        texts.push(text);
    }
    let mut removed = HashSet::new();
    if incomplete {
        let raw = Connection::open(&path).unwrap();
        let ids: Vec<String> = (0..90).filter(|_| dice.roll(6) == 0).map(id).collect();
        let forget = if text_layout {
            "memory_id"
        } else {
            "memory_key"
        };
        for id in ids {
            // The integer form of a hex ID, as the store writes it.
            let key = (id.len() == 16 && !text_layout)
                .then(|| (u64::from_str_radix(&id, 16).unwrap() ^ (1 << 63)) as i64);
            let sql = format!("DELETE FROM recognition_minhash_sig WHERE {forget}=?1");
            let gone = match key {
                Some(key) => raw.execute(&sql, [key]),
                None => raw.execute(&sql, [&id]),
            };
            assert_eq!(gone.unwrap(), 1);
            removed.insert(id);
        }
        assert!(!removed.is_empty());
    }
    let visible: HashSet<String> = (0..90).filter(|_| dice.roll(5) != 0).map(id).collect();
    let session: HashSet<String> = (0..90).filter(|_| dice.roll(8) == 0).map(id).collect();
    let rest: HashSet<String> = visible.difference(&session).cloned().collect();
    let scope: RecognitionScope = visible.iter().cloned().collect();
    let (mut rested, mut fell_back) = (0, 0);
    for (floor, weight, traces, evidence) in [
        (0.15, 3.0, 5, 12),
        (0.0, 3.0, 2, 3),
        (0.2, 3.0, 5, 12),
        (1.0 / 3.0, 0.5, 1, 0),
        (0.5, 3.0, 40, 60),
        (1.0, 3.0, 5, 12),
        (1.5, 3.0, 5, 12),
        (f64::NAN, 3.0, 5, 12),
        (0.15, 0.0, 5, 12),
    ] {
        let mut cfg = RecognitionConfig::default();
        cfg.minhash.min_similarity = floor;
        cfg.minhash.weight = weight;
        cfg.score.max_traces = traces;
        cfg.score.max_evidence = evidence;
        cfg.score.discriminative_margin = traces == 5;
        let store = SqliteRecognitionStore::open_read_only(&path).unwrap();
        let reader = Engine::new(store, cfg.clone());
        let mut dice = Dice(seed ^ 0xa5a5);
        for round in 0..24 {
            let cue = match round % 3 {
                0 => texts[dice.roll(texts.len())].clone(),
                1 => {
                    let words = 1 + dice.roll(20);
                    dice.text(words)
                }
                _ => format!("{} {}", texts[dice.roll(3)], dice.text(3)),
            };
            let context = format!("{cue:?}, floor {floor}, weight {weight}, text {text_layout}");
            let store = reader.store();
            let open = reader.recognize(&cue).unwrap();
            assert_eq!(
                bytes(&open),
                bytes(&reference(store, &cfg, &cue, None)),
                "{context}"
            );
            let expected = reference(store, &cfg, &cue, Some(&visible));
            // The second call answers from the posting cache.
            for _ in 0..2 {
                let scoped = reader.recognize_prepared(&cue, &scope).unwrap();
                assert_eq!(bytes(&scoped), bytes(&expected), "scoped {context}");
            }
            let without = reader
                .recognize_prepared_excluding(&cue, &scope, &session)
                .unwrap();
            assert_eq!(
                bytes(&without),
                bytes(&reference(store, &cfg, &cue, Some(&rest))),
                "without a session {context}"
            );
            rested += usize::from(
                expected
                    .evidence
                    .iter()
                    .any(|e| e.feature.contains("minhash")),
            );
            let probe = shingle_set(&cue, cfg.minhash.shingle);
            fell_back += usize::from(removed.iter().any(|id| {
                let text = &texts[(0..90).find(|&i| self::id(i) == *id).unwrap()];
                let shared = shingle_set(text, 2)
                    .iter()
                    .filter(|h| probe.contains(h))
                    .count();
                visible.contains(id) && shared as f64 / probe.len() as f64 >= floor && shared > 0
            }));
        }
    }
    (rested, fell_back)
}

#[test]
fn skipping_what_the_scorer_ignores_changes_no_answer() {
    std::thread::scope(|s| {
        for (text_layout, incomplete) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            s.spawn(move || {
                let (mut rested, mut fell_back) = (0, 0);
                for seed in 1..=3 {
                    let seen = compare_everywhere(seed * 7919, text_layout, incomplete);
                    rested += seen.0;
                    fell_back += seen.1;
                }
                assert!(rested > 100, "only {rested} answers rested on shingles");
                assert_eq!(fell_back > 50, incomplete, "{fell_back} incomplete");
            });
        }
    });
}

/// The query used to bind one variable per shingle, and SQLite limits those.
/// Past the limit the general path scored without the channel and said
/// nothing, while the scoped path kept it.
#[test]
fn a_very_long_cue_keeps_its_shingles_on_both_paths() {
    let dir = tempfile::tempdir().unwrap();
    let mut engine = Engine::new(
        SqliteRecognitionStore::open(&dir.path().join("recognition.db")).unwrap(),
        RecognitionConfig::default(),
    );
    let text: String = (0..34_000).map(|i| format!("w{i} ")).collect();
    let probe = shingle_set(&text, 2);
    assert!(engine.store().shingle_matches(&probe).is_err(), "no limit");
    engine.enroll("long", &text).unwrap();
    let scope: RecognitionScope = ["long".to_owned()].into_iter().collect();
    let open = engine.recognize(&text).unwrap();
    assert!(open.evidence.iter().any(|e| e.feature.contains("1.00")));
    assert_eq!(
        bytes(&open),
        bytes(&engine.recognize_prepared(&text, &scope).unwrap())
    );
}
