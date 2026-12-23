//! A file with integer keys scores a whole brain without naming each row.
//! Every answer must equal one scored from the named rows, and a file that
//! holds anything else must take the general path.
use rusqlite::Connection;
use spectral_recognition::{
    fingerprint_stimulus, minhash::shingle_set, score_candidates, RecognitionConfig,
    RecognitionEngine, RecognitionResult, RecognitionStore, SqliteRecognitionStore, Verdict,
};

type Engine = RecognitionEngine<SqliteRecognitionStore>;

const TEXTS: usize = 56;

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
        ((self.0 >> 33) % sides as u64) as usize
    }

    fn text(&mut self, words: usize) -> String {
        const WORDS: [&str; 16] = [
            "the", "harbor", "ferry", "of", "ledger", "to", "Robin", "violin", "invoice", "42",
            "delayed", "gate", "Terminal", "approved", "granite", "lantern",
        ];
        let within = |dice: &mut Self| 2 + dice.roll(WORDS.len() - 1);
        let word = |dice: &mut Self| {
            let n = within(dice);
            WORDS[dice.roll(n)]
        };
        (0..words).map(|_| word(self)).collect::<Vec<_>>().join(" ")
    }
}

/// Spread over the whole range, so that some keys are negative integers.
fn hex(i: usize) -> String {
    format!(
        "{:016x}",
        (i as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15)
    )
}

/// The definition: every match by name, every shingle candidate.
fn by_name(store: &SqliteRecognitionStore, cfg: &RecognitionConfig, cue: &str) -> String {
    let prints = fingerprint_stimulus(cue, cfg);
    let mut shingles = Vec::new();
    if cfg.minhash.weight > 0.0 {
        let probe = shingle_set(cue, cfg.minhash.shingle);
        shingles = store.shingle_matches(&probe).unwrap();
    }
    text(&score_candidates(
        &prints,
        &store.lookup_pairs(&prints.pair_hashes).unwrap(),
        &store.lookup_grams(&prints.gram_hashes).unwrap(),
        &shingles,
        store.enrolled_count().unwrap(),
        &cfg.score,
        cfg.minhash.weight,
        cfg.minhash.min_similarity,
    ))
}

fn text(r: &RecognitionResult) -> String {
    serde_json::to_string(r).unwrap()
}

/// Whether the store scored this cue itself.
fn direct(engine: &Engine, cfg: &RecognitionConfig, cue: &str) -> bool {
    let probe = shingle_set(cue, cfg.minhash.shingle);
    let prints = fingerprint_stimulus(cue, cfg);
    engine
        .store()
        .score_all(&prints, &probe, cfg)
        .unwrap()
        .is_some()
}

struct Brain {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    engine: Engine,
    cfg: RecognitionConfig,
    texts: Vec<String>,
    dice: Dice,
}

fn brain(seed: u64, cfg: RecognitionConfig, text_layout: bool) -> Brain {
    let mut dice = Dice(seed);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recognition.db");
    if text_layout {
        SqliteRecognitionStore::create_text_layout(&path).unwrap();
    }
    let store = SqliteRecognitionStore::open(&path).unwrap();
    let mut engine = Engine::new(store, cfg.clone());
    let mut texts: Vec<String> = Vec::new();
    for i in 0..TEXTS {
        // Every fifth text repeats an earlier one, for ties down to the ID.
        let words = 3 + dice.roll(30);
        let text = match i % 5 {
            4 => texts[dice.roll(i)].clone(),
            _ => dice.text(words),
        };
        engine.enroll_versioned(&hex(i), &text, "v").unwrap();
        texts.push(text);
    }
    Brain {
        _dir: dir,
        path,
        engine,
        cfg,
        texts,
        dice,
    }
}

impl Brain {
    /// Compare stored, shortened, extended, new and empty cues. Returns how
    /// many the store scored itself, of how many, and how many were named.
    fn compare(&mut self) -> (usize, usize, usize) {
        let (mut own, mut all, mut named) = (0, 0, 0);
        for i in 0..self.texts.len() {
            let stored = self.texts[i].clone();
            let words: Vec<_> = stored.split(' ').collect();
            let more = self.dice.text(9);
            for cue in [
                stored.clone(),
                words[words.len() / 3..].join(" "),
                format!("{more} {stored} {more}"),
                self.dice.text(1 + i % 40),
                String::new(),
            ] {
                let found = self.engine.recognize(&cue).unwrap();
                named += usize::from(matches!(found.verdict, Verdict::Recognized { .. }));
                let expected = by_name(self.engine.store(), &self.cfg, &cue);
                assert_eq!(text(&found), expected, "{cue:?}");
                own += usize::from(direct(&self.engine, &self.cfg, &cue));
                all += 1;
            }
        }
        (own, all, named)
    }

    fn sql(&self, sql: &str) -> usize {
        Connection::open(&self.path)
            .unwrap()
            .execute(sql, [])
            .unwrap()
    }
}

#[test]
fn integer_keys_give_the_answers_of_named_rows() {
    let plain = RecognitionConfig::default;
    let mut few = plain();
    (few.score.max_traces, few.score.max_evidence) = (1, 0);
    let mut many = plain();
    (many.score.max_traces, many.score.max_evidence) = (50, 500);
    many.score.discriminative_margin = true;
    let mut no_shingles = plain();
    no_shingles.minhash.weight = 0.0;
    let mut names = 0;
    for (seed, cfg) in [plain(), few, many, no_shingles].into_iter().enumerate() {
        let mut brain = brain(seed as u64 + 1, cfg, false);
        let (own, all, named) = brain.compare();
        assert_eq!(own, all);
        names += named;
        // Forgotten and edited rows leave no key behind.
        for i in (0..TEXTS - 1).step_by(7) {
            assert!(brain.engine.forget(&hex(i)).unwrap());
            let id = hex(i + 1);
            brain
                .engine
                .enroll_versioned(&id, "granite lantern at gate 42", "w")
                .unwrap();
        }
        let (own, all, _) = brain.compare();
        assert_eq!(own, all);
    }
    assert!(names > 60, "{names}");
}

#[test]
fn anything_but_integer_keys_takes_the_general_path() {
    let cfg = RecognitionConfig::default;
    // A file written before integer keys.
    let (own, ..) = brain(11, cfg(), true).compare();
    assert_eq!(own, 0);

    // One ID that is no hex key, among many that are.
    let mut mixed = brain(12, cfg(), false);
    let shared = mixed.texts[3].clone();
    mixed.engine.enroll("visit-7", &shared).unwrap();
    assert!(!direct(&mixed.engine, &cfg(), &shared));
    let (own, all, _) = mixed.compare();
    assert!(own < all && own > 0, "{own} of {all}");

    // Another label under the same hash, as a collision would leave.
    let mut collided = brain(13, cfg(), false);
    let changed = collided.sql(
        "UPDATE recognition_pairs SET label = 'other~words' WHERE memory_key IN
         (SELECT memory_key FROM recognition_pairs ORDER BY memory_key LIMIT 1)",
    );
    assert!(changed > 0);
    let (own, all, _) = collided.compare();
    assert!(own < all && own > 0, "{own} of {all}");
}

#[test]
fn shingles_without_their_signature_do_not_vote() {
    let mut brain = brain(21, RecognitionConfig::default(), false);
    assert!(brain.sql("DELETE FROM recognition_minhash_sig WHERE memory_key % 2 = 0") > 10);
    let (own, all, _) = brain.compare();
    assert_eq!(own, all);
}

/// Without its table the shingle channel is silent on this path, as it has
/// always been, and the other channels still answer.
#[test]
fn a_missing_shingle_table_leaves_the_other_channels() {
    let brain = brain(31, RecognitionConfig::default(), false);
    let cue = brain.texts[0].clone();
    brain.sql("DROP TABLE recognition_minhash_bands");
    let found = brain.engine.recognize(&cue).unwrap();
    assert!(!found.traces.is_empty());
    assert!(found
        .evidence
        .iter()
        .all(|e| !e.feature.contains("minhash")));
}
