//! Independent fixed-three-record control. Only the benchmark's isolated
//! decimal strings are variable. No Spectral templates or indexes are used.
use std::collections::HashMap;

struct Row<'a> {
    words: Vec<&'a str>,
    values: Vec<&'a str>,
}

impl<'a> Row<'a> {
    fn parse(text: &'a str) -> Self {
        let mut values = Vec::new();
        let words = text
            .split_ascii_whitespace()
            .map(|word| {
                if word.bytes().all(|b| b.is_ascii_digit()) {
                    values.push(word);
                    "#"
                } else {
                    word
                }
            })
            .collect();
        Self { words, values }
    }

    fn contains(&self, cue: &Row<'_>) -> bool {
        if self.values.len() != cue.values.len() || self.words.len() < cue.words.len() {
            return false;
        }
        let mut it = self.words.iter();
        cue.words.iter().all(|word| it.any(|w| w == word))
    }
}

fn consistent(cues: &[Row<'_>; 3], records: [&Row<'_>; 3]) -> bool {
    // Compare equality for every pair, including within each record.
    let pairs: Vec<_> = cues
        .iter()
        .zip(records)
        .flat_map(|(a, b)| a.values.iter().zip(&b.values))
        .collect();
    pairs
        .iter()
        .enumerate()
        .all(|(i, (a, b))| pairs[..i].iter().all(|(x, y)| (a == x) == (b == y)))
}

pub type Path = [usize; 4]; // episode, first, middle, final
type Posting<'a> = HashMap<(&'a str, usize), Vec<(usize, usize)>>;

pub struct Reference<'a> {
    history: Vec<Vec<Row<'a>>>,
    postings: Posting<'a>,
}

impl<'a> Reference<'a> {
    pub fn new(history: &'a [Vec<String>]) -> Self {
        let mut postings = Posting::new();
        let history = history
            .iter()
            .enumerate()
            .map(|(i, run)| {
                run.iter()
                    .enumerate()
                    .map(|(j, text)| {
                        let row = Row::parse(text);
                        for &word in &row.words {
                            let hits = postings.entry((word, row.values.len())).or_default();
                            if hits.last() != Some(&(i, j)) {
                                hits.push((i, j));
                            }
                        }
                        row
                    })
                    .collect()
            })
            .collect();
        Self { history, postings }
    }

    fn at(&self, i: usize, end: usize, cues: &[Row<'_>; 3], mut emit: impl FnMut(Path, bool)) {
        let rows = &self.history[i];
        if end < 2 || end >= rows.len() || !rows[end].contains(&cues[2]) {
            return;
        }
        for (a, b) in [(3, 2), (3, 1), (2, 1)] {
            if end >= a && rows[end - a].contains(&cues[0]) && rows[end - b].contains(&cues[1]) {
                emit(
                    [i, end - a, end - b, end],
                    consistent(cues, [&rows[end - a], &rows[end - b], &rows[end]]),
                );
            }
        }
    }

    pub fn scan(&self, texts: [&str; 3]) -> (Vec<Path>, Vec<Path>) {
        let cues = texts.map(Row::parse);
        let mut bound = Vec::new();
        let mut loose = Vec::new();
        for (i, run) in self.history.iter().enumerate() {
            for end in 2..run.len() {
                self.at(i, end, &cues, |path, ok| {
                    loose.push(path);
                    if ok {
                        bound.push(path);
                    }
                });
            }
        }
        (bound, loose)
    }

    pub fn indexed(&self, texts: [&str; 3]) -> Vec<Path> {
        let cues = texts.map(Row::parse);
        let mut best: Option<(usize, &[(usize, usize)])> = None;
        for (i, row) in cues.iter().enumerate() {
            for &word in &row.words {
                let Some(hits) = self.postings.get(&(word, row.values.len())) else {
                    return vec![];
                };
                if best.is_none_or(|(_, current)| hits.len() <= current.len()) {
                    best = Some((i, hits));
                }
            }
        }
        let (pos, hits) = best.unwrap();
        let mut paths = Vec::new();
        let mut last = None;
        for &(i, j) in hits {
            let low = j + 2 - pos;
            let high = low + usize::from(pos != 2);
            for end in low..=high {
                if last != Some((i, end)) {
                    self.at(i, end, &cues, |path, ok| {
                        if ok {
                            paths.push(path)
                        }
                    });
                    last = Some((i, end));
                }
            }
        }
        paths
    }
}
