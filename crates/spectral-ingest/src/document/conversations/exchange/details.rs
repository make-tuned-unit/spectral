//! Additional evidence in an explicitly labeled exchange. A word can
//! contribute once, at the first record of the current uninterrupted
//! dialogue containing it, if that record was a user prompt and a reply
//! to the same prompt repeated the word. This is not a truth judgment.

use super::super::{query_terms, QueryTokens};
use super::{ConversationIndex, Layout, NONE};

// Keep evidence for long pasted documents bounded. Exclude question and
// operation terms before imposing the cap.
const LIMIT: usize = 16;

/// A stem first seen in this user message in the eligible dialogue,
/// then repeated by a reply. The key identifies the earliest such reply.
/// A gap in ordering, unrecognized role or rejected record starts a new
/// dialogue for this comparison. Query and operation stems, speaker
/// labels, and the stemmed function-word list are excluded.
#[derive(Debug, Clone, PartialEq)]
pub struct ExchangeDetail {
    pub stem: String,
    pub reply_key: String,
    /// Number of eligible user prompts in the snapshot.
    pub prompts: usize,
    /// Prompts containing the stem, including the one being scored.
    pub frequency: usize,
    /// Squared log inverse prompt frequency, normalized to the corpus size.
    pub weight: f64,
}

#[derive(Clone, Copy)]
struct Stat {
    frequency: usize,
    weight: f64,
}

impl Stat {
    fn new(frequency: usize, prompts: usize, log_total: f64) -> Self {
        let weight = if frequency == 0 || frequency == prompts {
            0.
        } else {
            let idf = (((prompts + 1) as f64) / (frequency as f64 + 0.5)).ln();
            (idf / log_total).powi(2)
        };
        Self { frequency, weight }
    }
}

// If this stem reappeared in the same uninterrupted dialogue, prior
// identifies its closest earlier occurrence (in either role). Cutting
// a dialogue may make a later mention the first one in the new segment.
#[derive(Clone, Copy)]
struct Evidence {
    word: usize,
    via: u32,
    prior: u32,
}

pub(super) struct Table {
    // Stem order gives stable IDs independent of insertion and hash order.
    words: Vec<Box<str>>,
    stats: Vec<Stat>,
    // Concatenated prompt postings for just the potentially useful stems.
    // Each group's length is stats[word].frequency.
    occurrences: Vec<u32>,
    ranges: Vec<usize>,
    rows: Vec<Evidence>,
}

/// All query terms, live exclusions and derived counts stay in this view.
pub(super) struct View<'a> {
    table: &'a Table,
    layout: &'a Layout,
    stats: Vec<Stat>,
    runs: Vec<u32>,
    changed_frequency: bool,
}

const SHARE: f64 = 0.25;
pub(super) const UPPER: f64 = 1.0 + SHARE;

pub(super) fn multiplier(mass: f64) -> f64 {
    1.0 + SHARE * (mass / (1.0 + mass))
}

fn runs(idx: &ConversationIndex, layout: &Layout) -> Vec<u32> {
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

impl Table {
    pub(super) fn get<'a>(idx: &ConversationIndex, layout: &'a Layout) -> anyhow::Result<&'a Self> {
        if let Some(ready) = layout.details.get() {
            return Ok(ready);
        }
        let labels = query_terms(&format!(
            "User Human Assistant Agent Tool Call {}",
            super::super::super::FUNCTION_WORDS.join(" ")
        ))?;
        Ok(layout
            .details
            .get_or_init(|| Self::build(idx, layout, &labels)))
    }

    fn build(idx: &ConversationIndex, layout: &Layout, labels: &[(String, usize)]) -> Self {
        let starts = runs(idx, layout);
        let n = idx.slots.len();
        let mut rank = vec![NONE; n];
        for (i, &slot) in idx.convs.iter().flat_map(|c| &c.slots).enumerate() {
            rank[slot as usize] = i as u32;
        }
        let mut words = Vec::new();
        let mut stats = Vec::new();
        let mut occurrences = Vec::new();
        let mut ranges = vec![0usize; n + 1];
        let mut rows = Vec::new();
        let mut ordered = Vec::new();
        let prompts = layout.prompts.len();
        let log_total = ((prompts + 1) as f64).ln();
        let mut terms: Vec<_> = idx.words.iter().filter(|(_, p)| p.len() >= 2).collect();
        terms.sort_unstable_by_key(|(stem, _)| *stem);
        for (stem, postings) in terms {
            if contains(labels, stem) {
                continue;
            }
            ordered.clear();
            ordered.extend(
                postings
                    .iter()
                    .map(|p| p.slot)
                    .filter(|&s| layout.source[s as usize] != NONE),
            );
            if ordered.len() < 2 {
                continue;
            }
            ordered.sort_unstable_by_key(|&s| rank[s as usize]);
            let begin = rows.len();
            let offset = occurrences.len();
            let mut previous = NONE;
            let mut before = NONE;
            for &slot in &ordered {
                let origin = layout.source[slot as usize];
                if origin == slot {
                    occurrences.push(slot);
                } else if origin == previous {
                    // Exactly the first echo follows its prompt in this
                    // stem's posting list, even with intervening replies.
                    let prior =
                        if before != NONE && starts[before as usize] == starts[origin as usize] {
                            before
                        } else {
                            NONE
                        };
                    rows.push(Evidence {
                        word: words.len(),
                        via: slot,
                        prior,
                    });
                }
                before = previous;
                previous = slot;
            }
            let frequency = occurrences.len() - offset;
            // Disputes cannot make a stem present in every prompt rarer.
            if rows.len() == begin || frequency == prompts {
                rows.truncate(begin);
                occurrences.truncate(offset);
                continue;
            }
            for row in &rows[begin..] {
                ranges[layout.source[row.via as usize] as usize + 1] += 1;
            }
            stats.push(Stat::new(frequency, prompts, log_total));
            words.push(stem.clone().into_boxed_str());
        }
        for i in 0..n {
            ranges[i + 1] += ranges[i];
        }
        rows.sort_unstable_by_key(|e| {
            (
                layout.source[e.via as usize],
                stats[e.word].frequency,
                e.word,
            )
        });
        Self {
            words,
            stats,
            occurrences,
            ranges,
            rows,
        }
    }

    pub(super) fn view<'a>(
        &'a self,
        idx: &ConversationIndex,
        clean: &'a Layout,
        restricted: Option<&'a Layout>,
        question: &QueryTokens,
        hints: &[(String, usize)],
    ) -> View<'a> {
        let layout = restricted.unwrap_or(clean);
        let prompts = layout.prompts.len();
        let changed_frequency = prompts != clean.prompts.len();
        let mut stats = self.stats.clone();
        if changed_frequency {
            let log_total = ((prompts + 1) as f64).ln();
            let mut offset = 0;
            for stat in &mut stats {
                let end = offset + stat.frequency;
                let frequency = self.occurrences[offset..end]
                    .iter()
                    .filter(|&&slot| layout.source[slot as usize] != NONE)
                    .count();
                *stat = Stat::new(frequency, prompts, log_total);
                offset = end;
            }
        }
        for (word, _) in question.terms.iter().chain(hints) {
            if let Ok(w) = self.words.binary_search_by(|s| s.as_ref().cmp(word)) {
                stats[w].weight = 0.;
            }
        }
        let runs = restricted.map(|l| runs(idx, l)).unwrap_or_default();
        View {
            table: self,
            layout,
            stats,
            runs,
            changed_frequency,
        }
    }
}

/// Reusable scratch buffer for querying detail multipliers without exposing
/// internal evidence records.
pub(super) struct Scratch(Vec<Evidence>);

impl Scratch {
    pub(super) fn new() -> Self {
        Self(Vec::with_capacity(LIMIT))
    }
}

impl View<'_> {
    pub(super) fn multiplier_for(&self, i: usize, scratch: &mut Scratch) -> f64 {
        self.selected(i, &mut scratch.0);
        let mass = scratch.0.iter().map(|e| self.stats[e.word].weight).sum();
        multiplier(mass)
    }
}

impl View<'_> {
    fn selected(&self, i: usize, scratch: &mut Vec<Evidence>) {
        scratch.clear();
        let rows = &self.table.rows[self.table.ranges[i]..self.table.ranges[i + 1]];
        for &e in rows {
            if self.stats[e.word].weight == 0. {
                continue;
            }
            if self.runs.is_empty() {
                if e.prior != NONE {
                    continue;
                }
            } else if self.layout.source[e.via as usize] != i as u32
                || (e.prior != NONE && self.runs[e.prior as usize] == self.runs[i])
            {
                continue;
            }
            scratch.push(e);
            if !self.changed_frequency && scratch.len() == LIMIT {
                break;
            }
        }
        if self.changed_frequency {
            let order = |e: &Evidence| (self.stats[e.word].frequency, e.word);
            if scratch.len() > LIMIT {
                scratch.select_nth_unstable_by_key(LIMIT, order);
                scratch.truncate(LIMIT);
            }
            scratch.sort_unstable_by_key(order);
        }
    }

    pub(super) fn refine<'a>(
        &'a self,
        scores: &'a mut [f64],
    ) -> impl FnMut(usize, f64) -> f64 + 'a {
        let mut scratch = Scratch::new();
        move |i, upper| {
            if scores[i] != upper {
                scores[i] *= self.multiplier_for(i, &mut scratch);
            }
            scores[i]
        }
    }

    pub(super) fn proof(&self, idx: &ConversationIndex, i: usize) -> Vec<ExchangeDetail> {
        let mut scratch = Vec::new();
        self.selected(i, &mut scratch);
        scratch
            .into_iter()
            .map(|e| ExchangeDetail {
                stem: self.table.words[e.word].to_string(),
                reply_key: idx.slots[e.via as usize].key.to_string(),
                prompts: self.layout.prompts.len(),
                frequency: self.stats[e.word].frequency,
                weight: self.stats[e.word].weight,
            })
            .collect()
    }
}

fn contains(terms: &[(String, usize)], word: &str) -> bool {
    terms
        .binary_search_by(|(s, _)| s.as_str().cmp(word))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use crate::document::{
        ConversationIndex, ConversationQuery, ConversationRow, ExchangeHit, OperationCue,
    };
    use chrono::DateTime;
    use spectral_core::visibility::Visibility;

    fn row<'a>(key: &'a str, sec: i64, text: &'a str) -> ConversationRow<'a> {
        ConversationRow {
            key,
            text,
            conversation: Some("journal"),
            at: DateTime::from_timestamp(sec, 0),
        }
    }

    fn ask(index: &ConversationIndex, query: &str, blocked: &[&str]) -> Vec<ExchangeHit> {
        let excluded = blocked.iter().map(|s| s.to_string()).collect();
        index
            .exchange_pool(
                &ConversationQuery::new(query).with_echoed_details(),
                12,
                6000,
                0,
                &excluded,
            )
            .unwrap()
    }

    #[test]
    fn requires_a_match_and_the_first_use_by_the_user() {
        let rows = || {
            vec![
                row("q0", 0, "Human: cobalt"),
                row("a0", 1, "Assistant: magnet"),
                row(
                    "q",
                    2,
                    "User: the beacon cobalt magnet postal kelp 77 tool call agent",
                ),
                row(
                    "tool",
                    3,
                    "Tool Call: the beacon magnet cobalt postal kelp user",
                ),
                row("a", 4, "Agent: kelp kelp 77"),
                row("q2", 5, "User: 77 again"),
                row("a2", 6, "Assistant: 77"),
            ]
        };
        let op = OperationCue::new("postal", &[]).unwrap();
        let mut index = ConversationIndex::build_scoped(rows(), Visibility::Public).unwrap();
        assert!(ask(&index, "unmatched", &[]).is_empty());
        let q = ConversationQuery::new("the beacon").with_operation(&op);
        let base = index
            .exchange_pool(&q, 8, 6000, 0, &Default::default())
            .unwrap();
        assert_eq!(base.len(), 1);
        assert!(base[0].details.is_empty());
        assert_eq!(base[0].detail_multiplier(), 1.0);
        let q = q.with_echoed_details();
        let search = |idx: &ConversationIndex| {
            idx.exchange_pool(&q, 8, 6000, 0, &Default::default())
                .unwrap()
        };
        let boosted = search(&index);
        assert_eq!(boosted.len(), 1);
        let hit = &boosted[0];
        assert_eq!(hit.key, "q");
        assert_eq!(hit.cues, base[0].cues);
        let proof: Vec<_> = hit
            .details
            .iter()
            .map(|d| {
                (
                    d.stem.as_str(),
                    d.frequency,
                    d.prompts,
                    d.reply_key.as_str(),
                )
            })
            .collect();
        assert_eq!(proof, [("kelp", 1, 3, "tool"), ("77", 2, 3, "a")]);
        let weight = |f| (f64::ln(4. / (f + 0.5)) / 4f64.ln()).powi(2);
        let mass = weight(1.) + weight(2.);
        assert!((hit.detail_multiplier() - (1. + 0.25 * mass / (1. + mass))).abs() < 1e-14);
        assert_eq!(hit.score, base[0].score * hit.detail_multiplier());
        assert!(hit.reply_keys().any(|k| k == "a"));
        assert!(ask(&index, "again", &[])[0].details.is_empty());
        // Without a query hint, the same stem may count as a detail.
        assert!(ask(&index, "beacon", &[])[0]
            .details
            .iter()
            .any(|d| d.stem == "postal"));
        let old = index.clone();
        let mut changed = rows();
        changed.reverse();
        let built = ConversationIndex::build_scoped(changed, Visibility::Public).unwrap();
        assert_eq!(search(&built), boosted);
        let revised = || {
            let mut changed = rows();
            changed.iter_mut().find(|r| r.key == "a").unwrap().text = "Assistant: noted";
            changed
        };
        index.update(revised()).unwrap();
        assert_eq!(search(&index)[0].details.len(), 1);
        let mut changed = revised();
        changed.retain(|r| r.key != "tool");
        index.update(changed).unwrap();
        assert!(search(&index)[0].details.is_empty());
        index.update(rows()).unwrap();
        assert_eq!(search(&index), boosted);
        assert_eq!(search(&old), boosted);
    }

    #[test]
    fn gaps_do_not_allow_out_of_order_or_rejected_contributions() {
        for (sec, label, blocked, echoes, repeat) in [
            (2, "Assistant: kelp", &[][..], true, false),
            (1, "Assistant: kelp", &[][..], false, true),
            (2, "Narrator: kelp", &[][..], false, true),
            (2, "Assistant: kelp", &["a"][..], false, true),
        ] {
            let rows = vec![
                row("q", 1, "User: beacon kelp"),
                row("a", sec, label),
                row("a2", 3, "Assistant: kelp"),
                row("q2", 4, "Human: signal kelp"),
                row("a3", 5, "Tool: kelp"),
                row("q3", 6, "User: filler"),
            ];
            let index = ConversationIndex::build_scoped(rows, Visibility::Public).unwrap();
            let before = ask(&index, "beacon", &[]);
            let got = ask(&index, "beacon", blocked);
            assert_eq!(!got[0].details.is_empty(), echoes);
            assert_eq!(
                !ask(&index, "signal", blocked)[0].details.is_empty(),
                repeat
            );
            if echoes {
                assert_eq!(got[0].details[0].reply_key, "a");
            }
            assert_eq!(ask(&index, "beacon", &[]), before);
        }
    }

    #[test]
    fn applies_the_limit_after_filtering_in_deterministic_rarity_order() {
        let words = (0..40)
            .rev()
            .map(|i| format!("t{i:02}"))
            .collect::<Vec<_>>()
            .join(" ");
        let intro = format!("User: {words}");
        let echo = format!("Assistant: {words}");
        let index = ConversationIndex::build_scoped(
            vec![
                row("q", 1, &intro),
                row("a", 2, &echo),
                row("q2", 3, "User: t01"),
                row("q3", 4, "User: end"),
            ],
            Visibility::Public,
        )
        .unwrap();
        let got = ask(&index, "t00 t02", &[]);
        assert_eq!(got.len(), 1);
        assert!(got[0].detail_multiplier() < 1.25);
        let names: Vec<_> = got[0].details.iter().map(|r| r.stem.clone()).collect();
        assert_eq!(
            names,
            (3..19).map(|i| format!("t{i:02}")).collect::<Vec<_>>()
        );
    }
    #[test]
    fn restricting_every_subset_matches_an_independently_redacted_snapshot() {
        let records = [
            ("u1", "User: beacon rain cloud"),
            ("r1", "Assistant: rain violet"),
            ("t1", "Tool: sky cloud"),
            ("u2", "Human: beacon violet rain cloud sky"),
            ("r2", "Agent: violet rain sky"),
            ("r3", "Assistant: rain cloud kelp"),
            ("u3", "User: beacon kelp"),
            ("t2", "Tool Call: kelp"),
            ("u4", "User: beacon violet amber"),
            ("r4", "Assistant: amber violet sky"),
        ];
        // Preserve position and ties. A redaction explicitly breaks a
        // dialogue, unlike removing the row and joining its neighbors.
        let rows = |mask: usize, backwards: bool| {
            records
                .iter()
                .enumerate()
                .map(|(i, &(key, text))| {
                    let sec = if backwards { 100 - i as i64 } else { i as i64 };
                    let body = if mask & (1 << i) == 0 {
                        text
                    } else {
                        "[redacted]"
                    };
                    row(key, sec, body)
                })
                .collect::<Vec<_>>()
        };
        let mut idx = ConversationIndex::build_scoped(rows(0, true), Visibility::Public).unwrap();
        idx.update(rows(0, false)).unwrap();
        let query = ConversationQuery::new("beacon sky").with_echoed_details();
        let initial = idx
            .exchange_pool(&query, 5, 6000, 0, &Default::default())
            .unwrap();
        for mask in 0..(1 << records.len()) {
            let mut vetoes = records
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, (key, _))| key.to_string())
                .collect::<std::collections::HashSet<_>>();
            vetoes.insert("missing".into());
            let fresh =
                ConversationIndex::build_scoped(rows(mask, false), Visibility::Public).unwrap();
            let expected = fresh
                .exchange_pool(&query, 5, 6000, 0, &Default::default())
                .unwrap();
            let got = idx.exchange_pool(&query, 5, 6000, 0, &vetoes).unwrap();
            assert_eq!(got, expected, "mask {mask:010b}");
        }
        assert_eq!(
            initial,
            idx.exchange_pool(&query, 5, 6000, 0, &Default::default())
                .unwrap()
        );
    }
    #[test]
    fn upper_bounds_preserve_the_full_greedy_order() {
        use super::super::super::pick_ranked;
        use std::collections::HashSet;
        let mut seed = 0x197368cbe57_u64;
        let mut next = |limit: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed as usize) % limit
        };
        for trial in 0..300 {
            let n = next(2400);
            let group = 1 + next(6);
            let max = next(35);
            let bytes = next(2048);
            let depth = if trial % 3 == 0 { 0 } else { next(120) };
            let tie = |i: usize, j: usize| j.cmp(&i);
            let mut upper = Vec::new();
            let mut exact = Vec::new();
            let mut cost = Vec::new();
            for i in 0..n {
                let score = next(70);
                let bound = match trial % 4 {
                    0 => 70,
                    1 => score,
                    _ => score + next(20),
                };
                exact.push(score as f64);
                upper.push((bound as f64, i));
                cost.push(1 + next(180));
            }
            let mut seen = HashSet::new();
            let actual = pick_ranked(
                upper,
                tie,
                |i| cost[i / group],
                (max, bytes),
                depth,
                |i| seen.insert(i / group),
                Some(|i, _| exact[i]),
            );
            let mut order: Vec<_> = (0..n).collect();
            order.sort_unstable_by(|&a, &b| exact[b].total_cmp(&exact[a]).then(tie(a, b)));
            let mut expected = Vec::new();
            let (mut room, mut left) = (bytes, max);
            seen.clear();
            for (rank, i) in order
                .into_iter()
                .filter(|i| seen.insert(*i / group))
                .enumerate()
            {
                let size = cost[i / group];
                let fits = left > 0 && size <= room;
                if fits {
                    room -= size;
                    left -= 1;
                }
                if rank < depth || fits {
                    expected.push(i);
                }
            }
            assert_eq!(actual, expected, "trial {trial}");
        }

        // A large, separated tail never needs a detailed comparison.
        let mut inspected = 0;
        let order = (0..10_000)
            .rev()
            .map(|i| {
                let bound = if i < 8 { 20. } else { 1. };
                (bound, i)
            })
            .collect();
        let got = pick_ranked(
            order,
            |a, b| a.cmp(&b),
            |_| 1,
            (6, 100),
            0,
            |_| true,
            Some(|_: usize, v: f64| {
                inspected += 1;
                v * 0.8
            }),
        );
        assert_eq!(got, [0, 1, 2, 3, 4, 5]);
        assert!(inspected < 100, "refined {inspected}");
    }
}
