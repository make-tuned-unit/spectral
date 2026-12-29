//! Posting lists of new messages. The same words come back in message after
//! message, and neither their stems nor their fragments depend on what is
//! around them. So work each distinct word out once, and look it up after that.
use super::{first_person, may_name_date, Posting};
use crate::document::{grams, visit_terms, Gram, GramMap, GramState};
use spectral_core::text::{eight, low_bytes, separators};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hash, Hasher};
use std::ops::Range;

/// The postings of some texts, numbered from zero in the order given.
pub(super) struct Postings {
    /// Which of `lists` belongs to each stem and to each fragment.
    words: HashMap<String, usize>,
    grams: GramMap<usize>,
    lists: Vec<List>,
    pub counts: Vec<Counts>,
}

/// What the words of a text add up to.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Counts {
    pub words: u64,
    pub grams: u64,
    pub first_person: usize,
    /// If not, [super::extract_event_dates] finds nothing in the text.
    pub may_name_date: bool,
}

/// A piece of text, and what it adds to a text each time it occurs.
struct Piece<'t> {
    text: &'t str,
    times: usize,
    lists: Vec<usize>,
    counts: Counts,
}

#[derive(Default)]
struct List {
    postings: Vec<Posting>,
    /// How often its pieces occur, so no less than its final length.
    times: usize,
    /// One more than the slot at its end, which is slow to go and read.
    after: usize,
}

impl List {
    fn count(&mut self, slot: usize) {
        if self.after > slot {
            let last = self.postings.last_mut().expect("counted before");
            last.count += 1;
        } else {
            self.after = slot + 1;
            let slot = slot as u32;
            self.postings.push(Posting { slot, count: 1 });
        }
    }
}

impl Postings {
    pub fn of(texts: &[&str]) -> anyhow::Result<Self> {
        let (mut pieces, order) = distinct_pieces(texts);
        anyhow::ensure!(u32::try_from(pieces.len()).is_ok(), "too many words");
        let mut lists = Vec::<List>::new();
        let new = |lists: &mut Vec<List>| {
            lists.push(List::default());
            lists.len() - 1
        };
        let mut fragments = GramMap::<usize>::default();
        for piece in &mut pieces {
            piece.counts.first_person = first_person(piece.text);
            piece.counts.may_name_date = may_name_date(piece.text);
            grams(piece.text, |gram| {
                let list = *fragments.entry(gram).or_insert_with(|| new(&mut lists));
                lists[list].times += piece.times;
                piece.lists.push(list);
                piece.counts.grams += 1;
            });
        }
        let mut words = HashMap::<String, usize>::new();
        let names: Vec<_> = pieces.iter().map(|piece| piece.text).collect();
        visit_terms(&names, |i, word| {
            let list = words.get(word).copied().unwrap_or_else(|| {
                let list = new(&mut lists);
                words.insert(word.to_owned(), list);
                list
            });
            let piece = &mut pieces[i];
            lists[list].times += piece.times;
            piece.lists.push(list);
            piece.counts.words += 1;
        })?;

        for list in &mut lists {
            list.postings.reserve_exact(list.times);
        }
        let mut counts = Vec::with_capacity(texts.len());
        let mut start = 0;
        for (slot, &end) in order.ends.iter().enumerate() {
            let mut all = Counts::default();
            for &piece in &order.pieces[start..end] {
                let piece = &pieces[piece as usize];
                for &list in &piece.lists {
                    lists[list].count(slot);
                }
                all.words += piece.counts.words;
                all.grams += piece.counts.grams;
                all.first_person += piece.counts.first_person;
                all.may_name_date |= piece.counts.may_name_date;
            }
            counts.push(all);
            start = end;
        }
        Ok(Self {
            words,
            grams: fragments,
            lists,
            counts,
        })
    }

    /// Move every list behind the one its term has already. The first text
    /// takes slot `base`.
    pub fn append_to(
        mut self,
        words: &mut HashMap<String, Vec<Posting>>,
        grams: &mut GramMap<Vec<Posting>>,
        word_ends: &mut Ends<String>,
        gram_ends: &mut Ends<Gram>,
        base: usize,
    ) {
        append(self.words, &mut self.lists, words, word_ends, base as u32);
        append(self.grams, &mut self.lists, grams, gram_ends, base as u32);
    }
}

/// A term occurs here just once, at its last posting. Removing a suffix
/// only needs the lists that end in it.
#[derive(Clone, Default)]
pub(super) struct Ends<K>(HashMap<u32, HashSet<K>>);

impl<K: Eq + Hash + Clone> Ends<K> {
    fn add(&mut self, term: K, list: &[Posting]) {
        let slot = list.last().expect("nonempty list").slot;
        self.0.entry(slot).or_default().insert(term);
    }

    fn take(&mut self, term: &K, slot: u32) -> K {
        let terms = self.0.get_mut(&slot).expect("list end");
        let term = terms.take(term).expect("indexed term");
        if terms.is_empty() {
            self.0.remove(&slot);
        }
        term
    }

    pub fn truncate<S: BuildHasher>(
        &mut self,
        all: &mut HashMap<K, Vec<Posting>, S>,
        removed: Range<usize>,
    ) {
        let kept = removed.start as u32;
        for slot in removed {
            let Some(terms) = self.0.remove(&(slot as u32)) else {
                continue;
            };
            for term in terms {
                let list = all.get_mut(&term).expect("indexed term");
                while list.last().is_some_and(|p| p.slot >= kept) {
                    list.pop();
                }
                if list.is_empty() {
                    all.remove(&term);
                } else {
                    self.add(term, list);
                }
            }
        }
    }

    pub fn renumber<S: BuildHasher>(
        &mut self,
        all: &mut HashMap<K, Vec<Posting>, S>,
        moved: &[Option<usize>],
    ) {
        self.0.clear();
        all.retain(|term, list| {
            if !super::renumber(list, moved) {
                return false;
            }
            self.add(term.clone(), list);
            true
        });
    }
}

fn append<K: Eq + Hash + Clone, S: BuildHasher>(
    terms: HashMap<K, usize, S>,
    lists: &mut [List],
    all: &mut HashMap<K, Vec<Posting>, S>,
    ends: &mut Ends<K>,
    base: u32,
) {
    if all.is_empty() {
        all.reserve(terms.len());
    }
    for (term, list) in terms {
        let mut list = std::mem::take(&mut lists[list].postings);
        // A word can fill a text, and then its list has too much room.
        if list.capacity() > 2 * list.len() {
            list.shrink_to_fit();
        }
        if base > 0 {
            list.iter_mut().for_each(|p| p.slot += base);
        }
        match all.entry(term) {
            Entry::Vacant(entry) => {
                ends.add(entry.key().clone(), &list);
                entry.insert(list);
            }
            Entry::Occupied(mut entry) => {
                let last = entry.get().last().expect("nonempty list").slot;
                let term = ends.take(entry.key(), last);
                ends.add(term, &list);
                entry.get_mut().append(&mut list);
            }
        }
    }
}

/// The pieces of each text in turn.
struct Order {
    pieces: Vec<u32>,
    ends: Vec<usize>,
}

fn distinct_pieces<'t>(texts: &[&'t str]) -> (Vec<Piece<'t>>, Order) {
    let mut short = HashMap::<u128, usize, PieceState>::default();
    let mut long = HashMap::<&str, usize>::new();
    let mut pieces = Vec::<Piece<'t>>::new();
    let (mut order, mut ends) = (Vec::new(), Vec::with_capacity(texts.len()));
    for &text in texts {
        split(text, |range, packed| {
            let next = pieces.len();
            let number = match packed {
                Some(packed) => *short.entry(packed).or_insert(next),
                None => *long.entry(&text[range.clone()]).or_insert(next),
            };
            if number == next {
                pieces.push(Piece {
                    text: &text[range],
                    times: 0,
                    lists: Vec::new(),
                    counts: Counts::default(),
                });
            }
            pieces[number].times += 1;
            order.push(number as u32);
        });
        ends.push(order.len());
    }
    let order = Order {
        pieces: order,
        ends,
    };
    (pieces, order)
}

/// Visit the runs of ASCII letters and digits and of anything beyond ASCII.
/// Every other byte ends a word for SQLite's tokenizer, [grams] and
/// [first_person] alike, so a run means the same alone as inside its text.
/// Those under 16 bytes come packed into a number of their own.
fn split(text: &str, mut visit: impl FnMut(Range<usize>, Option<u128>)) {
    // How many of the next eight bytes belong to the run. Zeros follow the
    // text, and a zero is a separator too.
    let next = |at: usize| {
        let bytes = eight(text.as_bytes(), at);
        let size = separators(bytes).trailing_zeros() as usize / 8;
        (size, u128::from(bytes & low_bytes(size)))
    };
    let mut at = 0;
    while at < text.len() {
        let (mut size, mut packed) = next(at);
        if size == 8 {
            let (more, bytes) = next(at + 8);
            size += more;
            packed |= bytes << 64;
        }
        if size == 16 {
            while let (8, _) = next(at + size) {
                size += 8;
            }
            size += next(at + size).0;
            visit(at..at + size, None);
        } else if size > 0 {
            visit(at..at + size, Some(packed));
        }
        at += size + 1;
    }
}

/// A cheap hash for packed pieces, with the seed of [GramState].
#[derive(Clone, Copy, Default)]
struct PieceState(GramState);

impl BuildHasher for PieceState {
    type Hasher = PieceHasher;

    fn build_hasher(&self) -> PieceHasher {
        PieceHasher(self.0 .0)
    }
}

struct PieceHasher(u64);

impl Hasher for PieceHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(u64::from(b));
        }
    }

    fn write_u64(&mut self, n: u64) {
        // The folded multiply of [GramState].
        let x = u128::from(self.0 ^ n) * 0x9E37_79B9_7F4A_7C15_u128;
        self.0 = (x as u64) ^ (x >> 64) as u64;
    }

    fn write_u128(&mut self, n: u128) {
        self.write_u64(n as u64);
        self.write_u64((n >> 64) as u64);
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::super::extract_event_dates;
    use super::*;
    use std::collections::BTreeMap;

    const BITS: [&str; 52] = [
        " ",
        " ",
        " ",
        " ",
        ", ",
        ". ",
        "-",
        "_",
        "'",
        "\n",
        "\t",
        "\0",
        "\u{7f}",
        "\u{a0}",
        "—",
        "’",
        "I",
        "me",
        "MY",
        "mine",
        "myself",
        "may",
        "March",
        "yesterday",
        "Tomorrow",
        "last",
        "next",
        "month",
        "running",
        "Runner",
        "s",
        "x7",
        "2023",
        "15th",
        "café",
        "NAÏVE",
        "ÀÉ",
        "e\u{301}",
        "\u{301}",
        "ß",
        "ſ",
        "\u{212a}",
        "İ",
        "Σ",
        "日本語",
        "한국",
        "١٢",
        "\u{200d}",
        "👩",
        "ﬁ",
        "²",
        "abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyz",
    ];

    fn mixed_texts(count: usize) -> Vec<String> {
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut pick = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 33) as usize % n
        };
        let mut text = |_| (0..pick(24)).map(|_| BITS[pick(BITS.len())]).collect();
        (0..count).map(&mut text).collect()
    }

    fn count(list: &mut Vec<Posting>, slot: usize) {
        let slot = slot as u32;
        match list.last_mut() {
            Some(p) if p.slot == slot => p.count += 1,
            _ => list.push(Posting { slot, count: 1 }),
        }
    }

    type Named<K> = BTreeMap<K, Vec<(u32, u32)>>;

    fn named<K: Ord, S>(lists: HashMap<K, Vec<Posting>, S>) -> Named<K> {
        let pairs = |list: Vec<Posting>| list.iter().map(|p| (p.slot, p.count)).collect();
        lists
            .into_iter()
            .map(|(k, list)| (k, pairs(list)))
            .collect()
    }

    /// The same from whole texts, with no word looked up or taken apart.
    fn from_whole_texts(texts: &[&str]) -> (Named<String>, Named<Gram>, Vec<Counts>) {
        let mut words = HashMap::<String, Vec<Posting>>::new();
        let mut fragments = HashMap::<Gram, Vec<Posting>>::new();
        let mut counts = vec![Counts::default(); texts.len()];
        visit_terms(texts, |slot, word| {
            counts[slot].words += 1;
            count(words.entry(word.to_owned()).or_default(), slot);
        })
        .unwrap();
        for (slot, text) in texts.iter().enumerate() {
            grams(text, |gram| {
                counts[slot].grams += 1;
                count(fragments.entry(gram).or_default(), slot);
            });
            counts[slot].first_person = first_person(text);
            counts[slot].may_name_date = may_name_date(text);
        }
        (named(words), named(fragments), counts)
    }

    #[test]
    fn a_word_looked_up_adds_what_it_adds_inside_its_text() {
        let long = "word ".repeat(7_000) + &"x".repeat(33_000) + " ends";
        let mut texts = mixed_texts(1_500);
        texts.extend(["".into(), "a".into(), " ".into(), long]);
        let texts: Vec<_> = texts.iter().map(String::as_str).collect();
        let whole = from_whole_texts(&texts);
        let read = Postings::of(&texts).unwrap();
        assert!(read.counts == whole.2);
        let (mut words, mut fragments) = Default::default();
        read.append_to(
            &mut words,
            &mut fragments,
            &mut Ends::default(),
            &mut Ends::default(),
            0,
        );
        assert!(named(words) == whole.0);
        assert!(named(fragments) == whole.1);
    }

    #[test]
    fn a_text_without_a_date_word_mentions_no_date() {
        let texts = mixed_texts(3_000);
        let (some, none): (Vec<_>, Vec<_>) = texts.iter().partition(|text| may_name_date(text));
        assert!(some.len() > 300 && none.len() > 300);
        for text in none {
            assert_eq!(extract_event_dates(text), (Vec::new(), 0), "{text:?}");
        }
        assert!(some.iter().any(|text| extract_event_dates(text).1 != 0));
        assert!(some
            .iter()
            .any(|text| !extract_event_dates(text).0.is_empty()));
    }

    #[test]
    fn a_text_splits_at_every_ascii_byte_but_letters_and_digits() {
        for text in mixed_texts(1_500) {
            let ends = |c: char| c.is_ascii() && !c.is_ascii_alphanumeric();
            let expected = text.split(ends).filter(|piece| !piece.is_empty());
            let mut found = Vec::new();
            split(&text, |range, packed| {
                let mut bytes = [0; 16];
                if let Some(packed) = packed {
                    bytes[..range.len()].copy_from_slice(&text.as_bytes()[range.clone()]);
                    assert_eq!(packed, u128::from_le_bytes(bytes));
                }
                assert_eq!(packed.is_none(), range.len() > 15);
                found.push(&text[range]);
            });
            assert!(found.into_iter().eq(expected), "{text:?}");
        }
    }

    #[test]
    fn partial_rollbacks_restore_the_previous_list_ends() {
        let texts = ["red ferry", "ferry pier", "red pier", "pier pier"];
        let (mut words, mut fragments) = Default::default();
        let (mut word_ends, mut gram_ends) = Default::default();
        for base in [0, 2] {
            let read = Postings::of(&texts[base..base + 2]).unwrap();
            read.append_to(
                &mut words,
                &mut fragments,
                &mut word_ends,
                &mut gram_ends,
                base,
            );
        }
        for kept in (0..texts.len()).rev() {
            word_ends.truncate(&mut words, kept..kept + 1);
            gram_ends.truncate(&mut fragments, kept..kept + 1);
            let (w, g, _) = from_whole_texts(&texts[..kept]);
            assert_eq!(named(words.clone()), w);
            assert_eq!(named(fragments.clone()), g);
        }
        assert!(word_ends.0.is_empty() && gram_ends.0.is_empty());
    }

    #[test]
    fn new_lists_go_behind_the_ones_already_there() {
        let texts = mixed_texts(9_000);
        let texts: Vec<_> = texts.iter().map(String::as_str).collect();
        let (mut words, mut fragments) = Default::default();
        let (mut word_ends, mut gram_ends) = Default::default();
        let mut base = 0;
        for part in [1, 0, 5_000, 1, 63, 64, 65, 3_806] {
            let part = &texts[base..base + part];
            let read = Postings::of(part).unwrap();
            read.append_to(
                &mut words,
                &mut fragments,
                &mut word_ends,
                &mut gram_ends,
                base,
            );
            base += part.len();
        }
        assert_eq!(base, texts.len());
        let whole = from_whole_texts(&texts);
        assert!(named(words) == whole.0);
        assert!(named(fragments) == whole.1);
    }
}
