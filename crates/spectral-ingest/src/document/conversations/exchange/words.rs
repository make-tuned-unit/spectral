//! The words that the rules about dialogue acts look for. Each word of a
//! message is looked up once. The rules then compare single bytes.

use spectral_core::text::{eight, low_bytes, not_in_word, LOWERCASE};

macro_rules! vocabulary {
    ($($name:ident $text:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(super) enum Word {
            /// The message has ended, or this word is too long to be kept.
            Nothing,
            Unlisted,
            $($name),+
        }

        const LISTED: &[(&str, Word)] = &[$(($text, Word::$name)),+];
    };
}

vocabulary! {
    A "a", Actually "actually", Anything "anything", Are "are", Arent "aren't",
    Awesome "awesome", Blank "blank", Can "can", Cancel "cancel", Cannot "cannot",
    Cant "can't", Change "change", Changed "changed", Confirm "confirm", Cool "cool",
    Correction "correction", Could "could", Decline "decline", Describe "describe",
    Did "did", Didnt "didn't", Disregard "disregard", Do "do", Dont "don't",
    Else "else", Enter "enter", Explain "explain", Findings "findings",
    Forget "forget", Further "further", Give "give", Got "got", Great "great",
    Have "have", Help "help", I "i", Idea "idea", If "if", Ignore "ignore",
    Instead "instead", Is "is", Isnt "isn't", It "it", Keep "keep", Know "know",
    Last "last", Leave "leave", Let "let", List "list", Longer "longer", Me "me",
    Mean "mean", Meant "meant", Message "message", Mind "mind", Mistake "mistake",
    More "more", My "my", N "n", Na "na", Need "need", Never "never",
    Nevermind "nevermind", Next "next", Nice "nice", No "no", NoneAtAll "none",
    Nope "nope", Not "not", Okay "okay", OK "ok", Other "other", Pass "pass",
    Perfect "perfect", Please "please", Prefer "prefer", Previous "previous",
    Private "private", Provide "provide", Question "question",
    Questions "questions", Rather "rather", Refuse "refuse", Remember "remember",
    Replace "replace", Require "require", Requires "requires", Retract "retract",
    Save "save", Scratch "scratch", Share "share", Sharing "sharing", Skip "skip",
    Sorry "sorry", Specify "specify", Summarise "summarise",
    Summarize "summarize", Summarizing "summarizing", Summary "summary",
    Supply "supply", Sure "sure", Tell "tell", Telling "telling", Thank "thank",
    Thanks "thanks", That "that", The "the", These "these", Those "those",
    To "to", Today "today", Total "total", Typo "typo", Unable "unable",
    Update "update", Use "use", Wait "wait", Want "want", Was "was",
    Wasnt "wasn't", What "what", Whats "what's", Which "which", Will "will",
    With "with", Wont "won't", Wrong "wrong", You "you", Your "your",
}

/// Longer words are not kept. They count as [Word::Nothing].
const LONGEST: usize = 24;

/// How many letters a key has room for. No listed word has more.
const PACKED: usize = 16;

const SLOTS: usize = 512;

/// The listed words by a hash of their letters, each in the first free slot
/// from there on. A key holds the letters, the first one lowest.
static TABLE: [(u128, Word); SLOTS] = {
    let mut table = [(0, Word::Unlisted); SLOTS];
    let mut i = 0;
    while i < LISTED.len() {
        let (letters, mut key, mut k) = (LISTED[i].0.as_bytes(), 0u128, 0);
        assert!(letters.len() <= PACKED);
        while k < letters.len() {
            key |= (letters[k] as u128) << (8 * k);
            k += 1;
        }
        let mut slot = slot(key);
        while table[slot].0 != 0 {
            assert!(table[slot].0 != key);
            slot = (slot + 1) % SLOTS;
        }
        table[slot] = (key, LISTED[i].1);
        i += 1;
    }
    table
};

const fn slot(key: u128) -> usize {
    let mixed = (key as u64 ^ (key >> 64) as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    (mixed >> (64 - SLOTS.ilog2())) as usize
}

/// The words of one message at a time. Keep it to read many messages.
#[derive(Default)]
pub(crate) struct Words(Vec<Word>);

impl Words {
    /// The words of a message body in order: runs of ASCII letters, digits
    /// and apostrophes, straight or curly.
    pub(super) fn read(&mut self, body: &str) -> &[Word] {
        self.0.clear();
        read(body, &mut self.0);
        &self.0
    }
}

fn read(body: &str, words: &mut Vec<Word>) {
    let bytes = body.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        let head = eight(bytes, at);
        let mut letters = not_in_word(head).trailing_zeros() as usize / 8;
        // This bit makes a letter lowercase. Digits and apostrophes have it.
        let mut key = u128::from((head | LOWERCASE) & low_bytes(letters));
        if letters == 8 {
            let more = eight(bytes, at + 8);
            let rest = not_in_word(more).trailing_zeros() as usize / 8;
            key |= u128::from((more | LOWERCASE) & low_bytes(rest)) << 64;
            letters += rest;
        }
        let after = bytes.get(at + letters);
        if letters == PACKED || after == Some(&CURLY[0]) {
            (key, letters, at) = read_slowly(bytes, at);
        } else {
            at += letters + 1;
        }
        if letters > 0 {
            words.push(look_up(key, letters));
        }
    }
}

const CURLY: &[u8] = "’".as_bytes();

/// A long word or one with a curly apostrophe, and where the next may start.
#[inline(never)]
fn read_slowly(bytes: &[u8], mut at: usize) -> (u128, usize, usize) {
    let (mut key, mut letters) = (0, 0);
    while let Some(&b) = bytes.get(at) {
        let kept = if bytes[at..].starts_with(CURLY) {
            at += CURLY.len() - 1;
            b'\''
        } else if b.is_ascii_alphanumeric() || b == b'\'' {
            b.to_ascii_lowercase()
        } else {
            break;
        };
        if letters < PACKED {
            key |= u128::from(kept) << (8 * letters);
        }
        letters += 1;
        at += 1;
    }
    (key, letters, at + 1)
}

#[inline(always)]
fn look_up(key: u128, letters: usize) -> Word {
    if letters > LONGEST {
        return Word::Nothing;
    }
    if letters > PACKED {
        return Word::Unlisted;
    }
    let mut slot = slot(key);
    loop {
        let (listed, word) = TABLE[slot];
        if listed == key || listed == 0 {
            return word;
        }
        slot = (slot + 1) % SLOTS;
    }
}

/// Whether `str::split_whitespace` finds more than `limit` words.
pub(super) fn more_than(limit: usize, text: &str) -> bool {
    if text.len() <= 2 * limit {
        return false;
    }
    if !text.is_ascii() {
        return text.split_whitespace().nth(limit).is_some();
    }
    // Count the places where a word follows a space, a block at a time.
    let space = |b: u8| matches!(b, b'\t'..=b'\r' | b' ');
    let (first, rest) = text.as_bytes().split_at(1);
    let mut words = usize::from(!space(first[0]));
    for (before, after) in text.as_bytes().chunks(128).zip(rest.chunks(128)) {
        let starts = before
            .iter()
            .zip(after)
            .map(|(&a, &b)| u8::from(space(a) & !space(b)));
        words += usize::from(starts.sum::<u8>());
        if words > limit {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(body: &str) -> Vec<Word> {
        Words::default().read(body).to_vec()
    }

    /// The same words straight from their definition.
    fn reference(body: &str) -> Vec<Word> {
        body.replace('’', "'")
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '\'')
            .filter(|w| !w.is_empty())
            .map(|w| {
                let lower = w.to_ascii_lowercase();
                let listed = LISTED.iter().find(|(text, _)| *text == lower);
                match listed {
                    _ if w.len() > 24 => Word::Nothing,
                    Some(&(_, word)) => word,
                    None => Word::Unlisted,
                }
            })
            .collect()
    }

    #[test]
    fn every_listed_word_is_found_and_long_words_leave_a_gap() {
        for &(text, word) in LISTED {
            assert_eq!(read(text), [word], "{text}");
            assert_eq!(read(&text.to_uppercase()), [word], "{text}");
            assert_eq!(read(&text.replace('\'', "’")), [word], "{text}");
            assert_eq!(read(&format!("{text}s'")), [Word::Unlisted], "{text}");
        }
        for (letters, word) in [
            (16, Word::Unlisted),
            (17, Word::Unlisted),
            (24, Word::Unlisted),
            (25, Word::Nothing),
        ] {
            assert_eq!(read(&"x".repeat(letters)), [word], "{letters}");
        }
    }

    #[test]
    fn words_and_their_number_match_their_definitions() {
        let gaps = [
            " ", " ", " ", "  ", ",", "-", "\t", "\n", "\u{b}", "\u{1c}", "\0", "\u{a0}",
            "\u{2003}", "é", "’", "'", "“", "\u{2018}", "—", "_", "",
        ];
        // A small, seeded generator, so every failure can be replayed.
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut below = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        for _ in 0..3_000 {
            let mut text = String::new();
            for _ in 0..below(90) {
                match below(12) {
                    0 => text += &"ab9".repeat(below(12)),
                    1 => text += &LISTED[below(LISTED.len())].0.to_uppercase(),
                    _ => text += LISTED[below(LISTED.len())].0,
                }
                text += gaps[below(gaps.len())];
            }
            assert_eq!(read(&text), reference(&text), "{text:?}");
            let words = text.split_whitespace().count();
            for limit in [0, 1, 7, 64, words.saturating_sub(1), words] {
                assert_eq!(more_than(limit, &text), words > limit, "{text:?} {limit}");
            }
        }
    }
}
