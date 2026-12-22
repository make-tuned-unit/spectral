//! An updated index must equal a fresh build of the same documents: the
//! same postings and statistics by key, and the same scores to the bit.
use super::*;
use std::collections::BTreeMap;

// A small, seeded generator, so every failure can be replayed.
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

const WORDS: &[&str] = &[
    "ferry",
    "lisbon",
    "garden",
    "plan",
    "friday",
    "the",
    "is",
    "of",
    "café",
    "naïve",
    "v2.3",
    "build",
    "builds",
    "building",
    "lock",
    "stale",
    "kpi",
    "dashboard",
    "region",
    "2024",
    "x86",
    "running",
    "ran",
    "runs",
    "dinner",
    "party",
    "recipe",
    "weekend",
    "it",
    "us",
];

fn text(rng: &mut Rng, unique: usize) -> String {
    let mut out = String::new();
    if rng.below(3) > 0 {
        for _ in 0..1 + rng.below(4) {
            out += WORDS[rng.below(WORDS.len())];
            out += " ";
        }
        out += "\n";
    }
    for _ in 0..rng.below(5) {
        for _ in 0..1 + rng.below(7) {
            out += WORDS[rng.below(WORDS.len())];
            out += " ";
        }
        // A word only this version of this document holds.
        if rng.below(4) == 0 {
            out += &format!("zq{unique} ");
        }
        out += [".", "?", "!", ";", "\n", ""][rng.below(6)];
        out += " ";
    }
    out
}

fn row(key: &str, text: &str) -> (String, String, String) {
    let (title, body) = text.split_once('\n').unwrap_or(("", text));
    (key.to_owned(), title.to_owned(), body.to_owned())
}

type Postings = Vec<(String, usize, usize)>;

#[derive(Debug, PartialEq)]
struct Canonical {
    docs: BTreeMap<String, (blake3::Hash, usize, u64, u64)>,
    terms: BTreeMap<String, (usize, Postings)>,
    grams: BTreeMap<Gram, Vec<(String, usize)>>,
    averages: (u64, u64),
    norms: BTreeMap<String, u64>,
}

fn canonical(index: &DocumentIndex) -> Canonical {
    let key = |slot: usize| index.docs[slot].as_ref().unwrap().key.clone();
    let norms = index.norms();
    let mut terms = BTreeMap::new();
    for (word, term) in &index.terms {
        let mut list: Postings = term
            .occurrences
            .iter()
            .map(|p| (key(p.doc), p.sentence, p.count))
            .collect();
        list.sort();
        terms.insert(word.to_string(), (term.frequency, list));
    }
    let mut grams = BTreeMap::new();
    for (gram, list) in &index.grams {
        let mut list: Vec<_> = list.iter().map(|p| (key(p.doc), p.count)).collect();
        list.sort();
        grams.insert(*gram, list);
    }
    let mut docs = BTreeMap::new();
    let mut weights = BTreeMap::new();
    for (slot, doc) in index.docs.iter().enumerate() {
        if let Some(d) = doc {
            let stats = (
                d.revision,
                d.sentences,
                d.words.to_bits(),
                d.grams.to_bits(),
            );
            docs.insert(d.key.clone(), stats);
            weights.insert(d.key.clone(), norms[slot].to_bits());
        }
    }
    Canonical {
        docs,
        terms,
        grams,
        averages: (index.word_avg.to_bits(), index.gram_avg.to_bits()),
        norms: weights,
    }
}

// Postings sorted and grouped by slot, every list matching what its
// documents record, and every free slot empty.
fn check_invariants(index: &DocumentIndex) {
    assert!(!index.incomplete);
    let mut posted = vec![(0, 0); index.docs.len()];
    for (word, term) in &index.terms {
        assert!(term.frequency > 0 && !term.occurrences.is_empty());
        let pairs: Vec<_> = term
            .occurrences
            .iter()
            .map(|p| (p.doc, p.sentence))
            .collect();
        assert!(pairs.windows(2).all(|w| w[0] < w[1]), "{word}: unsorted");
        assert_eq!(term.documents().count(), term.frequency);
        for group in term.documents() {
            let doc = index.docs[group[0].doc].as_ref().unwrap();
            assert!(doc.terms.iter().any(|t| **t == **word));
            assert!(group
                .iter()
                .all(|p| p.sentence < doc.sentences && p.count > 0));
            posted[group[0].doc].0 += 1;
        }
    }
    for list in index.grams.values() {
        assert!(!list.is_empty());
        assert!(list.windows(2).all(|w| w[0].doc < w[1].doc));
        for p in list {
            posted[p.doc].1 += 1;
        }
    }
    for (slot, doc) in index.docs.iter().enumerate() {
        match doc {
            Some(d) => {
                assert_eq!(index.keys[&d.key], slot);
                assert_eq!(posted[slot], (d.terms.len(), d.fragments.len()));
                assert!(d.sentences >= 1);
            }
            None => {
                assert!(index.free.contains(&slot));
                assert_eq!(posted[slot], (0, 0));
            }
        }
    }
    assert_eq!(index.keys.len() + index.free.len(), index.docs.len());
}

fn hits(index: &DocumentIndex, query: &str) -> Vec<(String, u64)> {
    let mut all = Vec::new();
    for ranking in [
        DocumentRanking::Bm25,
        DocumentRanking::TfIdf,
        DocumentRanking::Passage,
    ] {
        for unknown in [false, true] {
            for k in [3, usize::MAX] {
                let found = index.search_inner(query, k, ranking, unknown).unwrap();
                all.extend(
                    found
                        .into_iter()
                        .map(|h| (h.key.to_owned(), h.score.to_bits())),
                );
                all.push((String::new(), 0));
            }
        }
    }
    all
}

fn queries(rng: &mut Rng, unique: usize) -> Vec<String> {
    let mut out = vec![
        "Which recipe did I save for the weekend dinner party?".to_owned(),
        "I moved to Lisbon. Which ferry did I pick?".to_owned(),
        "naïve café builds".to_owned(),
        "v2.3 x86 2024".to_owned(),
        "unheard words only".to_owned(),
    ];
    for _ in 0..3 {
        let mut q = String::new();
        for _ in 0..1 + rng.below(5) {
            q += WORDS[rng.below(WORDS.len())];
            q += [" ", ". ", "? "][rng.below(3)];
        }
        q += &format!("zq{} unknownword", rng.below(unique + 1));
        out.push(q);
    }
    out
}

fn assert_fresh(
    index: &DocumentIndex,
    rows: &BTreeMap<String, String>,
    rng: &mut Rng,
    unique: usize,
) {
    let triples: Vec<_> = rows.iter().map(|(k, t)| row(k, t)).collect();
    let fresh = DocumentIndex::build(
        triples
            .iter()
            .map(|(k, t, b)| (k.as_str(), t.as_str(), b.as_str())),
    )
    .unwrap();
    check_invariants(index);
    check_invariants(&fresh);
    assert_eq!(canonical(index), canonical(&fresh));
    for q in queries(rng, unique) {
        assert_eq!(hits(index, &q), hits(&fresh, &q), "{q}");
    }
    let sorted = triples
        .iter()
        .map(|(k, t, b)| (k.as_str(), t.as_str(), b.as_str()));
    assert!(index.matches_rows(sorted, Visibility::Public));
}

#[test]
fn updates_equal_a_fresh_build() {
    for seed in 1..=10u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut unique = 0;
        let mut rows = BTreeMap::new();
        for i in 0..rng.below(12) {
            unique += 1;
            rows.insert(format!("k{i}"), text(&mut rng, unique));
        }
        let triples: Vec<_> = rows.iter().map(|(k, t)| row(k, t)).collect();
        let mut index = DocumentIndex::build(
            triples
                .iter()
                .map(|(k, t, b)| (k.as_str(), t.as_str(), b.as_str())),
        )
        .unwrap();
        assert_fresh(&index, &rows, &mut rng, unique);
        for _ in 0..12 {
            let mut expected = DocumentChanges::default();
            for _ in 0..1 + rng.below(4) {
                let key = format!("k{}", rng.below(16));
                unique += 1;
                match rng.below(4) {
                    0 => {
                        rows.remove(&key);
                    }
                    _ => {
                        rows.insert(key, text(&mut rng, unique));
                    }
                }
            }
            let before: BTreeMap<_, _> = index
                .keys()
                .map(|k| (k.to_owned(), *index.revision_of(k).unwrap()))
                .collect();
            for (k, t) in &rows {
                let (_, title, body) = row(k, t);
                match before.get(k) {
                    Some(r) if *r == revision(&title, &body) => expected.kept += 1,
                    Some(_) => {
                        expected.removed += 1;
                        expected.added += 1;
                    }
                    None => expected.added += 1,
                }
            }
            expected.removed += before.keys().filter(|k| !rows.contains_key(*k)).count();
            // Shuffle the input: an update must not depend on row order.
            let mut triples: Vec<_> = rows.iter().map(|(k, t)| row(k, t)).collect();
            for i in (1..triples.len()).rev() {
                triples.swap(i, rng.below(i + 1));
            }
            let changes = index
                .update(
                    triples
                        .iter()
                        .map(|(k, t, b)| (k.as_str(), t.as_str(), b.as_str())),
                )
                .unwrap();
            assert_eq!(changes, expected, "seed {seed}");
            assert_fresh(&index, &rows, &mut rng, unique);
        }
    }
}

#[test]
fn removing_a_words_last_holder_makes_it_unknown() {
    let mut index = DocumentIndex::build([
        ("a", "", "The ferry leaves. Lisbon ferry."),
        ("b", "", "Garden plan."),
        ("c", "", "The garden ferry."),
    ])
    .unwrap();
    index
        .update([("b", "", "Garden plan."), ("c", "", "The garden ferry.")])
        .unwrap();
    index.update([("b", "", "Garden plan.")]).unwrap();
    assert!(!index.terms.contains_key("ferri") && !index.terms.contains_key("lisbon"));
    let fresh = DocumentIndex::build([("b", "", "Garden plan.")]).unwrap();
    // A word nobody holds must not count towards the query's TF-IDF length.
    let q = "ferry garden. Lisbon plan.";
    assert_eq!(hits(&index, q), hits(&fresh, q));
    assert_eq!(canonical(&index), canonical(&fresh));
}

#[test]
fn a_failed_change_blocks_search_until_an_update_succeeds() {
    let mut index = DocumentIndex::build([("a", "", "ferry plan")]).unwrap();
    assert!(index.update([("b", "", "one"), ("b", "", "two")]).is_err());
    // A rejected update changes nothing.
    assert_eq!(
        index
            .search("ferry", 5, DocumentRanking::Bm25)
            .unwrap()
            .len(),
        1
    );
    index.begin();
    let twice = [("c", "", "x"), ("c", "", "y")].map(|(key, title, body)| NewDocument {
        key,
        title,
        body,
        stored: None,
    });
    assert!(index.insert(twice).is_err());
    assert!(index.search("ferry", 5, DocumentRanking::Bm25).is_err());
    assert!(!index.matches_rows([("a", "", "ferry plan")].into_iter(), Visibility::Public));
    // Even if "c" was already posted before failure, the next update must
    // recover first and rebuild it exactly once.
    let rows = [("a", "", "ferry plan"), ("c", "", "x")];
    index.update(rows).unwrap();
    let fresh = DocumentIndex::build(rows).unwrap();
    check_invariants(&index);
    assert_eq!(canonical(&index), canonical(&fresh));
    assert_eq!(
        index.search("x", 5, DocumentRanking::Bm25).unwrap().len(),
        1
    );
}

// The native tokenizer is exclusively borrowed for each batch. A nested
// query must take the independent SQL path, even within the same thread.
fn through_sql<T>(run: impl FnOnce() -> T) -> T {
    porter::batch(|_| {
        assert!(porter::batch(|_| Some(())).is_none());
        Some(run())
    })
    .expect("bundled SQLite FTS5 tokenizer")
}

#[test]
fn porter_and_sql_agree_on_term_order_counts_boundaries_and_reentry() {
    let terms = [
        "",
        " ",
        "Alpha\0BETA",
        "naïve NAÏVE cafes cafés",
        "İI Øø ẞß",
        "🤝 Ελληνικά \u{feff}試行",
        "re-running RUNS... running",
        "x_86_v2.3",
        "e\u{301} ε\u{301} \u{1f600}",
        "\u{2028}carriage\r\nreturn",
    ];
    let mut rows: Vec<_> = terms.iter().map(|s| s.to_string()).collect();
    let mut rng = Rng(987_654_321);
    for n in 0..128 {
        let mut s = text(&mut rng, n);
        for _ in 0..16 {
            s.push(char::from_u32(rng.below(0x110000) as u32).unwrap_or('\0'));
        }
        rows.push(s);
    }
    rows.push("v".repeat(32_768));
    let input = || rows.iter().map(String::as_str);
    let direct = porter::batch(|batch| {
        input()
            .map(|line| Some(batch.tokens(line)?.map(str::to_owned).collect::<Vec<_>>()))
            .collect::<Option<Vec<_>>>()
    })
    .unwrap();
    let read = || {
        (
            ordered_doc_terms(input()).unwrap(),
            stem_batch(input()).unwrap(),
            input().map(|s| query_terms(s).unwrap()).collect::<Vec<_>>(),
        )
    };
    let sql = through_sql(read);
    assert_eq!(direct, sql.0);
    assert_eq!(read(), sql);
    let over = "X".repeat(32_769);
    assert!(porter::batch(|b| b.tokens(&over).map(|_| ())).is_none());
    let mixed = ["before", &over, "after"];
    assert_eq!(
        ordered_doc_terms(mixed).unwrap(),
        through_sql(|| ordered_doc_terms(mixed)).unwrap()
    );
    assert_eq!(
        query_terms(&over).unwrap(),
        through_sql(|| query_terms(&over)).unwrap()
    );
}

#[test]
fn native_and_sql_search_agree_before_and_after_replacing_records() {
    let mut rng = Rng(317_273);
    let mut docs = (0..90)
        .map(|i| row(&format!("id{i}"), &text(&mut rng, i)))
        .collect::<Vec<_>>();
    let mut direct = DocumentIndex::build([]).unwrap();
    let mut sql = DocumentIndex::build([]).unwrap();
    let mut messages = ConversationIndex::build_scoped(Vec::new(), Visibility::Public).unwrap();
    let mut control = messages.clone();
    for pass in 0..3 {
        let rows = || {
            docs.iter()
                .map(|(k, t, b)| (k.as_str(), t.as_str(), b.as_str()))
        };
        let turns = || {
            rows()
                .enumerate()
                .map(|(i, (key, _, text))| ConversationRow {
                    key,
                    conversation: Some("current"),
                    text,
                    at: chrono::DateTime::from_timestamp(i as i64, 0),
                })
                .collect::<Vec<_>>()
        };
        direct.update(rows()).unwrap();
        messages.update(turns()).unwrap();
        through_sql(|| {
            sql.update(rows()).unwrap();
            control.update(turns()).unwrap();
        });
        assert_eq!(canonical(&direct), canonical(&sql));
        for q in queries(&mut rng, pass + 90) {
            assert_eq!(hits(&direct, &q), through_sql(|| hits(&sql, &q)));
            assert_eq!(
                messages.search(&q, 12, 6000).unwrap(),
                through_sql(|| control.search(&q, 12, 6000)).unwrap()
            );
        }
        docs.drain(..9);
        docs[14] = row(&docs[14].0, &text(&mut rng, 100 + pass));
        docs[15] = row(
            &format!("new-{pass}"),
            "Running café\nΔοκιμή. 東京 skyline.",
        );
        docs.reverse();
    }
}

#[test]
fn bulk_edits_compact_holes_without_changing_evidence_or_recounting_terms() {
    let mut rng = Rng(77813);
    let mut docs: Vec<_> = (0..271)
        .map(|i| {
            row(
                &format!("user/{i}"),
                &format!(
                    "title phrase {i}\nanchor anchor. Café! anchor. {}",
                    text(&mut rng, i)
                ),
            )
        })
        .collect();
    let mut index = DocumentIndex::build([]).unwrap();
    for (pass, remove, edit, add) in [
        (0, 0, 0, 0),
        (1, 7, 0, 0),
        (2, 56, 70, 34),
        (3, 0, 242, 0),
        (4, 163, 1, 2),
        (5, 999, 0, 0),
        (6, 0, 0, 96),
    ] {
        let count = remove.min(if pass == 0 { 0 } else { docs.len() });
        docs.drain(..count);
        let edits = edit.min(docs.len());
        for (i, (_, title, body)) in docs.iter_mut().enumerate().take(edits) {
            title.push_str(&format!("update{pass}"));
            body.push_str(&format!("\nnewly filed step {i}. anchor anchor!"));
        }
        for i in 0..add {
            docs.push(row(&format!("new{pass}/{i}"), &text(&mut rng, i)));
        }
        docs.reverse();
        let rows = || {
            docs.iter()
                .map(|(k, t, b)| (k.as_str(), t.as_str(), b.as_str()))
        };
        let changes = index.update(rows()).unwrap();
        let expected = if pass == 0 { docs.len() } else { edits + add };
        assert_eq!(
            changes,
            DocumentChanges {
                added: expected,
                removed: count + edits,
                kept: docs.len() - expected,
            }
        );
        let fresh = DocumentIndex::build(rows()).unwrap();
        check_invariants(&index);
        assert_eq!(canonical(&index), canonical(&fresh));
        for q in [
            "café anchor",
            "update3 anchor",
            "newly filed step",
            "garden title unseen",
        ] {
            assert_eq!(hits(&index, q), hits(&fresh, q));
        }
        assert_eq!(index.update(rows()).unwrap().kept, docs.len());
        assert!(
            index.norms.get().is_some(),
            "an unchanged corpus keeps its norms"
        );
    }
}
