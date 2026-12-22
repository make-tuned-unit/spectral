//! Independent sparse controls. SQLite supplies only token boundaries, Porter
//! stems and Unicode folding. Neither the ranking engine nor any reference
//! metadata is used to compute the scores.
use anyhow::{ensure, Result};
use rusqlite::Connection;
use std::collections::HashMap;

pub(super) fn tokenize<'a>(texts: impl Iterator<Item = &'a str>) -> Result<Vec<Vec<u32>>> {
    let mut db = Connection::open_in_memory()?;
    db.execute_batch(
        "PRAGMA temp_store=MEMORY;
         CREATE VIRTUAL TABLE inputs USING fts5(text,tokenize='porter unicode61');
         CREATE VIRTUAL TABLE tokens USING fts5vocab(inputs,'instance');",
    )?;
    let mut vocab = HashMap::<String, u32>::new();
    let mut tokens = Vec::new();
    let mut stream = texts.peekable();
    while stream.peek().is_some() {
        let tx = db.transaction()?;
        let base = tokens.len();
        {
            let mut ins = tx.prepare_cached("INSERT INTO inputs(rowid,text) VALUES(?1,?2)")?;
            for (i, s) in (&mut stream).take(2048).enumerate() {
                ins.execute(rusqlite::params![i + 1, s])?;
                tokens.push(Vec::new());
            }
            let mut stmt = tx.prepare_cached("SELECT term,doc,offset FROM tokens ORDER BY term")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let text = row.get_ref(0)?.as_str()?;
                let next = u32::try_from(vocab.len() + 1)?;
                let id = if let Some(&id) = vocab.get(text) {
                    id
                } else {
                    vocab.insert(text.to_owned(), next);
                    next
                };
                let doc = row.get::<_, usize>(1)?;
                let pos = row.get::<_, usize>(2)?;
                let words = &mut tokens[base + doc - 1];
                if pos >= words.len() {
                    words.resize(pos + 1, 0);
                }
                ensure!(words[pos] == 0, "extra term at offset");
                words[pos] = id;
            }
        }
        tx.rollback()?;
    }
    ensure!(
        tokens.iter().flatten().all(|&id| id != 0),
        "missing token offset"
    );
    Ok(tokens)
}

pub(super) fn features(words: &[u32]) -> impl Iterator<Item = u64> + '_ {
    words.iter().map(|&w| u64::from(w)).chain(
        words
            .windows(2)
            .map(|w| (u64::from(w[0]) << 32) | u64::from(w[1])),
    )
}

fn frequencies(words: &[u32], bag: &mut Vec<u64>, mut visit: impl FnMut(u64, usize)) {
    bag.clear();
    bag.extend(features(words));
    bag.sort_unstable();
    let mut i = 0;
    while i < bag.len() {
        let mut j = i + 1;
        while j < bag.len() && bag[i] == bag[j] {
            j += 1;
        }
        visit(bag[i], j - i);
        i = j;
    }
}

struct Posting {
    id: u32,
    count: u32,
}

#[derive(Default)]
struct Term {
    bm25: f64,
    cosine: f64,
    postings: Vec<Posting>,
}

pub(super) struct Index {
    terms: HashMap<u64, Term>,
    lengths: Vec<f64>,
    norms: Vec<f64>,
}

pub(super) struct Scores {
    pub bm25: Vec<f64>,
    pub cosine: Vec<f64>,
}

impl Index {
    /// BM25 uses words, k1=1.2 and b=0.75. Cosine uses unigrams and
    /// adjacent bigrams, logarithmic TF and smoothed IDF.
    pub(super) fn new(rows: &[Vec<u32>], include: impl Fn(usize) -> bool) -> Result<Self> {
        let mut terms = HashMap::<u64, Term>::new();
        let mut lengths = vec![0.0; rows.len()];
        let mut n = 0;
        let mut bag = Vec::new();
        for (i, words) in rows.iter().enumerate().filter(|(i, _)| include(*i)) {
            let id = u32::try_from(i)?;
            u32::try_from(words.len())?;
            n += 1;
            lengths[i] = words.len() as f64;
            frequencies(words, &mut bag, |key, tf| {
                terms.entry(key).or_default().postings.push(Posting {
                    id,
                    count: tf as u32,
                });
            });
        }
        ensure!(n > 0, "empty retrieval domain");
        let n = n as f64;
        let avg = lengths.iter().sum::<f64>().max(1.0) / n;
        for length in &mut lengths {
            *length = 1.2 * (0.25 + 0.75 * (*length / avg));
        }
        let mut norms = vec![0.0; rows.len()];
        // Exact iteration order independent of map seeding.
        let mut sorted: Vec<_> = terms.iter_mut().collect();
        sorted.sort_unstable_by_key(|(&k, _)| k);
        for (&key, term) in sorted {
            let df = term.postings.len() as f64;
            if key <= u64::from(u32::MAX) {
                term.bm25 = (1.0 + (n - df + 0.5) / (df + 0.5)).ln();
            }
            term.cosine = 1.0 + ((n + 1.0) / (df + 1.0)).ln();
            for p in &term.postings {
                let v = (1.0 + f64::from(p.count).ln()) * term.cosine;
                norms[p.id as usize] += v * v;
            }
        }
        for n in &mut norms {
            *n = n.sqrt();
        }
        Ok(Self {
            terms,
            lengths,
            norms,
        })
    }

    pub(super) fn score(&self, query: &[u32]) -> Scores {
        let mut bm25 = vec![0.0; self.norms.len()];
        let mut cosine = vec![0.0; self.norms.len()];
        let mut norm = 0.0;
        frequencies(query, &mut Vec::new(), |key, qt| {
            if let Some(t) = self.terms.get(&key) {
                let bm = t.bm25 * qt as f64 * 2.2;
                let q = (1.0 + (qt as f64).ln()) * t.cosine;
                norm += q * q;
                for p in &t.postings {
                    let i = p.id as usize;
                    let tf = f64::from(p.count);
                    bm25[i] += bm * tf / (tf + self.lengths[i]);
                    cosine[i] += q * ((1.0 + tf.ln()) * t.cosine);
                }
            }
        });
        let norm = norm.sqrt();
        for (v, d) in cosine.iter_mut().zip(&self.norms) {
            if *v > 0.0 {
                *v /= norm * d;
            }
        }
        Scores { bm25, cosine }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_use_training_document_frequencies_and_consistent_tokens() -> Result<()> {
        let mut texts = vec![""; 2050];
        texts[0] = "jump Jumped";
        texts[1] = "other";
        texts[2048] = "jumping jumps";
        texts[2049] = "other";
        let tokens = tokenize(texts.into_iter())?;
        assert_eq!(tokens[0], tokens[2048]);
        assert_eq!(tokens[1], tokens[2049]);
        assert_eq!(tokens[0].len(), 2);
        let i = Index::new(&tokens, |i| i < 2)?;
        let scores = i.score(&tokens[2048]);
        let expected = 2.0 * 2_f64.ln() * 2.2 * 2.0 / (2.0 + 1.2 * (0.25 + 0.75 * 2.0 / 1.5));
        assert!((scores.bm25[0] - expected).abs() < 1e-12);
        assert!((scores.cosine[0] - 1.0).abs() < 1e-12);
        for i in [1, 2048, 2049] {
            assert_eq!(scores.cosine[i], 0.0);
            assert_eq!(scores.bm25[i], 0.0);
        }
        Ok(())
    }
}
