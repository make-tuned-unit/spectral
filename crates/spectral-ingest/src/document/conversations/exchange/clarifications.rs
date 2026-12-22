//! Opt-in single-hop clarification link (`user -> assistant -> user`) inside
//! one visible, uninterrupted episode.
//!
//! When an initiating user turn (`u0`) matches the request, the immediately
//! following assistant turn (`a1`) asks for a matching field cue, and the
//! immediately following user turn (`u2`) supplies independent evidence without
//! refusal, ambiguity, veto, or subsequent contradiction, `u2` inherits bounded
//! support from `u0` with an explicit witness. Neither `u0` nor `a1` becomes a
//! delivered source or earns outcome credit through this link.

use super::super::{query_terms, EvidenceSelection, QueryTokens};
use super::{ConversationIndex, Layout, Reply, NONE};

/// Bounded fraction of the initiating prompt's score that a verified
/// clarification answer may inherit before detail refinement. Never exceeds
/// the initiating prompt's own score.
pub(super) const INHERIT_SHARE: f64 = 0.98;

/// Maximum word count for a concise assistant clarification prompt (filters
/// multi-paragraph essays that end with a generic closing question).
const MAX_CLARIFICATION_WORDS: usize = 64;

/// Maximum distinct non-stop stems in a concise answering user turn when using
/// the no-operation rare-cue fallback.
const MAX_FALLBACK_ANSWER_STEMS: usize = 40;

pub(super) const FLAG_CLARIFICATION_PROMPT: u8 = 1 << 0;
pub(super) const FLAG_EXPLICIT_CLARIFICATION: u8 = 1 << 1;
pub(super) const FLAG_USER_QUESTION: u8 = 1 << 2;
pub(super) const FLAG_REFUSAL: u8 = 1 << 3;
pub(super) const FLAG_CORRECTION: u8 = 1 << 4;
pub(super) const FLAG_RETRACTION: u8 = 1 << 5;
pub(super) const FLAG_NEGATION: u8 = 1 << 6;
pub(super) const FLAG_TOOL_FOLLOWUP: u8 = 1 << 7;

const EXTRA_CONV_STOP: &str = "i me my mine myself you your yours we us our ours they them their he him his she her hers it its be am is are was were been being have has had do does did will would shall should can could may might must please thank thanks hi hello hey yes yeah okay ok sure well just really also about like want need know let tell give provide share specify help here there that this these those from into onto with without for in on at to of by as or and but if so then than not no";

/// Explicit provenance for an opt-in clarification link (`u0 -> a1 -> u2`).
/// All referenced keys (`question_key`, `clarification_key`, and optional
/// `confirmation_key`) are inspect-only dependencies and never receive
/// delivery receipts or outcome credit through this link.
#[derive(Debug, Clone, PartialEq)]
pub struct ClarificationWitness {
    /// Initiating user turn (`u0`) that matched the request or operation.
    pub question_key: String,
    /// Intervening assistant clarification prompt (`a1`) immediately following `u0`.
    pub clarification_key: String,
    /// Optional reply (`r3`) in the answering turn's own exchange that echoed
    /// novel user content alongside the task/field cues.
    pub confirmation_key: Option<String>,
    /// Matched field or clarification stems verified in `a1`, sorted deterministically.
    pub matched_cues: Vec<String>,
    /// Substantive novel stems supplied by `u2` beyond stopwords and echoed cues.
    pub novel_stems: usize,
    /// Positive score lift inherited from `u0` before detail refinement.
    pub contribution: f64,
}

#[derive(Clone, Copy)]
struct StackWord {
    buf: [u8; 24],
    len: u8,
}

impl StackWord {
    const EMPTY: Self = Self {
        buf: [0; 24],
        len: 0,
    };

    #[inline]
    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len as usize]).unwrap_or("")
    }
}

/// Zero-allocation single-pass ASCII word tokenizer (normalizing curly
/// apostrophe `’` to `'`) invoking `f` with a 6-word lookahead window.
fn scan_words(body: &str, mut f: impl FnMut(&[&str])) {
    let mut win = [StackWord::EMPTY; 6];
    let mut count = 0usize;
    let mut cur = StackWord::EMPTY;
    let mut overflow = false;

    let flush = |cur: &mut StackWord,
                 overflow: &mut bool,
                 win: &mut [StackWord; 6],
                 count: &mut usize,
                 f: &mut dyn FnMut(&[&str])| {
        if cur.len == 0 && !*overflow {
            return;
        }
        let word = if *overflow { StackWord::EMPTY } else { *cur };
        *cur = StackWord::EMPTY;
        *overflow = false;
        if *count < 6 {
            win[*count] = word;
            *count += 1;
        } else {
            let s = [
                win[0].as_str(),
                win[1].as_str(),
                win[2].as_str(),
                win[3].as_str(),
                win[4].as_str(),
                win[5].as_str(),
            ];
            f(&s);
            win.copy_within(1..6, 0);
            win[5] = word;
        }
    };

    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let ch = if b.is_ascii_alphanumeric() {
            Some(b.to_ascii_lowercase())
        } else if b == b'\'' {
            Some(b'\'')
        } else if b == 0xE2 && i + 2 < bytes.len() && bytes[i + 1] == 0x80 && bytes[i + 2] == 0x99 {
            i += 2;
            Some(b'\'')
        } else {
            None
        };
        if let Some(c) = ch {
            if !overflow {
                if (cur.len as usize) < cur.buf.len() {
                    cur.buf[cur.len as usize] = c;
                    cur.len += 1;
                } else {
                    overflow = true;
                }
            }
        } else {
            flush(&mut cur, &mut overflow, &mut win, &mut count, &mut f);
        }
        i += 1;
    }
    flush(&mut cur, &mut overflow, &mut win, &mut count, &mut f);
    for start in 0..count {
        let mut slice = [""; 6];
        let rem = count - start;
        for k in 0..rem {
            slice[k] = win[start + k].as_str();
        }
        f(&slice[..rem]);
    }
}

/// Compact ingest-time dialogue act flags computed strictly from a single
/// message's text in one zero-allocation pass. Stored as one byte on `Slot`;
/// no raw text is retained.
pub(crate) fn dialogue_flags(text: &str) -> u8 {
    let Some((label, rest)) = text.split_once(": ") else {
        return 0;
    };
    let is_user = label.eq_ignore_ascii_case("user") || label.eq_ignore_ascii_case("human");
    let is_assistant =
        !is_user && (label.eq_ignore_ascii_case("assistant") || label.eq_ignore_ascii_case("agent"));
    if !is_user && !is_assistant {
        return 0;
    }
    let body = rest.trim();
    if body.is_empty() {
        return 0;
    }

    if is_assistant {
        if body
            .split_whitespace()
            .take(MAX_CLARIFICATION_WORDS + 1)
            .count()
            > MAX_CLARIFICATION_WORDS
        {
            return 0;
        }
        let mut explicit_clar = false;
        let mut closing_only = false;
        scan_words(body, |w| {
            let w0 = w[0];
            let w1 = w.get(1).copied().unwrap_or("");
            let w2 = w.get(2).copied().unwrap_or("");
            let w3 = w.get(3).copied().unwrap_or("");
            let w4 = w.get(4).copied().unwrap_or("");
            let w5 = w.get(5).copied().unwrap_or("");
            match w0 {
                "which" if !w1.is_empty() => explicit_clar = true,
                "please"
                    if matches!(
                        w1,
                        "provide" | "share" | "specify" | "give" | "tell" | "enter" | "supply"
                    ) =>
                {
                    explicit_clar = true;
                }
                "could" | "can" if w1 == "you" => {
                    if matches!(w2, "provide" | "share" | "specify")
                        || (w2 == "please" && matches!(w3, "provide" | "share" | "specify"))
                        || (w2 == "tell" && w3 == "me" && matches!(w4, "your" | "the"))
                    {
                        explicit_clar = true;
                    }
                }
                "need" | "require" | "requires" | "provide" | "share" | "specify"
                    if matches!(w1, "your" | "the") =>
                {
                    explicit_clar = true;
                }
                "what" if matches!(w1, "is" | "are") && w2 == "your" => explicit_clar = true,
                "what's" if w1 == "your" => explicit_clar = true,
                "let" if w1 == "me" && w2 == "know" => {
                    if matches!(w3, "your" | "the") {
                        explicit_clar = true;
                    } else if w3 == "if" && w4 == "you" && w5 == "need" {
                        closing_only = true;
                    }
                }
                "anything" if w1 == "else" => closing_only = true,
                "other" if matches!(w1, "question" | "questions") => closing_only = true,
                "else" if w1 == "i" && w2 == "can" && w3 == "help" => closing_only = true,
                "help" if w1 == "you" && w2 == "with" && w3 == "today" => closing_only = true,
                "need" if w1 == "anything" && w2 == "further" => closing_only = true,
                _ => {}
            }
        });
        return if explicit_clar {
            FLAG_EXPLICIT_CLARIFICATION | FLAG_CLARIFICATION_PROMPT
        } else if body.contains('?') && !closing_only {
            FLAG_CLARIFICATION_PROMPT
        } else {
            0
        };
    }

    // User / Human turn: compute question, refusal, retraction, correction, negation.
    let mut flags = 0u8;
    let trimmed_end = body.trim_end_matches(|c: char| {
        matches!(c, '"' | '\'' | ')' | ']' | '}' | ' ' | '\t' | '\r' | '\n')
    });
    if trimmed_end.ends_with('?') {
        flags |= FLAG_USER_QUESTION;
    }

    let mut total_words = 0usize;
    let mut first = StackWord::EMPTY;
    let mut second = StackWord::EMPTY;
    let mut has_followup_cue = false;
    scan_words(body, |w| {
        let w0 = w[0];
        let w1 = w.get(1).copied().unwrap_or("");
        let w2 = w.get(2).copied().unwrap_or("");
        let w3 = w.get(3).copied().unwrap_or("");
        if total_words == 0 {
            let b = w0.as_bytes();
            let l = b.len().min(first.buf.len());
            first.buf[..l].copy_from_slice(&b[..l]);
            first.len = l as u8;
        } else if total_words == 1 {
            let b = w0.as_bytes();
            let l = b.len().min(second.buf.len());
            second.buf[..l].copy_from_slice(&b[..l]);
            second.len = l as u8;
        }
        total_words += 1;

        if matches!(
            w0,
            "summarize"
                | "summarise"
                | "summarizing"
                | "summary"
                | "findings"
                | "total"
                | "confirm"
                | "describe"
                | "explain"
                | "which"
                | "list"
                | "save"
                | "these"
                | "those"
                | "next"
                | "more"
        ) || (w0 == "tell" && w1 == "me")
            || (w0 == "what" && w1 == "did")
        {
            has_followup_cue = true;
        }

        match w0 {
            "nevermind" => flags |= FLAG_REFUSAL | FLAG_RETRACTION,
            "never" if w1 == "mind" => flags |= FLAG_REFUSAL | FLAG_RETRACTION,
            "skip" if matches!(w1, "it" | "that") => flags |= FLAG_REFUSAL,
            "forget" if w1 == "it" => flags |= FLAG_REFUSAL,
            "forget" if w1 == "that" || (w1 == "my" && w2 == "last") => flags |= FLAG_RETRACTION,
            "cancel" if matches!(w1, "it" | "that") => flags |= FLAG_REFUSAL | FLAG_RETRACTION,
            "prefer" | "rather" if w1 == "not" => flags |= FLAG_REFUSAL,
            "i" if matches!(w1, "refuse" | "decline" | "won't")
                || (w1 == "will" && w2 == "not") =>
            {
                flags |= FLAG_REFUSAL;
            }
            "don't" => match w1 {
                "want" if w2 == "to" => flags |= FLAG_REFUSAL,
                "share" | "know" | "remember" => flags |= FLAG_REFUSAL,
                "have" if matches!(w2, "my" | "the" | "it") => flags |= FLAG_REFUSAL,
                "use" => flags |= FLAG_CORRECTION | FLAG_NEGATION,
                _ => {}
            },
            "do" if w1 == "not" => match w2 {
                "want" if w3 == "to" => flags |= FLAG_REFUSAL,
                "share" | "know" | "remember" => flags |= FLAG_REFUSAL,
                "have" if matches!(w3, "my" | "the" | "it") => flags |= FLAG_REFUSAL,
                "use" => flags |= FLAG_CORRECTION | FLAG_NEGATION,
                _ => {}
            },
            "not" => match w1 {
                "sharing" | "sure" | "telling" => flags |= FLAG_REFUSAL,
                "my" => flags |= FLAG_CORRECTION | FLAG_NEGATION,
                _ => {}
            },
            "won't" if w1 == "share" => flags |= FLAG_REFUSAL,
            "can't" | "cannot" if matches!(w1, "share" | "provide" | "remember") => {
                flags |= FLAG_REFUSAL;
            }
            "unable" if w1 == "to" && w2 == "provide" => flags |= FLAG_REFUSAL,
            "no" => match w1 {
                "idea" | "thanks" => flags |= FLAG_REFUSAL,
                "thank" if w2 == "you" => flags |= FLAG_REFUSAL,
                "longer" => flags |= FLAG_CORRECTION | FLAG_NEGATION,
                _ => {}
            },
            "keep" if matches!(w1, "that" | "it") && w2 == "private" => flags |= FLAG_REFUSAL,
            "leave" if w1 == "it" && w2 == "blank" => flags |= FLAG_REFUSAL,
            "scratch" if w1 == "that" => flags |= FLAG_RETRACTION,
            "disregard" => flags |= FLAG_RETRACTION,
            "ignore" if w1 == "that" || (w1 == "my" && matches!(w2, "last" | "previous")) => {
                flags |= FLAG_RETRACTION;
            }
            "wrong" => {
                flags |= FLAG_CORRECTION | FLAG_NEGATION;
                if w1 == "message" {
                    flags |= FLAG_RETRACTION;
                }
            }
            "mistake" | "typo" | "instead" | "isn't" | "aren't" | "wasn't" => {
                flags |= FLAG_CORRECTION | FLAG_NEGATION;
            }
            "is" | "are" | "was" if w1 == "not" => flags |= FLAG_CORRECTION | FLAG_NEGATION,
            "actually" | "correction" | "sorry" | "changed" | "meant" | "replace" | "retract" => {
                flags |= FLAG_CORRECTION;
            }
            "wait" if !w1.is_empty() => flags |= FLAG_CORRECTION,
            "change" | "update" if matches!(w1, "that" | "it") => flags |= FLAG_CORRECTION,
            "didn't" if w1 == "mean" => flags |= FLAG_CORRECTION,
            "did" if w1 == "not" && w2 == "mean" => flags |= FLAG_CORRECTION,
            _ => {}
        }
    });

    if (total_words == 1
        && matches!(
            first.as_str(),
            "no" | "nope" | "pass" | "skip" | "cancel" | "none" | "na"
        ))
        || (total_words == 2 && first.as_str() == "n" && second.as_str() == "a")
    {
        flags |= FLAG_REFUSAL;
    }

    let opens_with_ack = matches!(
        first.as_str(),
        "thanks" | "great" | "perfect" | "awesome" | "nice" | "cool" | "okay" | "ok"
    ) || (first.as_str() == "thank" && second.as_str() == "you")
        || (first.as_str() == "got" && second.as_str() == "it");
    if opens_with_ack
        && has_followup_cue
        && (flags & (FLAG_REFUSAL | FLAG_RETRACTION | FLAG_CORRECTION)) == 0
    {
        flags |= FLAG_TOOL_FOLLOWUP;
    }

    flags
}

#[derive(Clone, Copy)]
struct Triple {
    u0: u32,
    a1: u32,
    u2: u32,
    conv: u32,
    u2_pos: u32,
}

/// Lazy, zero-text index over structurally eligible `(u0, a1, u2)` triples and
/// their episode context. Built only on first opt-in clarification query.
pub(super) struct Table {
    triples: Vec<Triple>,
    /// Sorted unique non-base-stop stems across relevant slots.
    words: Vec<Box<str>>,
    /// True when the stem is also in `EXTRA_CONV_STOP`.
    conv_stop: Vec<bool>,
    /// Prompt frequency in the clean layout, paired with concatenated prompt slots.
    prompt_freq: Vec<usize>,
    occurrences: Vec<u32>,
    /// CSR map from `slot -> sorted word IDs` (empty for non-relevant slots).
    slot_ranges: Vec<usize>,
    slot_words: Vec<u32>,
}

pub(super) struct MatchLift {
    pub(super) u0: u32,
    pub(super) a1: u32,
    pub(super) confirm: Option<u32>,
    pub(super) matched_cues: Vec<u32>,
    pub(super) novel_stems: usize,
    pub(super) contribution: f64,
}

fn dialogue_runs(idx: &ConversationIndex, layout: &Layout) -> Vec<u32> {
    let mut starts = vec![NONE; idx.slots.len()];
    for conv in &idx.convs {
        let mut run = NONE;
        for &slot in &conv.slots {
            let s = slot as usize;
            if layout.source[s] == NONE {
                run = NONE;
                continue;
            }
            if run == NONE || !idx.slot_follows[s] {
                run = slot;
            }
            starts[s] = run;
        }
    }
    starts
}

fn contains_term(terms: &[(String, usize)], word: &str) -> bool {
    terms
        .binary_search_by(|(s, _)| s.as_str().cmp(word))
        .is_ok()
}

fn has_word(sorted: &[u32], id: u32) -> bool {
    sorted.binary_search(&id).is_ok()
}

impl Table {
    pub(super) fn get<'a>(idx: &ConversationIndex, layout: &'a Layout) -> anyhow::Result<&'a Self> {
        if let Some(ready) = layout.clarifications.get() {
            return Ok(ready);
        }
        let base_stop = query_terms(&format!(
            "User Human Assistant Agent Tool Call AI {}",
            super::super::super::FUNCTION_WORDS.join(" ")
        ))?;
        let extra_stop = query_terms(EXTRA_CONV_STOP)?;
        Ok(layout
            .clarifications
            .get_or_init(|| Self::build(idx, layout, &base_stop, &extra_stop)))
    }

    fn build(
        idx: &ConversationIndex,
        layout: &Layout,
        base_stop: &[(String, usize)],
        extra_stop: &[(String, usize)],
    ) -> Self {
        let n = idx.slots.len();
        let mut triples = Vec::new();
        let mut relevant = vec![false; n];
        for (conv_idx, conv) in idx.convs.iter().enumerate() {
            if conv.id.is_none() || conv.slots.len() < 3 {
                continue;
            }
            for pos in 0..conv.slots.len() - 2 {
                let u0 = conv.slots[pos];
                let a1 = conv.slots[pos + 1];
                let u2 = conv.slots[pos + 2];
                let s0 = &idx.slots[u0 as usize];
                let s1 = &idx.slots[a1 as usize];
                let s2 = &idx.slots[u2 as usize];
                if s0.role != Some(EvidenceSelection::UserMessages)
                    || s1.reply_label != Some(Reply::Assistant)
                    || !s1.follows
                    || (s1.dialogue_flags & FLAG_CLARIFICATION_PROMPT) == 0
                    || s2.role != Some(EvidenceSelection::UserMessages)
                    || !s2.follows
                    || (s2.dialogue_flags
                        & (FLAG_USER_QUESTION | FLAG_REFUSAL | FLAG_RETRACTION | FLAG_NEGATION))
                        != 0
                {
                    continue;
                }
                if layout.source[u0 as usize] != u0
                    || layout.source[a1 as usize] != u0
                    || layout.source[u2 as usize] != u2
                {
                    continue;
                }
                triples.push(Triple {
                    u0,
                    a1,
                    u2,
                    conv: conv_idx as u32,
                    u2_pos: (pos + 2) as u32,
                });
                relevant[u0 as usize] = true;
                relevant[a1 as usize] = true;
                relevant[u2 as usize] = true;
                for &later in &conv.slots[pos + 3..] {
                    let sl = later as usize;
                    if layout.source[sl] == u2
                        || idx.slots[sl].role == Some(EvidenceSelection::UserMessages)
                    {
                        relevant[sl] = true;
                    }
                }
            }
        }
        if triples.is_empty() {
            return Self {
                triples,
                words: Vec::new(),
                conv_stop: Vec::new(),
                prompt_freq: Vec::new(),
                occurrences: Vec::new(),
                slot_ranges: vec![0; n + 1],
                slot_words: Vec::new(),
            };
        }

        let mut terms: Vec<_> = idx.words.iter().collect();
        terms.sort_unstable_by_key(|(stem, _)| *stem);

        let mut words = Vec::new();
        let mut conv_stop = Vec::new();
        let mut prompt_freq = Vec::new();
        let mut occurrences = Vec::new();
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        let mut slot_counts = vec![0usize; n];

        for (stem, postings) in terms {
            if contains_term(base_stop, stem) {
                continue;
            }
            if !postings.iter().any(|p| relevant[p.slot as usize]) {
                continue;
            }
            let word_id = words.len() as u32;
            let occ_start = occurrences.len();
            for p in postings {
                let sl = p.slot as usize;
                if layout.source[sl] == p.slot {
                    occurrences.push(p.slot);
                }
                if relevant[sl] {
                    pairs.push((p.slot, word_id));
                    slot_counts[sl] += 1;
                }
            }
            prompt_freq.push(occurrences.len() - occ_start);
            conv_stop.push(contains_term(extra_stop, stem));
            words.push(stem.clone().into_boxed_str());
        }

        let mut slot_ranges = vec![0usize; n + 1];
        for i in 0..n {
            slot_ranges[i + 1] = slot_ranges[i] + slot_counts[i];
        }
        let mut slot_words = vec![0u32; pairs.len()];
        let mut cursor = slot_ranges[..n].to_vec();
        for (slot, word_id) in pairs {
            let dst = &mut cursor[slot as usize];
            slot_words[*dst] = word_id;
            *dst += 1;
        }
        // `terms` was visited in ascending stem order, so each slot's slice is
        // already strictly increasing in `word_id`.

        Self {
            triples,
            words,
            conv_stop,
            prompt_freq,
            occurrences,
            slot_ranges,
            slot_words,
        }
    }

    fn slot_stems(&self, slot: u32) -> &[u32] {
        let s = slot as usize;
        &self.slot_words[self.slot_ranges[s]..self.slot_ranges[s + 1]]
    }

    fn word_id(&self, stem: &str) -> Option<u32> {
        self.words
            .binary_search_by(|w| w.as_ref().cmp(stem))
            .ok()
            .map(|i| i as u32)
    }

    /// Evaluate all structurally eligible `(u0, a1, u2)` triples against the
    /// immutable pre-clarification exchange scores (`scores`), updating `scores`
    /// and `active` in place for verified lifts and returning per-slot witnesses.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply(
        &self,
        idx: &ConversationIndex,
        clean: &Layout,
        restricted: Option<&Layout>,
        question: &QueryTokens,
        operation: &[(String, usize)],
        required_fields: &[(String, usize)],
        scores: &mut [f64],
        active: &mut Vec<usize>,
    ) -> Vec<Option<MatchLift>> {
        let n = idx.slots.len();
        let mut lifts: Vec<Option<MatchLift>> = (0..n).map(|_| None).collect();
        if self.triples.is_empty() {
            return lifts;
        }
        let layout = restricted.unwrap_or(clean);
        let prompts = layout.prompts.len();
        let changed_freq = prompts != clean.prompts.len();
        let live_freq = if changed_freq {
            let mut out = Vec::with_capacity(self.prompt_freq.len());
            let mut offset = 0;
            for &count in &self.prompt_freq {
                let end = offset + count;
                let live = self.occurrences[offset..end]
                    .iter()
                    .filter(|&&slot| layout.source[slot as usize] != NONE)
                    .count();
                out.push(live);
                offset = end;
            }
            Some(out)
        } else {
            None
        };
        let prompt_df = |wid: u32| -> usize {
            match &live_freq {
                Some(v) => v[wid as usize],
                None => self.prompt_freq[wid as usize],
            }
        };

        let runs = dialogue_runs(idx, layout);

        let mut field_ids: Vec<u32> = required_fields
            .iter()
            .filter_map(|(s, _)| self.word_id(s))
            .collect();
        field_ids.sort_unstable();
        field_ids.dedup();
        let has_required_fields = !required_fields.is_empty();

        let mut query_ids: Vec<u32> = question
            .terms
            .iter()
            .filter_map(|(s, _)| self.word_id(s))
            .collect();
        query_ids.sort_unstable();
        query_ids.dedup();

        let mut op_ids: Vec<u32> = operation
            .iter()
            .filter_map(|(s, _)| self.word_id(s))
            .collect();
        op_ids.sort_unstable();
        op_ids.dedup();

        // Snapshot pre-clarification scores so linking is strictly single-hop.
        let mut pending: Vec<(usize, MatchLift)> = Vec::new();
        let mut novel_buf: Vec<u32> = Vec::new();
        let mut cues_buf: Vec<u32> = Vec::new();
        let rarity_cap = (prompts / 100).max(3);
        let query_rarity_cap = (prompts / 20).max(3);

        for &t in &self.triples {
            let u0 = t.u0 as usize;
            let a1 = t.a1 as usize;
            let u2 = t.u2 as usize;
            if layout.source[u0] != t.u0
                || layout.source[a1] != t.u0
                || layout.source[u2] != t.u2
            {
                continue;
            }
            let base_u0 = scores[u0];
            if base_u0 <= 0.0 {
                continue;
            }
            let target = base_u0 * INHERIT_SHARE;
            if target <= scores[u2] {
                continue;
            }

            let u0_stems = self.slot_stems(t.u0);
            let a1_stems = self.slot_stems(t.a1);
            let u2_stems = self.slot_stems(t.u2);

            cues_buf.clear();
            let used_rare_fallback;
            if has_required_fields {
                used_rare_fallback = false;
                for &fid in &field_ids {
                    if has_word(a1_stems, fid) {
                        cues_buf.push(fid);
                    }
                }
            } else {
                // Request-only mode: first check novel query stems introduced in a1 \ u0.
                for &qid in &query_ids {
                    if !self.conv_stop[qid as usize]
                        && has_word(a1_stems, qid)
                        && !has_word(u0_stems, qid)
                        && (prompts < 20 || prompt_df(qid) <= query_rarity_cap)
                    {
                        cues_buf.push(qid);
                    }
                }
                if cues_buf.is_empty()
                    && prompts >= 20
                    && (idx.slots[a1].dialogue_flags & FLAG_EXPLICIT_CLARIFICATION) != 0
                {
                    used_rare_fallback = true;
                    // Rare domain/field noun introduced by an explicit clarification prompt
                    // and echoed by a concise answering turn.
                    let u2_content = u2_stems
                        .iter()
                        .filter(|&&w| !self.conv_stop[w as usize])
                        .count();
                    if u2_content <= MAX_FALLBACK_ANSWER_STEMS {
                        for &wid in a1_stems {
                            if self.conv_stop[wid as usize] || has_word(u0_stems, wid) {
                                continue;
                            }
                            if !has_word(u2_stems, wid) {
                                continue;
                            }
                            let word = &self.words[wid as usize];
                            if word.len() >= 3
                                && !word.bytes().all(|b| b.is_ascii_digit())
                                && prompt_df(wid) <= rarity_cap
                            {
                                cues_buf.push(wid);
                            }
                        }
                    }
                } else {
                    used_rare_fallback = false;
                }
            }

            if cues_buf.is_empty() {
                continue;
            }
            cues_buf.sort_unstable();
            cues_buf.dedup();

            // Independent novel content in u2: must supply at least one substantive
            // stem beyond stopwords, u0, a1, matched field cues, query, and operation.
            novel_buf.clear();
            for &wid in u2_stems {
                if self.conv_stop[wid as usize]
                    || has_word(u0_stems, wid)
                    || has_word(a1_stems, wid)
                    || has_word(&cues_buf, wid)
                    || has_word(&query_ids, wid)
                    || has_word(&op_ids, wid)
                {
                    continue;
                }
                novel_buf.push(wid);
            }
            if novel_buf.is_empty() {
                continue;
            }

            // Independent grounding: either u2 directly mentions a matched cue stem,
            // OR a non-vetoed downstream reply r3 in u2's own exchange echoes a novel
            // stem from u2 alongside a task/field stem.
            let direct_ground = cues_buf.iter().any(|&c| has_word(u2_stems, c));
            let conv = &idx.convs[t.conv as usize];
            let mut confirm: Option<u32> = None;
            if !direct_ground && !used_rare_fallback {
                for &later in &conv.slots[t.u2_pos as usize + 1..] {
                    if layout.source[later as usize] != t.u2 {
                        break;
                    }
                    let r_stems = self.slot_stems(later);
                    let echoes_novel = novel_buf.iter().any(|&w| has_word(r_stems, w));
                    let grounds_task = cues_buf.iter().any(|&w| has_word(r_stems, w))
                        || query_ids
                            .iter()
                            .any(|&w| !self.conv_stop[w as usize] && has_word(r_stems, w))
                        || op_ids
                            .iter()
                            .any(|&w| !self.conv_stop[w as usize] && has_word(r_stems, w));
                    if echoes_novel && grounds_task {
                        confirm = Some(later);
                        break;
                    }
                }
                if confirm.is_none() {
                    continue;
                }
            }

            // Contradiction / conflicting correction check across subsequent user
            // turns in the same uninterrupted dialogue run.
            let u2_run = runs[u2];
            let mut contradicted = false;
            let mut seen_next_user = false;
            for &later in &conv.slots[t.u2_pos as usize + 1..] {
                let sl = later as usize;
                if runs[sl] != u2_run {
                    break;
                }
                let row = &idx.slots[sl];
                if row.role != Some(EvidenceSelection::UserMessages) {
                    continue;
                }
                let is_next_user = !seen_next_user;
                seen_next_user = true;
                let l_flags = row.dialogue_flags;
                let l_stems = self.slot_stems(later);
                let shares_cue = cues_buf.iter().any(|&c| has_word(l_stems, c));
                let shares_novel = novel_buf.iter().any(|&w| has_word(l_stems, w));

                if (l_flags & FLAG_RETRACTION) != 0
                    && (is_next_user || shares_cue || shares_novel)
                {
                    contradicted = true;
                    break;
                }
                if shares_cue {
                    let explicit_conflict = (l_flags
                        & (FLAG_CORRECTION | FLAG_REFUSAL | FLAG_RETRACTION | FLAG_NEGATION))
                        != 0
                        || row.profile.change_signal >= 0.35;
                    let declarative_override = (l_flags & FLAG_USER_QUESTION) == 0
                        && l_stems.iter().any(|&w| {
                            !self.conv_stop[w as usize]
                                && !has_word(u2_stems, w)
                                && !has_word(a1_stems, w)
                                && !has_word(u0_stems, w)
                                && !has_word(&cues_buf, w)
                        });
                    if explicit_conflict || declarative_override {
                        contradicted = true;
                        break;
                    }
                }
                if is_next_user
                    && (l_flags & (FLAG_CORRECTION | FLAG_REFUSAL | FLAG_NEGATION)) != 0
                    && shares_novel
                {
                    contradicted = true;
                    break;
                }
            }
            if contradicted {
                continue;
            }

            let contribution = target - scores[u2];
            pending.push((
                u2,
                MatchLift {
                    u0: t.u0,
                    a1: t.a1,
                    confirm,
                    matched_cues: cues_buf.clone(),
                    novel_stems: novel_buf.len(),
                    contribution,
                },
            ));
        }

        for (u2, lift) in pending {
            if scores[u2] == 0.0 {
                active.push(u2);
            }
            scores[u2] += lift.contribution;
            lifts[u2] = Some(lift);
        }
        lifts
    }

    pub(super) fn witness(
        &self,
        idx: &ConversationIndex,
        lift: &MatchLift,
    ) -> ClarificationWitness {
        ClarificationWitness {
            question_key: idx.slots[lift.u0 as usize].key.to_string(),
            clarification_key: idx.slots[lift.a1 as usize].key.to_string(),
            confirmation_key: lift
                .confirm
                .map(|s| idx.slots[s as usize].key.to_string()),
            matched_cues: lift
                .matched_cues
                .iter()
                .map(|&id| self.words[id as usize].to_string())
                .collect(),
            novel_stems: lift.novel_stems,
            contribution: lift.contribution,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{ConversationIndex, ConversationQuery, ConversationRow, OperationCue};
    use chrono::DateTime;
    use spectral_core::visibility::Visibility;
    use std::collections::HashSet;

    fn row<'a>(key: &'a str, sec: i64, text: &'a str) -> ConversationRow<'a> {
        ConversationRow {
            key,
            text,
            conversation: Some("weather-session"),
            at: DateTime::from_timestamp(sec, 0),
        }
    }

    fn forecast_op() -> OperationCue {
        OperationCue::new("Daily Forecast (10 days)", &["latitude", "longitude"]).unwrap()
    }

    #[test]
    fn forecast_clarification_recovers_coordinates_with_explicit_witness_and_stays_opt_in() {
        let rows = vec![
            row("u0", 1, "User: Give me the 10-day weather forecast."),
            row(
                "a1",
                2,
                "Assistant: Could you please provide your latitude and longitude so I can fetch the forecast?",
            ),
            row(
                "u2",
                3,
                "User: My latitude is 34.0522 and longitude is -118.2437.",
            ),
        ];
        let op = forecast_op();
        let idx = ConversationIndex::build_scoped(rows, Visibility::Public).unwrap();

        // Off by default: unchanged behavior does not attach a clarification link.
        let plain = idx
            .exchange_pool(
                &ConversationQuery::new("10-day weather forecast").with_operation(&op),
                6,
                6000,
                0,
                &HashSet::new(),
            )
            .unwrap();
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].key, "u0");
        assert!(plain[0].clarification.is_none());

        // Opt-in clarification link recovers u2 with explicit witness.
        let linked = idx
            .exchange_pool(
                &ConversationQuery::new("10-day weather forecast")
                    .with_operation(&op)
                    .with_clarifications(),
                6,
                6000,
                0,
                &HashSet::new(),
            )
            .unwrap();
        assert_eq!(linked.len(), 2);
        let u0_hit = linked.iter().find(|h| h.key == "u0").unwrap();
        let u2_hit = linked.iter().find(|h| h.key == "u2").unwrap();
        assert!(u0_hit.clarification.is_none());
        let w = u2_hit.clarification.as_ref().unwrap();
        assert_eq!(w.question_key, "u0");
        assert_eq!(w.clarification_key, "a1");
        assert!(w.confirmation_key.is_none());
        assert_eq!(w.matched_cues, ["latitud", "longitud"]);
        assert_eq!(w.novel_stems, 4);
        assert!((w.contribution - u0_hit.score * INHERIT_SHARE).abs() < 1e-12);
        assert!((u2_hit.score - w.contribution).abs() < 1e-12);
        let deps: HashSet<_> = u2_hit.reply_keys().collect();
        assert!(deps.contains("u0"));
        assert!(deps.contains("a1"));
    }

    #[test]
    fn abstains_on_refusal_unrelated_reply_field_echo_question_and_wrong_field() {
        let op = forecast_op();
        for (case, a1_text, u2_text) in [
            (
                "refusal_decline",
                "Assistant: Could you please provide your latitude and longitude?",
                "User: I don't want to share my latitude and longitude.",
            ),
            (
                "refusal_unknown",
                "Assistant: Could you please provide your latitude and longitude?",
                "User: I don't know my latitude or longitude.",
            ),
            (
                "refusal_nevermind",
                "Assistant: Could you please provide your latitude and longitude?",
                "User: Never mind, skip it.",
            ),
            (
                "unrelated_reply",
                "Assistant: Could you please provide your latitude and longitude?",
                "User: I bought a red bicycle yesterday.",
            ),
            (
                "bare_field_name_echo",
                "Assistant: Could you please provide your latitude and longitude?",
                "User: My latitude and longitude please.",
            ),
            (
                "user_question",
                "Assistant: Could you please provide your latitude and longitude?",
                "User: What latitude and longitude should I enter?",
            ),
            (
                "wrong_field_clarification",
                "Assistant: Would you prefer Celsius or Fahrenheit?",
                "User: Celsius please, 22 degrees.",
            ),
            (
                "self_negating_conflict",
                "Assistant: Could you please provide your latitude and longitude?",
                "User: That is not my latitude, 34.0522 is wrong.",
            ),
        ] {
            let rows = vec![
                row("u0", 1, "User: Give me the 10-day weather forecast."),
                row("a1", 2, a1_text),
                row("u2", 3, u2_text),
            ];
            let idx = ConversationIndex::build_scoped(rows, Visibility::Public).unwrap();
            let got = idx
                .exchange_pool(
                    &ConversationQuery::new("10-day weather forecast")
                        .with_operation(&op)
                        .with_clarifications(),
                    6,
                    6000,
                    0,
                    &HashSet::new(),
                )
                .unwrap();
            assert!(
                !got.iter().any(|h| h.key == "u2"),
                "case {case} unexpectedly recovered u2: {got:?}"
            );
        }
    }

    #[test]
    fn stops_on_gap_ambiguous_time_wrong_speaker_boundary_veto_and_conflicting_correction() {
        let op = forecast_op();
        let query = ConversationQuery::new("10-day weather forecast")
            .with_operation(&op)
            .with_clarifications();

        // 1. Ambiguous timestamps, missing timestamp, episode boundary, non-assistant speaker.
        for (case, a1_sec, a1_ep, a1_text, u2_sec, u2_ep) in [
            (
                "ambiguous_a1_time",
                Some(1),
                Some("weather-session"),
                "Assistant: Provide latitude and longitude?",
                Some(3),
                Some("weather-session"),
            ),
            (
                "ambiguous_u2_time",
                Some(2),
                Some("weather-session"),
                "Assistant: Provide latitude and longitude?",
                Some(2),
                Some("weather-session"),
            ),
            (
                "missing_a1_time",
                None,
                Some("weather-session"),
                "Assistant: Provide latitude and longitude?",
                Some(3),
                Some("weather-session"),
            ),
            (
                "episode_boundary",
                Some(2),
                Some("weather-session"),
                "Assistant: Provide latitude and longitude?",
                Some(3),
                Some("other-session"),
            ),
            (
                "unknown_speaker_a1",
                Some(2),
                Some("weather-session"),
                "Ana: Provide latitude and longitude?",
                Some(3),
                Some("weather-session"),
            ),
            (
                "tool_not_assistant_a1",
                Some(2),
                Some("weather-session"),
                "Tool: Provide latitude and longitude?",
                Some(3),
                Some("weather-session"),
            ),
        ] {
            let mut r1 = row("a1", 2, a1_text);
            r1.at = a1_sec.and_then(|s| DateTime::from_timestamp(s, 0));
            r1.conversation = a1_ep;
            let mut r2 = row(
                "u2",
                3,
                "User: My latitude is 34.0522 and longitude is -118.2437.",
            );
            r2.at = u2_sec.and_then(|s| DateTime::from_timestamp(s, 0));
            r2.conversation = u2_ep;
            let idx = ConversationIndex::build_scoped(
                vec![row("u0", 1, "User: Give me the 10-day weather forecast."), r1, r2],
                Visibility::Public,
            )
            .unwrap();
            let got = idx
                .exchange_pool(&query, 6, 6000, 0, &HashSet::new())
                .unwrap();
            assert!(
                !got.iter().any(|h| h.key == "u2" && h.clarification.is_some()),
                "case {case} unexpectedly linked u2: {got:?}"
            );
        }

        // 2. Conflicting later corrections or retractions suppress the stale u2 link.
        for (case, later_text) in [
            (
                "explicit_correction_new_coords",
                "User: Actually, my latitude is 40.7128 and longitude is -74.0060.",
            ),
            (
                "retraction_of_coords",
                "User: Sorry, disregard those coordinates, that latitude was wrong.",
            ),
            (
                "blanket_retraction",
                "User: Scratch that, ignore my last message.",
            ),
            (
                "value_contradiction",
                "User: Wait, 34.0522 was wrong.",
            ),
            (
                "silent_override_same_field",
                "User: My latitude is 40.7128 and longitude is -74.0060.",
            ),
        ] {
            let rows = vec![
                row("u0", 1, "User: Give me the 10-day weather forecast."),
                row(
                    "a1",
                    2,
                    "Assistant: Could you please provide your latitude and longitude?",
                ),
                row(
                    "u2",
                    3,
                    "User: My latitude is 34.0522 and longitude is -118.2437.",
                ),
                row("a3", 4, "Assistant: Got it, checking forecast."),
                row("u4", 5, later_text),
            ];
            let idx = ConversationIndex::build_scoped(rows, Visibility::Public).unwrap();
            let got = idx
                .exchange_pool(&query, 6, 6000, 0, &HashSet::new())
                .unwrap();
            assert!(
                !got.iter().any(|h| h.key == "u2" && h.clarification.is_some()),
                "case {case} should suppress stale u2 link: {got:?}"
            );
        }

        // 3. Benign unrelated follow-up in the same episode does NOT cancel u2.
        let benign = vec![
            row("u0", 1, "User: Give me the 10-day weather forecast."),
            row(
                "a1",
                2,
                "Assistant: Could you please provide your latitude and longitude?",
            ),
            row(
                "u2",
                3,
                "User: My latitude is 34.0522 and longitude is -118.2437.",
            ),
            row("a3", 4, "Assistant: Here is the forecast."),
            row("u4", 5, "User: Thanks, should I pack an umbrella?"),
        ];
        let idx = ConversationIndex::build_scoped(benign, Visibility::Public).unwrap();
        let got = idx
            .exchange_pool(&query, 6, 6000, 0, &HashSet::new())
            .unwrap();
        assert!(got
            .iter()
            .any(|h| h.key == "u2" && h.clarification.is_some()));

        // 4. Vetoing u0, a1, or u2 kills the clarification link without mutating the index.
        for veto in ["u0", "a1", "u2"] {
            let blocked: HashSet<String> = [veto.to_string()].into_iter().collect();
            let restricted = idx.exchange_pool(&query, 6, 6000, 0, &blocked).unwrap();
            assert!(
                !restricted
                    .iter()
                    .any(|h| h.key == "u2" && h.clarification.is_some()),
                "veto {veto} did not drop u2 link"
            );
        }
        assert_eq!(
            idx.exchange_pool(&query, 6, 6000, 0, &HashSet::new())
                .unwrap(),
            got
        );
    }

    #[test]
    fn downstream_exchange_confirms_bare_values_and_redaction_subsets_match_rebuild() {
        let op = forecast_op();
        let records = [
            ("u0", "User: Give me the 10-day weather forecast."),
            (
                "a1",
                "Assistant: Could you please provide your latitude and longitude?",
            ),
            ("u2", "User: 34.0522, -118.2437."),
            (
                "a3",
                "Assistant: Fetching the 10-day weather forecast for 34.0522, -118.2437.",
            ),
            (
                "u4",
                "User: Wait, 34.0522 was wrong.",
            ),
            ("a5", "Assistant: Noted."),
        ];
        let build_rows = |mask: usize, rev: bool| {
            let mut v: Vec<_> = records
                .iter()
                .enumerate()
                .map(|(i, &(k, text))| {
                    let body = if mask & (1 << i) == 0 {
                        text
                    } else {
                        "[redacted]"
                    };
                    row(k, (i + 1) as i64, body)
                })
                .collect();
            if rev {
                v.reverse();
            }
            v
        };
        let query = ConversationQuery::new("10-day weather forecast")
            .with_operation(&op)
            .with_clarifications()
            .with_echoed_details();

        // When u4 is absent (redacted), a3 confirms u2's bare coordinates!
        let mut idx = ConversationIndex::build_scoped(build_rows(0, true), Visibility::Public)
            .unwrap();
        idx.update(build_rows(0, false)).unwrap();

        let no_u4: HashSet<String> = ["u4".to_string()].into_iter().collect();
        let confirmed = idx.exchange_pool(&query, 6, 6000, 0, &no_u4).unwrap();
        let u2 = confirmed.iter().find(|h| h.key == "u2").unwrap();
        let w = u2.clarification.as_ref().unwrap();
        assert_eq!(w.confirmation_key.as_deref(), Some("a3"));
        assert!(u2.reply_keys().any(|k| k == "a3"));

        // Exhaustive subset veto parity against fresh independently redacted rebuilds.
        for mask in 0..(1 << records.len()) {
            let vetoes: HashSet<String> = records
                .iter()
                .enumerate()
                .filter_map(|(i, (k, _))| (mask & (1 << i) != 0).then(|| (*k).to_owned()))
                .collect();
            let fresh =
                ConversationIndex::build_scoped(build_rows(mask, false), Visibility::Public)
                    .unwrap();
            let expected = fresh
                .exchange_pool(&query, 6, 6000, 0, &HashSet::new())
                .unwrap();
            let actual = idx.exchange_pool(&query, 6, 6000, 0, &vetoes).unwrap();
            assert_eq!(actual, expected, "subset mask {mask:06b}");
        }
    }
}
