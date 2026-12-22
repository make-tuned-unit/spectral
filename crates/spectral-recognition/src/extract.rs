//! Landmark extraction and fingerprint generation.
//!
//! Deterministic end to end: same input + same config → identical
//! fingerprints, on every platform. Hashes are the first 8 bytes of
//! SHA-256, matching the convention in `spectral-ingest::fingerprint`.

use crate::RecognitionConfig;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};

/// A salient feature of a stimulus.
#[derive(Debug, Clone, PartialEq)]
pub struct Landmark {
    /// Normalized form used for hashing (stemmed token, or verbatim for
    /// numbers/identifiers/entities).
    pub key: String,
    /// Token position in the normalized token stream.
    pub position: usize,
    /// True if preserved verbatim (number, error code, identifier, entity).
    pub anchor: bool,
}

/// All fingerprints derived from one stimulus.
#[derive(Debug, Clone, Default)]
pub struct StimulusPrints {
    pub peaks: Vec<Landmark>,
    /// Pair fingerprint hashes with human-readable labels for evidence.
    pub pair_hashes: Vec<(u64, String)>,
    /// Winnowed k-gram hashes with the covered token text.
    pub gram_hashes: Vec<(u64, String)>,
    /// Total normalized tokens (for stats).
    pub token_count: usize,
}

// Let the compiler dispatch by length instead of scanning the whole list.
#[rustfmt::skip]
fn is_stopword(t: &str) -> bool {
    matches!(t,
        "a" | "an" | "the" | "and" | "or" | "but" | "if" | "then"
        | "else" | "when" | "at" | "by" | "for" | "with" | "about" | "against"
        | "between" | "into" | "through" | "during" | "before" | "after" | "above" | "below"
        | "to" | "from" | "up" | "down" | "in" | "out" | "on" | "off"
        | "over" | "under" | "again" | "further" | "once" | "here" | "there" | "all"
        | "any" | "both" | "each" | "few" | "more" | "most" | "other" | "some"
        | "such" | "no" | "nor" | "not" | "only" | "own" | "same" | "so"
        | "than" | "too" | "very" | "can" | "will" | "just" | "should" | "now"
        | "i" | "me" | "my" | "we" | "our" | "you" | "your" | "he"
        | "him" | "his" | "she" | "her" | "it" | "its" | "they" | "them"
        | "their" | "what" | "which" | "who" | "this" | "that" | "these" | "those"
        | "am" | "is" | "are" | "was" | "were" | "be" | "been" | "being"
        | "have" | "has" | "had" | "having" | "do" | "does" | "did" | "doing"
        | "of" | "as" | "because" | "until" | "while" | "how" | "why" | "where"
    )
}

/// True for tokens preserved verbatim: numbers, error codes, mixed
/// alphanumerics, snake/kebab identifiers, ALL-CAPS terms, and mixed-case
/// identifiers (OOMKilled, iPhone — uppercase anywhere past position 0;
/// ordinary sentence-case words have it only at position 0).
fn is_anchor(raw: &str) -> bool {
    // Every all-caps token of length at least two already has a digit
    // or an uppercase ASCII byte after the first character. UTF-8
    // continuation bytes can never match any of these ASCII tests.
    for (i, b) in raw.bytes().enumerate() {
        if b.is_ascii_digit()
            || (i != 0 && b.is_ascii_uppercase())
            || (raw.len() >= 4 && matches!(b, b'_' | b'-' | b'.'))
        {
            return true;
        }
    }
    false
}

/// Compact deterministic suffix stemmer (porter-style steps 1a/1b + common
/// derivational suffixes). Consistency matters more than linguistic
/// perfection: both enrollment and query pass through the same stemmer, so
/// under/over-stemming cancels out.
fn stem(mut s: &str) -> Cow<'_, str> {
    // Step 1a: plurals
    if s.ends_with("sses")
        || s.ends_with("ies")
        || (s.len() > 4
            && (s.ends_with("ches")
                || s.ends_with("shes")
                || s.ends_with("xes")
                || s.ends_with("zes")))
    {
        s = &s[..s.len() - 2];
    } else if s.ends_with('s') && !s.ends_with("ss") && s.len() > 3 {
        s = &s[..s.len() - 1];
    }
    // Step 1b: -ed / -ing (require a remaining vowel)
    let has_vowel = |x: &str| x.chars().any(|c| "aeiou".contains(c));
    for suf in ["ing", "ed"] {
        if let Some(b) = s.strip_suffix(suf) {
            if b.len() >= 3 && has_vowel(b) {
                s = b;
                break;
            }
        }
    }
    // Common derivational endings
    for (suf, rep) in [
        ("ization", "ize"),
        ("ational", "ate"),
        ("fulness", "ful"),
        ("ousness", "ous"),
        ("iveness", "ive"),
        ("tional", "tion"),
        ("alism", "al"),
        ("ment", ""),
        ("ness", ""),
    ] {
        if let Some(b) = s.strip_suffix(suf) {
            if b.len() >= 3 {
                return if suf.starts_with(rep) {
                    Cow::Borrowed(&s[..b.len() + rep.len()])
                } else {
                    Cow::Owned(format!("{b}{rep}"))
                };
            }
        }
    }
    Cow::Borrowed(s)
}

/// Characters belonging to unspaced CJK/Kana scripts (Han ideographs,
/// Hiragana, Katakana, prolonged sound mark, CJK extensions). Space-separated
/// scripts — including Latin, Cyrillic, Arabic, Korean and Thai — return
/// `false`, leaving their fingerprints bit-identical to earlier builds.
pub(crate) fn is_unspaced_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3005
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xFF65..=0xFF9F
            | 0x20000..=0x2FA1F
    )
}

/// Split a raw token that contains unspaced CJK/Kana characters into alternating
/// non-CJK subtokens (`is_cjk = false`) and overlapping 2-character CJK bigrams
/// (`is_cjk = true`, or a 1-character token for an isolated CJK character).
pub(crate) fn split_cjk_runs(token: &str, mut on_piece: impl FnMut(&str, bool)) {
    let mut run_start = 0usize;
    let mut in_cjk: Option<bool> = None;
    let mut flush = |start: usize, end: usize, cjk: bool| {
        let slice = &token[start..end];
        if slice.is_empty() {
            return;
        }
        if !cjk {
            let trimmed = slice.trim_matches(['.', '-', '_']);
            if !trimmed.is_empty() {
                on_piece(trimmed, false);
            }
            return;
        }
        let mut iter = slice.char_indices();
        let Some((mut prev_idx, _)) = iter.next() else {
            return;
        };
        let mut emitted = false;
        for (curr_idx, curr_ch) in iter {
            let end_idx = curr_idx + curr_ch.len_utf8();
            on_piece(&slice[prev_idx..end_idx], true);
            prev_idx = curr_idx;
            emitted = true;
        }
        if !emitted {
            on_piece(slice, true);
        }
    };

    for (idx, ch) in token.char_indices() {
        let cjk = is_unspaced_cjk(ch);
        match in_cjk {
            None => {
                run_start = idx;
                in_cjk = Some(cjk);
            }
            Some(prev) if prev != cjk => {
                flush(run_start, idx, prev);
                run_start = idx;
                in_cjk = Some(cjk);
            }
            Some(_) => {}
        }
    }
    if let Some(prev) = in_cjk {
        flush(run_start, token.len(), prev);
    }
}

fn emit_spaced_token(token: &str, include_stops: bool, visit: &mut impl FnMut(&str, bool, bool)) {
    if is_anchor(token) {
        visit(token, true, false);
        return;
    }
    // For ASCII non-anchors only the initial can be uppercase. Keep
    // Unicode's full string-level lowercasing (including final sigma).
    let lower;
    let folded = if token.is_ascii() && !token.as_bytes()[0].is_ascii_uppercase() {
        token
    } else {
        lower = token.to_lowercase();
        &lower
    };
    let stop = is_stopword(folded);
    if include_stops || !stop {
        let key = stem(folded);
        if !key.is_empty() {
            visit(&key, false, stop);
        }
    }
}

// A single boundary policy for fingerprints and shingle containment.
// Neither channel is allowed to substitute its normalization for the other's.
pub(crate) fn visit_raw(content: &str, mut visit: impl FnMut(&str, bool)) {
    for raw in content.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))) {
        let token = raw.trim_matches(['.', '-', '_']);
        if token.is_empty() {
            continue;
        }
        if !token.is_ascii() && token.chars().any(is_unspaced_cjk) {
            split_cjk_runs(token, &mut visit);
        } else {
            visit(token, false);
        }
    }
}

fn normalized(
    token: &str,
    cjk: bool,
    include_stops: bool,
    visit: &mut impl FnMut(&str, bool, bool),
) {
    if cjk {
        visit(token, false, false);
    } else {
        emit_spaced_token(token, include_stops, visit);
    }
}

// Test for stopwords before stemming. Only the gram channel retains them.
fn visit_tokens(content: &str, include_stops: bool, mut visit: impl FnMut(&str, bool, bool)) {
    visit_raw(content, |word, cjk| {
        normalized(word, cjk, include_stops, &mut visit)
    });
}

/// Joining once with spaces lets every overlapping run borrow its exact
/// bytes. Offsets are recorded after normalization, including case folds
/// which change the UTF-8 length.
#[derive(Default)]
pub(crate) struct TokenBuffer {
    text: String,
    starts: Vec<usize>,
}

impl TokenBuffer {
    pub(crate) fn len(&self) -> usize {
        self.starts.len()
    }

    fn push(&mut self, word: &str) {
        if !self.starts.is_empty() {
            self.text.push(' ');
        }
        self.starts.push(self.text.len());
        self.text.push_str(word);
    }

    pub(crate) fn push_lower(&mut self, word: &str, cjk: bool) {
        if cjk {
            self.push(word);
        } else if word.is_ascii() {
            self.push(word);
            let start = self.text.len() - word.len();
            self.text[start..].make_ascii_lowercase();
        } else {
            self.push(&word.to_lowercase());
        }
    }

    fn run(&self, i: usize, width: usize) -> &str {
        let end = self
            .starts
            .get(i + width)
            .map_or(self.text.len(), |next| next - 1);
        &self.text[self.starts[i]..end]
    }

    pub(crate) fn runs(&self, width: usize) -> impl ExactSizeIterator<Item = &str> {
        (0..self.starts.len().saturating_sub(width - 1)).map(move |i| self.run(i, width))
    }
}

#[derive(Default)]
struct Tokens {
    words: TokenBuffer,
    flags: Vec<(bool, bool)>,
}

fn tokenize(content: &str, mut raw: Option<&mut TokenBuffer>) -> Tokens {
    let mut tokens = Tokens::default();
    visit_raw(content, |word, cjk| {
        if let Some(buffer) = &mut raw {
            buffer.push_lower(word, cjk);
        }
        normalized(word, cjk, true, &mut |key, anchor, stop| {
            tokens.words.push(key);
            tokens.flags.push((anchor, stop));
        });
    });
    tokens
}

/// The normalized token stream of a text — the exact keys the engine
/// fingerprints over (anchors verbatim, other tokens lowercased + stemmed,
/// stopwords retained for the gram channel).
///
/// Public as the **auditability seam (claim C2)**: every `Evidence` row a
/// verdict carries cites landmark keys ("pair: a~b") or a token run
/// ("run: '...'"); a third party can machine-verify the citation by checking
/// that those keys literally occur in `normalized_tokens(probe)` AND
/// `normalized_tokens(enrolled_content)`. Without this function the evidence
/// trail was human-readable but not independently checkable.
pub fn normalized_tokens(content: &str) -> Vec<String> {
    let mut keys = Vec::new();
    visit_tokens(content, true, |key, _, _| keys.push(key.to_owned()));
    keys
}

/// Recognition keys eligible for landmark selection, in source order.
/// This omits stopwords using the original token before stemming. It
/// does not select peaks, apply an IDF threshold or consult the store.
pub fn content_keys(content: &str) -> Vec<String> {
    let mut keys = Vec::new();
    for_each_content_key(content, |key| keys.push(key.to_owned()));
    keys
}

/// Visit exactly the keys from [content_keys] without collecting them.
/// The callback may borrow a key only for the duration of that call.
pub fn for_each_content_key(content: &str, mut visit: impl FnMut(&str)) {
    visit_tokens(content, false, |key, _, _| visit(key));
}

fn hash64(parts: &[&str]) -> u64 {
    let mut state = Sha256::new();
    for part in parts {
        state.update(part.as_bytes());
    }
    let digest = state.finalize();
    u64::from_be_bytes(digest[..8].try_into().expect("8 bytes"))
}

/// A source of corpus term rarity.
///
/// Landmark salience currently ranks by token **length** as a proxy for IDF.
/// Measured on a real 1,981-document brain: Spearman(length, IDF) = **0.275**,
/// and length-ranked top-8 landmarks overlap IDF-ranked ones only **51%** of
/// the time. For an engine that selects "statistically salient features", that
/// is the wrong half.
///
/// True per-term document frequency is available at zero extra storage from
/// SQLite's `fts5vocab` module over `memories_fts`. This trait is the seam.
pub trait TermIdf {
    /// Documents containing `term`, or `None` if unknown to the corpus.
    fn doc_frequency(&self, term: &str) -> Option<u32>;
    /// Total documents in the corpus.
    fn total_docs(&self) -> u32;

    /// Inverse document frequency; `None` for unknown terms so callers can
    /// fall back rather than treat unseen as maximally rare.
    fn idf(&self, term: &str) -> Option<f64> {
        let df = self.doc_frequency(term)?.max(1) as f64;
        Some((self.total_docs().max(1) as f64 / df).ln())
    }
}

/// A `TermIdf` backed by an in-memory map — for tests, benchmarks, and callers
/// that already hold corpus statistics.
#[derive(Debug, Clone, Default)]
pub struct MapIdf {
    df: HashMap<String, u32>,
    total: u32,
}

impl MapIdf {
    pub fn new(df: HashMap<String, u32>, total: u32) -> Self {
        Self { df, total }
    }

    /// Build document frequencies by tokenizing a corpus the same way
    /// extraction does, so the statistics match the tokens being ranked.
    pub fn from_corpus<'a>(docs: impl IntoIterator<Item = &'a str>) -> Self {
        let mut df: HashMap<String, u32> = HashMap::new();
        let mut total = 0u32;
        for d in docs {
            total += 1;
            let mut seen = std::collections::HashSet::new();
            for k in normalized_tokens(d) {
                if seen.insert(k.clone()) {
                    *df.entry(k).or_insert(0) += 1;
                }
            }
        }
        Self { df, total }
    }
}

impl TermIdf for MapIdf {
    fn doc_frequency(&self, term: &str) -> Option<u32> {
        self.df.get(term).copied()
    }
    fn total_docs(&self) -> u32 {
        self.total
    }
}

/// Select up to `max_peaks` landmarks by salience.
///
/// Salience is corpus-free at extraction time: anchors first (numbers,
/// identifiers, entities are always salient), then rarer-looking tokens by
/// length (a cheap monotone proxy for IDF that keeps extraction free of
/// store reads; corpus rarity enters at SCORING time via document
/// frequencies, where it belongs — REM weights evidence, not extraction).
/// Deterministic tie-break: position order.
pub fn extract_landmarks(content: &str, config: &RecognitionConfig) -> Vec<Landmark> {
    extract_landmarks_with(content, config, None)
}

/// [`extract_landmarks`] with an optional corpus rarity source.
///
/// `None` reproduces the length-proxy ranking exactly. With an IDF source,
/// anchors still rank first (numbers and identifiers are salient regardless of
/// corpus), then genuinely rare terms, then length for terms the corpus has
/// never seen.
pub fn extract_landmarks_with(
    content: &str,
    config: &RecognitionConfig,
    idf: Option<&dyn TermIdf>,
) -> Vec<Landmark> {
    landmarks_from_tokens(&tokenize(content, None), config, idf)
}

fn landmarks_from_tokens(
    tokens: &Tokens,
    config: &RecognitionConfig,
    idf: Option<&dyn TermIdf>,
) -> Vec<Landmark> {
    if config.max_peaks == 0 {
        return Vec::new();
    }
    let mut seen = std::collections::HashSet::new();
    let mut ranked = Vec::new();
    for (pos, (&(anchor, stop), key)) in tokens.flags.iter().zip(tokens.words.runs(1)).enumerate() {
        if !anchor && (stop || key.len() < 3) {
            continue;
        }
        if seen.insert(key) {
            ranked.push((pos, anchor, key));
        }
    }
    // Evaluate a caller's IDF at most once per unique eligible word.
    // Unknown words take the highest rarity, then fall back to length.
    // Original position makes the ranking total even across identical keys.
    if ranked.len() > config.max_peaks {
        let rarity = idf.map(|src| {
            let mut values = vec![0.0; tokens.flags.len()];
            for &(pos, _, key) in &ranked {
                values[pos] = src.idf(key).unwrap_or(f64::MAX).min(f64::MAX);
            }
            values
        });
        ranked.select_nth_unstable_by(config.max_peaks, |a, b| {
            b.1.cmp(&a.1)
                .then_with(|| match &rarity {
                    Some(v) => v[b.0]
                        .partial_cmp(&v[a.0])
                        .unwrap_or(std::cmp::Ordering::Equal),
                    None => std::cmp::Ordering::Equal,
                })
                .then_with(|| b.2.len().cmp(&a.2.len()))
                .then_with(|| a.0.cmp(&b.0))
        });
        ranked.truncate(config.max_peaks);
        ranked.sort_unstable_by_key(|p| p.0);
    }
    ranked
        .into_iter()
        .map(|(position, anchor, key)| Landmark {
            key: key.to_owned(),
            position,
            anchor,
        })
        .collect()
}

/// Generate all fingerprints for a stimulus: landmark pair hashes and
/// winnowed k-gram hashes.
pub fn fingerprint_stimulus(content: &str, config: &RecognitionConfig) -> StimulusPrints {
    fingerprint_stimulus_with(content, config, None)
}

/// [`fingerprint_stimulus`] with an optional corpus rarity source for landmark
/// selection. `None` is byte-identical to [`fingerprint_stimulus`].
pub fn fingerprint_stimulus_with(
    content: &str,
    config: &RecognitionConfig,
    idf: Option<&dyn TermIdf>,
) -> StimulusPrints {
    fingerprint(&tokenize(content, None), config, idf)
}

/// Extract both recognition channels in one raw text pass. Public
/// fingerprint-only callers never pay for the optional lowercase stream.
pub(crate) fn channels(
    content: &str,
    config: &RecognitionConfig,
    idf: Option<&dyn TermIdf>,
) -> (StimulusPrints, Option<Vec<u64>>) {
    let mut raw = (config.minhash.weight > 0.0).then(TokenBuffer::default);
    let tokens = tokenize(content, raw.as_mut());
    let set = raw.map(|words| crate::minhash::from_tokens(&words, config.minhash.shingle));
    (fingerprint(&tokens, config, idf), set)
}

fn fingerprint(
    tokens: &Tokens,
    config: &RecognitionConfig,
    idf: Option<&dyn TermIdf>,
) -> StimulusPrints {
    let peaks = landmarks_from_tokens(tokens, config, idf);

    // Pair fingerprints: each peak pairs with subsequent peaks inside a
    // one-sided token window (the Shazam "target zone"). Robustness by
    // construction: token dropout only SHRINKS distances, so a surviving
    // pair always stays in-window — there is no bucket boundary to flip.
    // Hashing is ORDER-INSENSITIVE (canonical key order) so paraphrase
    // reordering still collides — Panako's lesson: coarse geometry survives
    // distortion; exact geometry does not.
    let mut pair_hashes = Vec::new();
    for (i, a) in peaks.iter().enumerate() {
        // Pair with the next peaks within the target window, up to fan_out.
        // Peaks are position-ordered, so take_while stops at the window edge.
        let in_window = peaks
            .iter()
            .skip(i + 1)
            .take_while(|b| b.position.saturating_sub(a.position) <= config.pair_window)
            .take(config.fan_out);
        for b in in_window {
            let (lo, hi) = if a.key <= b.key {
                (a.key.as_str(), b.key.as_str())
            } else {
                (b.key.as_str(), a.key.as_str())
            };
            let label = format!("pair: {lo}~{hi}");
            let h = hash64(&["rp1|", lo, "|", hi]);
            pair_hashes.push((h, label));
        }
    }

    // Winnowing channel over the full token stream (stopwords included —
    // verbatim runs are verbatim). Schleimer guarantee: any shared run of
    // >= window + kgram - 1 tokens produces at least one selected hash.
    StimulusPrints {
        gram_hashes: winnow(&tokens.words, config.kgram, config.window),
        token_count: tokens.words.len(),
        peaks,
        pair_hashes,
    }
}

fn winnow(words: &TokenBuffer, k: usize, window: usize) -> Vec<(u64, String)> {
    if k == 0 || window == 0 || words.len() < k {
        return Vec::new();
    }
    let grams = words.runs(k);
    let width = window.min(grams.len());
    // Keep earlier equal minima, just as min_by_key does. A repeated
    // winner contributes again only after a different hash has won.
    let mut pending = VecDeque::new();
    let mut result = Vec::new();
    for (i, text) in grams.enumerate() {
        let hash = hash64(&["rg1|", text]);
        if i >= width && pending.front().is_some_and(|&(p, _, _)| p <= i - width) {
            pending.pop_front();
        }
        while pending.back().is_some_and(|&(_, h, _)| h > hash) {
            pending.pop_back();
        }
        pending.push_back((i, hash, text));
        if i + 1 >= width {
            let &(_, h, run) = pending.front().expect("nonempty window");
            if result.last().map(|&(prev, _)| prev) != Some(h) {
                result.push((h, format!("run: '{run}'")));
            }
        }
    }
    result
}

#[cfg(test)]
mod idf_tests {
    use super::*;
    use crate::RecognitionConfig;

    /// No IDF source must reproduce the length-proxy ranking byte for byte.
    #[test]
    fn none_reproduces_length_ranking() {
        let cfg = RecognitionConfig::default();
        let text = "the pod was OOMKilled at 512Mi during reindex characteristically";
        let a = extract_landmarks(text, &cfg);
        let b = extract_landmarks_with(text, &cfg, None);
        assert_eq!(
            a.iter().map(|l| &l.key).collect::<Vec<_>>(),
            b.iter().map(|l| &l.key).collect::<Vec<_>>()
        );
    }

    /// A long common word must lose to a shorter rare one once real corpus
    /// rarity is available — the exact case the length proxy gets wrong.
    #[test]
    fn true_rarity_beats_length() {
        let cfg = RecognitionConfig {
            max_peaks: 1,
            ..RecognitionConfig::default()
        };
        // "characteristically" is long and everywhere; "kafka" is short and rare.
        let corpus: Vec<&str> = std::iter::repeat_n("characteristically speaking", 50)
            .chain(std::iter::once("kafka"))
            .collect();
        let idf = MapIdf::from_corpus(corpus);

        let text = "characteristically kafka";
        let by_length = extract_landmarks_with(text, &cfg, None);
        assert_eq!(
            by_length[0].key, "characteristically",
            "length proxy baseline"
        );

        let by_idf = extract_landmarks_with(text, &cfg, Some(&idf));
        assert_eq!(by_idf[0].key, "kafka", "true rarity should win");
    }

    /// Terms the corpus has never seen fall back to length rather than being
    /// treated as maximally rare or maximally common.
    #[test]
    fn unknown_terms_fall_back_to_length() {
        let cfg = RecognitionConfig::default();
        let idf = MapIdf::from_corpus(vec!["completely unrelated corpus content"]);
        let text = "zzzzlongunknown zzshort";
        let out = extract_landmarks_with(text, &cfg, Some(&idf));
        assert_eq!(out.first().map(|l| l.key.as_str()), Some("zzzzlongunknown"));
    }

    #[test]
    fn idf_is_none_for_unknown_and_finite_for_known() {
        let idf = MapIdf::from_corpus(vec!["alpha beta", "alpha gamma"]);
        assert!(idf.idf("alpha").unwrap() < idf.idf("beta").unwrap());
        assert!(idf.idf("nevermentioned").is_none());
        assert_eq!(idf.total_docs(), 2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> RecognitionConfig {
        RecognitionConfig::default()
    }

    #[test]
    fn anchors_are_preserved_verbatim() {
        let peaks = extract_landmarks(
            "the deploy failed with exit code 137 and OOMKilled in us-east-1",
            &config(),
        );
        let keys: Vec<&str> = peaks.iter().map(|l| l.key.as_str()).collect();
        assert!(keys.contains(&"137"), "number preserved: {keys:?}");
        assert!(
            keys.contains(&"OOMKilled"),
            "mixed-case id preserved: {keys:?}"
        );
        assert!(keys.contains(&"us-east-1"), "kebab id preserved: {keys:?}");
    }

    #[test]
    fn stopwords_never_become_peaks() {
        let peaks = extract_landmarks("the and with about during", &config());
        assert!(peaks.is_empty());
    }

    #[test]
    fn visiting_content_preserves_order_duplicates_and_unicode() {
        let input = "... _ - During THE ΩΣ İSTANBUL école. école. éA an iPhone A1 z-z a-bc";
        let mut seen = Vec::new();
        for_each_content_key(input, |k| seen.push(k.to_owned()));
        assert_eq!(
            seen,
            [
                "THE",
                "ως",
                "İSTANBUL",
                "école",
                "école",
                "éA",
                "iPhone",
                "A1",
                "z-z",
                "a-bc"
            ]
        );
        assert_eq!(content_keys(input), seen);
        // Stopword filtering precedes stemming, but gram positions include both.
        assert_eq!(
            normalized_tokens("During an iPhone launch"),
            ["dur", "an", "iPhone", "launch"]
        );
        assert_eq!(
            content_keys("During an iPhone launch"),
            ["iPhone", "launch"]
        );
    }

    #[test]
    fn borrowing_stems_preserves_the_full_suffix_sequence() {
        assert_eq!(
            normalized_tokens("glasses cities formalizations relational helpfulness disarmament regulations organized"),
            ["glass", "citi", "formalize", "relate", "helpful", "disarma", "regulation", "organiz"]
        );
        assert!(matches!(stem("glasses"), Cow::Borrowed("glass")));
        assert!(matches!(stem("helpfulness"), Cow::Borrowed("helpful")));
    }

    #[test]
    fn stemming_bridges_plural_and_gerund() {
        assert_eq!(stem("doctors"), stem("doctor"));
        assert_eq!(stem("boxes"), stem("box"));
        assert_eq!(stem("wishes"), stem("wish"));
        assert_eq!(stem("churches"), stem("church"));
        assert_eq!(stem("deploying"), stem("deploy"));
        assert_eq!(stem("deployed"), stem("deploy"));
    }

    #[test]
    fn fingerprints_are_deterministic() {
        let a = fingerprint_stimulus("The deploy failed with exit 137", &config());
        let b = fingerprint_stimulus("The deploy failed with exit 137", &config());
        assert_eq!(a.pair_hashes, b.pair_hashes);
        assert_eq!(a.gram_hashes, b.gram_hashes);
    }

    #[test]
    fn pair_count_bounded_by_peaks_times_fanout() {
        let cfg = config();
        let p = fingerprint_stimulus(
            "alpha bravo charlie delta echo foxtrot golf hotel india juliett kilo lima mike november oscar papa quebec romeo sierra tango",
            &cfg,
        );
        assert!(p.pair_hashes.len() <= cfg.max_peaks * cfg.fan_out);
        assert!(!p.pair_hashes.is_empty());
    }

    #[test]
    fn winnowing_selects_shared_hash_for_shared_run() {
        // Two texts sharing a long verbatim run must share at least one
        // selected gram hash (the MOSS guarantee, window+kgram-1 = 12).
        let cfg = config();
        let shared =
            "the staging deploy failed with exit code 137 because the pod was OOMKilled today";
        let a = fingerprint_stimulus(&format!("prefix words here {shared}"), &cfg);
        let b = fingerprint_stimulus(
            &format!("{shared} and totally different tail content"),
            &cfg,
        );
        let set_a: std::collections::HashSet<u64> = a.gram_hashes.iter().map(|(h, _)| *h).collect();
        assert!(
            b.gram_hashes.iter().any(|(h, _)| set_a.contains(h)),
            "shared verbatim run must produce a shared winnowed hash"
        );
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;

    #[test]
    fn streaming_minima_keep_leftmost_ties_and_nonconsecutive_winners() {
        for text in [
            "wave tide wind wave tide wind tide wave wind tide tide tide wave",
            "東京湾 X_17 mixedCase_2 Àros écho. ΕΛΛΗΝΙΚΟΣ İSTANBUL",
            "x y x y y z z z x y x y z x y",
            "one",
            "",
        ] {
            let tokens = normalized_tokens(text);
            let encoded = tokenize(text, None);
            for k in 1..=tokens.len() + 1 {
                let all: Vec<_> = tokens
                    .windows(k)
                    .map(|run| {
                        let phrase = run.join(" ");
                        let full = format!("rg1|{phrase}");
                        (hash64(&[&full]), format!("run: '{phrase}'"))
                    })
                    .collect();
                for width in 1..=tokens.len() + 2 {
                    let mut expected = Vec::new();
                    for w in all.windows(width.min(all.len()).max(1)) {
                        let winner = w.iter().min_by_key(|row| row.0).unwrap();
                        if expected.last() != Some(winner) {
                            expected.push(winner.clone());
                        }
                    }
                    assert_eq!(
                        winnow(&encoded.words, k, width),
                        expected,
                        "{text} {k} {width}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_combined_pass_preserves_each_channel_including_case_folds() {
        let text = "User: Goose geese, iPhone17 APP-X 管理ABC東京 İSTANBUL ΗΛΙΟΣ.";
        for shingle in [0, 1, 2, 6, usize::MAX] {
            let mut cfg = RecognitionConfig::default();
            cfg.minhash.shingle = shingle;
            let (joined, set) = channels(text, &cfg, None);
            let prints = fingerprint_stimulus(text, &cfg);
            assert_eq!(joined.peaks, prints.peaks);
            assert_eq!(joined.gram_hashes, prints.gram_hashes);
            assert_eq!(joined.pair_hashes, prints.pair_hashes);
            assert_eq!(set, Some(crate::minhash::shingle_set(text, shingle)));
            cfg.minhash.weight = 0.0;
            let (without, disabled) = channels(text, &cfg, None);
            assert!(disabled.is_none());
            assert_eq!(without.gram_hashes, prints.gram_hashes);
            assert_eq!(without.pair_hashes, prints.pair_hashes);
        }
    }
}
