//! Source turn retrieval under a shared byte and message budget.
use super::{
    elapsed, fixture, sparse, vectors::Vectors, Args, Memory, Prediction, Query, Replay, Run, Task,
};
use anyhow::{ensure, Result};
use spectral::{
    ConversationQuery, EvidenceSelection as Select, HarmonyConfig, HarmonyMatch, HarmonyStageTrace,
    OperationCue, Visibility::Public,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

const MESSAGES: usize = 6;
const BYTES: usize = 6_000;
const DEEP_TRACE_DEPTH: usize = 2000;

#[derive(serde::Serialize, Default)]
struct QueryTrace {
    key: String,
    deep: BTreeMap<String, Vec<String>>,
    // The two deep exchange control pools differ only in their echo setting.
    // Names of aligned methods need not spell out that setting.
    detail_probes: BTreeMap<String, bool>,
    methods: BTreeMap<String, HarmonyStageTrace>,
}

fn order(history: &[Memory], scores: &[f64], domain: &[usize], all: bool) -> Vec<usize> {
    let mut ids: Vec<_> = domain
        .iter()
        .copied()
        .filter(|&i| all || scores[i] > 0.0)
        .collect();
    ids.sort_unstable_by(|&a, &b| {
        scores[b]
            .total_cmp(&scores[a])
            .then_with(|| history[a].episode.cmp(&history[b].episode))
            .then_with(|| history[a].step.cmp(&history[b].step))
            .then_with(|| history[a].key.cmp(&history[b].key))
    });
    ids
}

fn pack(history: &[Memory], ranked: &[usize], distinct: bool) -> Vec<String> {
    let mut room = BYTES;
    let mut keys = Vec::new();
    let mut seen = HashSet::new();
    for &i in ranked {
        let m = &history[i];
        let cost = m.text.len() + 1;
        if cost > room || (distinct && !seen.insert(&m.text)) {
            continue;
        }
        room -= cost;
        keys.push(m.key.clone());
        if keys.len() == MESSAGES || room == 0 {
            break;
        }
    }
    keys
}

fn report(
    out: &mut Prediction,
    history: &[Memory],
    order: &[usize],
    name: &str,
    users: bool,
) -> Result<()> {
    let scope = if users { "user" } else { "all" };
    let distinct = if users { "user_distinct" } else { "distinct" };
    out.record(format!("{name}_{scope}"), pack(history, order, false))?;
    out.record(format!("{name}_{distinct}"), pack(history, order, true))
}

fn fused(n: usize, ranks: &[&[usize]], k: f64) -> Vec<f64> {
    let mut scores = vec![0.0; n];
    for ranked in ranks {
        for (rank, &i) in ranked.iter().enumerate() {
            scores[i] += 1.0 / (k + 1.0 + rank as f64);
        }
    }
    scores
}

fn normalized(terms: &[&[f64]], domain: &[usize]) -> Vec<f64> {
    let mut out = vec![0.0; terms[0].len()];
    for scores in terms {
        let best = domain.iter().map(|&i| scores[i]).fold(0.0, f64::max);
        if best > 0.0 {
            for &i in domain {
                out[i] += scores[i] / best;
            }
        }
    }
    out
}

/// A control which also uses the conversation grouping and local context.
fn neighborhood(history: &[Memory], scores: &[f64]) -> Vec<f64> {
    let mut out = scores.to_vec();
    let mut start = 0;
    while start < history.len() {
        let mut end = start + 1;
        while end < history.len() && history[end].episode == history[start].episode {
            end += 1;
        }
        let best = scores[start..end].iter().copied().fold(0.0, f64::max);
        for i in start..end {
            let a = if i > start { scores[i - 1] } else { 0.0 };
            let b = if i + 1 < end { scores[i + 1] } else { 0.0 };
            out[i] += 0.25 * (best + a.max(b));
        }
        start = end;
    }
    out
}

/// Public transcript roles only. A paired document ends at the next
/// initiating message or episode boundary. Include intermediate tool
/// text in the joined-word variant for a stronger sparse comparison.
fn replies(history: &[Memory], i: usize) -> impl Iterator<Item = usize> + '_ {
    (i + 1..history.len())
        .take_while(move |&j| history[j].episode == history[i].episode && history[j].role != "user")
}

/// Immediate following user turn inside the same episode, for the simple
/// next-user expansion control under the same message and byte budget.
fn next_user_turns(history: &[Memory]) -> Vec<Option<usize>> {
    let mut next = vec![None; history.len()];
    for i in 0..history.len() {
        if history[i].role != "user" {
            continue;
        }
        for j in (i + 1)..history.len() {
            if history[j].episode != history[i].episode {
                break;
            }
            if history[j].role == "user" {
                next[i] = Some(j);
                break;
            }
        }
    }
    next
}

/// Interleaved next-user expansion (`k0, next(k0), k1, next(k1), ...`) under
/// the same 6-message / 6,000-byte budget.
fn expand_next_user(ranked: &[usize], next_user: &[Option<usize>]) -> Vec<usize> {
    let mut out = Vec::with_capacity(ranked.len().min(64) * 2);
    let mut seen = HashSet::new();
    for &i in ranked.iter().take(64) {
        if seen.insert(i) {
            out.push(i);
        }
        if let Some(j) = next_user[i] {
            if seen.insert(j) {
                out.push(j);
            }
        }
    }
    out
}

/// Conservative next-user expansion: keep top-5 ranked turns and append the
/// immediate following user turn of the top-1 hit before continuing.
fn expand_top1_next_user(
    history: &[Memory],
    ranked: &[usize],
    next_user: &[Option<usize>],
) -> Vec<usize> {
    let mut base = Vec::new();
    let mut seen_text = HashSet::new();
    let mut seen_idx = HashSet::new();
    let mut room = BYTES;
    for &i in ranked {
        let m = &history[i];
        let cost = m.text.len() + 1;
        if cost > room || !seen_text.insert(&m.text) {
            continue;
        }
        room -= cost;
        seen_idx.insert(i);
        base.push(i);
        if base.len() == MESSAGES - 1 || room == 0 {
            break;
        }
    }
    if let Some(&first) = base.first() {
        if let Some(next_i) = next_user[first] {
            if seen_idx.insert(next_i) {
                base.push(next_i);
            }
        }
    }
    for &i in ranked.iter().take(64) {
        if seen_idx.insert(i) {
            base.push(i);
        }
    }
    base
}

fn paired_scores(history: &[Memory], users: &[usize], scores: &[f64]) -> Vec<f64> {
    let mut pairs = vec![0.0; history.len()];
    for &i in users {
        let best = replies(history, i)
            .filter(|&j| history[j].role == "assistant")
            .map(|j| scores[j])
            .fold(0.0, f64::max);
        pairs[i] = 0.5 * (scores[i].max(0.0) + best);
    }
    pairs
}

fn paired_index(history: &[Memory], users: &[usize], words: &[Vec<u32>]) -> Result<sparse::Index> {
    let mut docs = vec![Vec::new(); history.len()];
    for &i in users {
        for j in std::iter::once(i).chain(replies(history, i)) {
            docs[i].extend_from_slice(&words[j]);
        }
    }
    sparse::Index::new(&docs, |i| history[i].role == "user")
}

/// Give lexical controls the same auxiliary words as Spectral. Score a
/// second BM25 control with identical dilution and no duplicated stems.
fn hinted_bm25(index: &sparse::Index, question: &[u32], hint: &[u32]) -> Vec<f64> {
    let mut extra = hint.to_vec();
    extra.sort_unstable();
    extra.dedup();
    extra.retain(|w| !question.contains(w));
    let mut scores = index.score(question).bm25;
    for (base, increment) in scores.iter_mut().zip(index.score(&extra).bm25) {
        *base += 0.5 * increment;
    }
    scores
}

fn controls(
    replay: &mut Replay,
    vectors: Option<&Vectors>,
    operations: Option<&[OperationCue]>,
) -> Result<()> {
    let start = Instant::now();
    let history = &replay.history;
    let n = history.len();
    let all: Vec<_> = (0..n).collect();
    let users: Vec<_> = (0..n).filter(|&i| history[i].role == "user").collect();
    let words = sparse::tokenize(
        history
            .iter()
            .map(|m| m.text.as_str())
            .chain(replay.queries.iter().map(|q| q.text.as_str()))
            .chain(
                operations
                    .unwrap_or_default()
                    .iter()
                    .map(OperationCue::words),
            ),
    )?;
    let full = sparse::Index::new(&words[..n], |_| true)?;
    let user_index = sparse::Index::new(&words[..n], |i| history[i].role == "user")?;
    let joined_index = paired_index(history, &users, &words)?;
    let next_user = next_user_turns(history);
    elapsed("control indexes", start);
    let start = Instant::now();
    for (qi, out) in replay.predictions.iter_mut().enumerate() {
        let question = &words[n + qi];
        let hint = operations.map(|_| &words[n + replay.queries.len() + qi]);
        let combined;
        let query = if let Some(hint) = hint {
            combined = [question.as_slice(), hint.as_slice()].concat();
            &combined
        } else {
            question
        };
        let raw = full.score(query);
        let user = user_index.score(query);
        let dense = vectors.map(|v| v.similarities(qi));
        let shared = normalized(&[&raw.bm25, &raw.cosine], &all);
        let context = neighborhood(history, &shared);
        let joined = joined_index.score(query);
        let paired_bm = paired_scores(history, &users, &raw.bm25);
        let paired_tf = paired_scores(history, &users, &raw.cosine);
        let by_user = |s: &[f64]| order(history, s, &users, false);
        let dense_pair = dense.as_deref().map(|v| paired_scores(history, &users, v));
        let nearest_pair = dense_pair.as_deref().map(by_user);
        if let Some(nearest) = &nearest_pair {
            report(out, history, nearest, "paired_minilm", true)?;
            out.record(
                "paired_minilm_next_user_user_distinct",
                pack(history, &expand_next_user(nearest, &next_user), true),
            )?;
        }
        let hinted = hint.map(|tokens| hinted_bm25(&joined_index, question, tokens));
        for (name, scores) in [
            ("paired_bm25", &paired_bm),
            ("paired_tfidf", &paired_tf),
            ("joined_bm25", &joined.bm25),
            ("joined_tfidf", &joined.cosine),
        ]
        .into_iter()
        .chain(hinted.as_ref().map(|s| ("hint_bm25", s)))
        {
            let ranks = by_user(scores);
            report(out, history, &ranks, name, true)?;
            if matches!(name, "joined_bm25" | "hint_bm25") {
                out.record(
                    format!("{name}_next_user_user_distinct"),
                    pack(history, &expand_next_user(&ranks, &next_user), true),
                )?;
                out.record(
                    format!("{name}_next1_user_distinct"),
                    pack(
                        history,
                        &expand_top1_next_user(history, &ranks, &next_user),
                        true,
                    ),
                )?;
            }
            if let (Some(v), Some(nearest)) = (dense_pair.as_ref(), nearest_pair.as_ref()) {
                for k in [10, 60] {
                    let mix = fused(n, &[&ranks, nearest], k as f64);
                    report(
                        out,
                        history,
                        &by_user(&mix),
                        &format!("{name}_rrf{k}"),
                        true,
                    )?;
                }
                let mix = normalized(&[scores, v], &users);
                let blend_ranks = by_user(&mix);
                report(out, history, &blend_ranks, &format!("{name}_blend"), true)?;
                if matches!(name, "joined_bm25" | "hint_bm25") {
                    out.record(
                        format!("{name}_blend_next_user_user_distinct"),
                        pack(history, &expand_next_user(&blend_ranks, &next_user), true),
                    )?;
                    out.record(
                        format!("{name}_blend_next1_user_distinct"),
                        pack(
                            history,
                            &expand_top1_next_user(history, &blend_ranks, &next_user),
                            true,
                        ),
                    )?;
                }
            }
        }
        for (domain, u) in [(&all, false), (&users, true)] {
            let by = |s: &[f64]| order(history, s, domain, false);
            let bm = by(&raw.bm25);
            let cos = by(&raw.cosine);
            report(out, history, &bm, "bm25", u)?;
            if u {
                out.record(
                    "bm25_next_user_user_distinct",
                    pack(history, &expand_next_user(&bm, &next_user), true),
                )?;
            }
            report(out, history, &cos, "tfidf", u)?;
            report(out, history, &by(&shared), "lexical_blend", u)?;
            report(out, history, &by(&context), "episode_neighbor", u)?;
            if u {
                report(out, history, &by(&user.bm25), "bm25_refit", true)?;
                report(out, history, &by(&user.cosine), "tfidf_refit", true)?;
            }
            if let Some(v) = dense.as_deref() {
                let nearest = order(history, v, domain, true);
                report(out, history, &nearest, "minilm", u)?;
                let pair = fused(n, &[&bm, &nearest], 60.0);
                let triple = fused(n, &[&bm, &cos, &nearest], 60.0);
                report(out, history, &by(&pair), "rrf60", u)?;
                report(out, history, &by(&triple), "rrf60_three", u)?;
                let mix = normalized(&[&raw.bm25, &raw.cosine, v], domain);
                report(out, history, &by(&mix), "hybrid", u)?;
                if u {
                    let refit = normalized(&[&user.bm25, &user.cosine, v], domain);
                    report(out, history, &by(&refit), "hybrid_refit", true)?;
                }
            }
        }
    }
    elapsed("all control retrievals", start);
    Ok(())
}

/// Reconstruct speaker boundaries from the source rows, independently of
/// Spectral's text parsing and slot ordering. A reply cannot cross a user,
/// a speaker boundary or an episode. Verify every delivered score breakdown.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn verify_exchange(
    history: &[Memory],
    positions: &HashMap<&str, usize>,
    found: &HarmonyMatch,
    vector_query: Option<(&Vectors, usize, Option<&[Vec<f64>]>)>,
    has_operation: bool,
    has_details: bool,
    has_clarifications: bool,
    has_bm25: bool,
    has_followups: bool,
) -> Result<()> {
    let Some(hit) = &found.exchange_witness else {
        ensure!(
            found.exchange_score == 0.0,
            "exchange score without evidence"
        );
        return Ok(());
    };
    let origin = positions[hit.key.as_str()];
    ensure!(found.key == hit.key && history[origin].role == "user");
    ensure!(
        hit.score.is_finite()
            && hit.score > 0.0
            && (!hit.cues.is_empty()
                || hit.bm25.as_ref().is_some_and(|b| b.score > 0.0)
                || hit.similarity.is_some()
                || hit.clarification.is_some()
                || hit.followup.is_some())
    );
    let mut total = 0.0;
    let mut terms = HashSet::new();
    for cue in &hit.cues {
        ensure!(
            has_operation || !cue.from_operation,
            "invented operation hint"
        );
        ensure!(terms.insert(&cue.stem) && cue.prompts >= cue.repeated);
        ensure!(cue.direct >= 0.0 && cue.reply >= 0.0 && cue.direct + cue.reply > 0.0);
        ensure!(cue.reply_key.is_some() == (cue.reply > 0.0));
        if let Some(key) = &cue.reply_key {
            let end = positions[key.as_str()];
            ensure!(origin < end && history[origin].episode == history[end].episode);
            ensure!(
                history[origin + 1..=end]
                    .iter()
                    .all(|m| { matches!(m.role.as_str(), "assistant" | "tool" | "tool_calls") }),
                "reply from another exchange"
            );
        }
        total += cue.direct + cue.reply;
    }
    ensure!(has_bm25 || hit.bm25.is_none());
    if let Some(b) = &hit.bm25 {
        ensure!(
            b.share.is_finite()
                && (b.share - 0.50).abs() < 1e-12
                && b.score.is_finite()
                && b.score > 0.0
                && b.bm25_peak.is_finite()
                && b.bm25_peak >= b.score - 1e-12
                && b.word_peak.is_finite()
                && b.word_peak >= total - 1e-12
                && b.prompt_length_ratio > 0.0
                && b.reply_length_ratio >= 0.0
                && !b.cues.is_empty(),
            "invalid exchange BM25F witness"
        );
        let mut bm25_terms = HashSet::new();
        let mut bm25_sum = 0.0;
        for cue in &b.cues {
            ensure!(
                has_operation || !cue.from_operation,
                "invented operation hint in BM25F"
            );
            ensure!(bm25_terms.insert(&cue.stem) && cue.exchanges > 0);
            terms.insert(&cue.stem);
            ensure!(cue.prompt_tf > 0 || cue.reply_tf > 0);
            ensure!(cue.score.is_finite() && cue.score > 0.0);
            ensure!(cue.reply_keys.is_empty() == (cue.reply_tf == 0));
            let mut prev_pos = None;
            for key in &cue.reply_keys {
                let end = positions[key.as_str()];
                ensure!(
                    prev_pos.is_none_or(|p| p < end),
                    "BM25F reply keys not strictly ordered"
                );
                prev_pos = Some(end);
                ensure!(origin < end && history[origin].episode == history[end].episode);
                ensure!(
                    history[origin + 1..=end]
                        .iter()
                        .all(|m| matches!(m.role.as_str(), "assistant" | "tool" | "tool_calls")),
                    "BM25F reply from another exchange"
                );
            }
            bm25_sum += cue.score;
        }
        ensure!(
            (bm25_sum - b.score).abs() <= 1e-10 * b.score.max(1.0),
            "exchange BM25F sum mismatch"
        );
        let w_norm = if b.word_peak > 0.0 {
            total / b.word_peak
        } else {
            0.0
        };
        total = (1.0 - b.share) * w_norm + b.share * (b.score / b.bm25_peak);
    }
    if let Some(s) = &hit.similarity {
        let (vectors, qi, debias_basis) =
            vector_query.ok_or_else(|| anyhow::anyhow!("unconfigured vector"))?;
        let dot = |i| match debias_basis {
            Some(basis) => vectors.debiased_dot(qi, i, basis),
            None => vectors.positive_dot(qi, i),
        };
        // Independent scalar dot products using the source rows. Allow only
        // embedding roundoff on duplicate texts mapped to a shared vector.
        let tol = if debias_basis.is_some() { 1e-4 } else { 1e-5 };
        let close = |a: f64, b: f64| (a - b).abs() < tol;
        ensure!(close(s.prompt, dot(origin)), "wrong prompt cosine");
        let best = replies(history, origin)
            .filter(|&i| history[i].role == "assistant")
            .map(dot)
            .fold(0.0, f64::max);
        ensure!(close(s.reply, best), "missed best reply cosine");
        ensure!(s.reply_key.is_some() == (s.reply > 0.0));
        if let Some(key) = &s.reply_key {
            let i = positions[key.as_str()];
            ensure!(history[i].role == "assistant" && replies(history, origin).any(|j| j == i));
            ensure!(close(s.reply, dot(i)), "wrong reply cosine");
        }
        ensure!(s.word_peak.is_finite() && s.word_peak >= total);
        ensure!(s.pair_peak >= s.prompt + s.reply && s.pair_peak <= 2.0001);
        if s.word_peak > 0.0 {
            total /= s.word_peak;
        }
        total += ((s.prompt + s.reply) / s.pair_peak.max(1.0)).powi(2);
    }
    ensure!(has_clarifications || hit.clarification.is_none());
    if let Some(c) = &hit.clarification {
        let q_pos = positions[c.question_key.as_str()];
        let a_pos = positions[c.clarification_key.as_str()];
        ensure!(
            q_pos + 1 == a_pos
                && a_pos + 1 == origin
                && history[q_pos].episode == history[origin].episode
                && history[a_pos].episode == history[origin].episode
                && history[q_pos].role == "user"
                && history[a_pos].role == "assistant",
            "invalid clarification turn sequence"
        );
        ensure!(
            !c.matched_cues.is_empty()
                && c.novel_stems > 0
                && c.contribution.is_finite()
                && c.contribution > 0.0,
            "invalid clarification witness"
        );
        if let Some(ck) = &c.confirmation_key {
            let conf = positions[ck.as_str()];
            ensure!(
                replies(history, origin).any(|j| j == conf),
                "misplaced clarification confirmation"
            );
        }
        total += c.contribution;
    }
    ensure!(has_followups || hit.followup.is_none());
    if let Some(fu) = &hit.followup {
        let tool_pos = positions[fu.tool_key.as_str()];
        let follow_pos = positions[fu.followup_key.as_str()];
        ensure!(
            origin < tool_pos
                && tool_pos + 1 == follow_pos
                && history[origin].episode == history[tool_pos].episode
                && history[origin].episode == history[follow_pos].episode
                && matches!(history[tool_pos].role.as_str(), "tool" | "tool_calls")
                && history[follow_pos].role == "user"
                && history[origin + 1..=tool_pos]
                    .iter()
                    .all(|m| matches!(m.role.as_str(), "assistant" | "tool" | "tool_calls")),
            "invalid post-tool follow-up turn sequence"
        );
        ensure!(
            fu.contribution.is_finite() && fu.contribution > 0.0,
            "invalid post-tool follow-up witness"
        );
        total += fu.contribution;
    }
    ensure!(has_details || hit.details.is_empty());
    ensure!(hit.details.len() <= 16);
    let mut mass = 0.0;
    for d in &hit.details {
        ensure!(terms.insert(&d.stem) && d.frequency > 0 && d.frequency < d.prompts);
        let via = positions[d.reply_key.as_str()];
        ensure!(replies(history, origin).any(|j| j == via), "misplaced echo");
        let n = (d.prompts + 1) as f64;
        let weight = ((n / (d.frequency as f64 + 0.5)).ln() / n.ln()).powi(2);
        ensure!((weight - d.weight).abs() < 1e-12);
        mass += weight;
    }
    total *= 1.0 + 0.25 * mass / (1.0 + mass);
    ensure!((total - hit.score).abs() <= 1e-10 * total.max(1.0));
    Ok(())
}

fn engine(
    replay: &mut Replay,
    vectors: Option<&Arc<Vectors>>,
    operations: Option<&[OperationCue]>,
    trace_path: Option<&Path>,
) -> Result<()> {
    let root = tempfile::tempdir()?;
    let start = Instant::now();
    let (brain, ctx) = fixture(&replay.history, root.path())?;
    let positions: HashMap<_, _> = replay
        .history
        .iter()
        .enumerate()
        .map(|(i, m)| (m.key.as_str(), i))
        .collect();
    let contexts: Vec<_> = operations
        .unwrap_or_default()
        .iter()
        .map(|cue| ctx.clone().with_operation(cue.clone()))
        .collect();
    let mut traces: Option<Vec<QueryTrace>> = trace_path.map(|_| {
        replay
            .queries
            .iter()
            .map(|q| QueryTrace {
                key: q.key.clone(),
                ..Default::default()
            })
            .collect()
    });
    elapsed("database load", start);
    // Keep just one large production index in memory. Never change the
    // question to carry speaker hints, the reference source or a hidden goal.
    for embed in std::iter::once(None).chain(vectors.map(Some)) {
        let start = Instant::now();
        let (suffix, index) = if let Some(v) = embed {
            (
                "_minilm",
                brain.conversation_index_with(
                    Public,
                    &ctx,
                    v.embedder(&replay.history, &replay.queries),
                )?,
            )
        } else {
            ("", brain.conversation_index(Public, &ctx)?)
        };
        elapsed("production index", start);
        if let Some(qt) = traces.as_mut() {
            let tag = if embed.is_some() { "minilm" } else { "lexical" };
            let empty_veto = HashSet::new();
            for (qi, (query, rec)) in replay.queries.iter().zip(qt.iter_mut()).enumerate() {
                let mut q = ConversationQuery::new(&query.text).direct_only();
                if let Some(op) = operations.and_then(|ops| ops.get(qi)) {
                    q = q.with_operation(op);
                }
                let (direct_deep, ex_plain_deep) = index.exchange_candidates(
                    &q,
                    MESSAGES,
                    BYTES,
                    DEEP_TRACE_DEPTH,
                    &empty_veto,
                )?;
                let ex_detail_deep = index.exchange_pool(
                    &q.with_echoed_details(),
                    MESSAGES,
                    BYTES,
                    DEEP_TRACE_DEPTH,
                    &empty_veto,
                )?;
                rec.deep.insert(
                    format!("direct_{tag}"),
                    direct_deep.into_iter().map(|m| m.key).collect(),
                );
                rec.deep.insert(
                    format!("exchange_plain_{tag}"),
                    ex_plain_deep.into_iter().map(|h| h.key).collect(),
                );
                rec.deep.insert(
                    format!("exchange_detail_{tag}"),
                    ex_detail_deep.into_iter().map(|h| h.key).collect(),
                );
            }
        }
        let active_exchange_rows: Vec<usize> = if embed.is_some() {
            let mut rows = Vec::new();
            let mut active_ep: Option<&str> = None;
            let mut in_exchange = false;
            for (i, m) in replay.history.iter().enumerate() {
                if active_ep != Some(m.episode.as_str()) {
                    active_ep = Some(m.episode.as_str());
                    in_exchange = false;
                }
                if m.role == "user" {
                    in_exchange = true;
                    rows.push(i);
                } else if in_exchange
                    && matches!(m.role.as_str(), "assistant" | "tool" | "tool_calls")
                {
                    rows.push(i);
                } else {
                    in_exchange = false;
                }
            }
            rows
        } else {
            Vec::new()
        };
        let debias_u1 = embed.map(|v| v.debias_basis(&active_exchange_rows, 1));
        let debias_u3 = embed.map(|v| v.debias_basis(&active_exchange_rows, 3));
        let direct_name = format!("direct{suffix}_user_distinct");
        let start = Instant::now();
        for (query, out) in replay.queries.iter().zip(&mut replay.predictions) {
            let picked = index.candidate_pool(
                &ConversationQuery::new(&query.text).direct_only(),
                MESSAGES,
                BYTES,
                0,
                Select::UserMessages,
            )?;
            out.record(&direct_name, picked.into_iter().map(|m| m.key).collect())?;
        }
        elapsed(&direct_name, start);
        for (name, config) in [
            ("conversation", HarmonyConfig::lexical_only()),
            ("harmony", HarmonyConfig::full()),
            (
                "exchange",
                HarmonyConfig {
                    exchange_share: 1.0,
                    ..HarmonyConfig::lexical_only()
                },
            ),
            (
                "conversation_exchange",
                HarmonyConfig {
                    exchange_share: HarmonyConfig::user_exchanges().exchange_share,
                    ..HarmonyConfig::lexical_only()
                },
            ),
            ("harmony_exchange", HarmonyConfig::user_exchanges()),
            (
                "detail",
                HarmonyConfig {
                    exchange_share: 1.0,
                    prefer_details: true,
                    ..HarmonyConfig::lexical_only()
                },
            ),
            ("harmony_details", HarmonyConfig::user_details()),
            (
                "clarification",
                HarmonyConfig {
                    exchange_share: 1.0,
                    prefer_clarifications: true,
                    ..HarmonyConfig::lexical_only()
                },
            ),
            (
                "detail_clarification",
                HarmonyConfig {
                    exchange_share: 1.0,
                    prefer_details: true,
                    prefer_clarifications: true,
                    ..HarmonyConfig::lexical_only()
                },
            ),
            (
                "harmony_clarification",
                HarmonyConfig {
                    prefer_clarifications: true,
                    ..HarmonyConfig::user_exchanges()
                },
            ),
            (
                "harmony_details_clarification",
                HarmonyConfig::user_clarifications(),
            ),
            (
                "bm25f",
                HarmonyConfig {
                    exchange_share: 1.0,
                    prefer_exchange_bm25: true,
                    ..HarmonyConfig::lexical_only()
                },
            ),
            (
                "detail_bm25f",
                HarmonyConfig {
                    exchange_share: 1.0,
                    prefer_details: true,
                    prefer_exchange_bm25: true,
                    ..HarmonyConfig::lexical_only()
                },
            ),
            (
                "detail_bm25f_clarification",
                HarmonyConfig {
                    exchange_share: 1.0,
                    prefer_details: true,
                    prefer_clarifications: true,
                    prefer_exchange_bm25: true,
                    ..HarmonyConfig::lexical_only()
                },
            ),
            (
                "harmony_aligned_details_clarification",
                HarmonyConfig {
                    align_exchange_fusion: true,
                    ..HarmonyConfig::user_clarifications()
                },
            ),
            (
                "harmony_ex100_aligned_details_clarification",
                HarmonyConfig {
                    exchange_share: 1.0,
                    align_exchange_fusion: true,
                    ..HarmonyConfig::user_clarifications()
                },
            ),
            (
                "harmony_details_bm25f_clarification",
                HarmonyConfig {
                    prefer_exchange_bm25: true,
                    ..HarmonyConfig::user_clarifications()
                },
            ),
            (
                "harmony_aligned_bm25f_clarification",
                HarmonyConfig {
                    prefer_exchange_bm25: true,
                    align_exchange_fusion: true,
                    ..HarmonyConfig::user_clarifications()
                },
            ),
            (
                "harmony_ex100_aligned_bm25f_clarification",
                HarmonyConfig {
                    exchange_share: 1.0,
                    prefer_exchange_bm25: true,
                    align_exchange_fusion: true,
                    ..HarmonyConfig::user_clarifications()
                },
            ),
            (
                "detail_bm25f_clarification_u1",
                HarmonyConfig {
                    exchange_share: 1.0,
                    prefer_details: true,
                    prefer_clarifications: true,
                    prefer_exchange_bm25: true,
                    vector_debias_components: 1,
                    ..HarmonyConfig::lexical_only()
                },
            ),
            (
                "detail_bm25f_clarification_u3",
                HarmonyConfig {
                    exchange_share: 1.0,
                    prefer_details: true,
                    prefer_clarifications: true,
                    prefer_exchange_bm25: true,
                    vector_debias_components: 3,
                    ..HarmonyConfig::lexical_only()
                },
            ),
            (
                "harmony_aligned_bm25f_clarification_u1",
                HarmonyConfig {
                    prefer_exchange_bm25: true,
                    align_exchange_fusion: true,
                    vector_debias_components: 1,
                    ..HarmonyConfig::user_clarifications()
                },
            ),
            (
                "harmony_aligned_bm25f_clarification_u3",
                HarmonyConfig {
                    prefer_exchange_bm25: true,
                    align_exchange_fusion: true,
                    vector_debias_components: 3,
                    ..HarmonyConfig::user_clarifications()
                },
            ),
            (
                "harmony_ex100_aligned_bm25f_clarification_u1",
                HarmonyConfig {
                    exchange_share: 1.0,
                    prefer_exchange_bm25: true,
                    align_exchange_fusion: true,
                    vector_debias_components: 1,
                    ..HarmonyConfig::user_clarifications()
                },
            ),
            (
                "harmony_ex100_aligned_bm25f_clarification_u3",
                HarmonyConfig {
                    exchange_share: 1.0,
                    prefer_exchange_bm25: true,
                    align_exchange_fusion: true,
                    vector_debias_components: 3,
                    ..HarmonyConfig::user_clarifications()
                },
            ),
            (
                "detail_bm25f_clar_fu",
                HarmonyConfig {
                    exchange_share: 1.0,
                    prefer_details: true,
                    prefer_clarifications: true,
                    prefer_tool_followups: true,
                    prefer_exchange_bm25: true,
                    ..HarmonyConfig::lexical_only()
                },
            ),
            (
                "detail_bm25f_clar_fu_u1",
                HarmonyConfig {
                    exchange_share: 1.0,
                    prefer_details: true,
                    prefer_clarifications: true,
                    prefer_tool_followups: true,
                    prefer_exchange_bm25: true,
                    vector_debias_components: 1,
                    ..HarmonyConfig::lexical_only()
                },
            ),
            (
                "harmony_aligned_bm25f_clar_fu",
                HarmonyConfig {
                    prefer_tool_followups: true,
                    prefer_exchange_bm25: true,
                    align_exchange_fusion: true,
                    ..HarmonyConfig::user_clarifications()
                },
            ),
            (
                "harmony_aligned_bm25f_clar_fu_u1",
                HarmonyConfig {
                    prefer_tool_followups: true,
                    prefer_exchange_bm25: true,
                    align_exchange_fusion: true,
                    vector_debias_components: 1,
                    ..HarmonyConfig::user_clarifications()
                },
            ),
            (
                "harmony_aligned_bm25f_clar_fu_u3",
                HarmonyConfig {
                    prefer_tool_followups: true,
                    prefer_exchange_bm25: true,
                    align_exchange_fusion: true,
                    vector_debias_components: 3,
                    ..HarmonyConfig::user_clarifications()
                },
            ),
            (
                "harmony_ex100_aligned_bm25f_clar_fu_u1",
                HarmonyConfig::user_tool_arguments(),
            ),
            (
                "harmony_ex100_aligned_bm25f_clar_fu_u3",
                HarmonyConfig {
                    exchange_share: 1.0,
                    prefer_tool_followups: true,
                    prefer_exchange_bm25: true,
                    align_exchange_fusion: true,
                    vector_debias_components: 3,
                    ..HarmonyConfig::user_clarifications()
                },
            ),
        ] {
            if config.vector_debias_components > 0 && embed.is_none() {
                continue;
            }
            for (scope, selection) in [
                ("all", Select::All),
                ("distinct", Select::Distinct),
                ("user_distinct", Select::UserMessages),
            ] {
                if config.exchange_share > 0.0 && selection != Select::UserMessages {
                    continue;
                }
                let start = Instant::now();
                let key = format!("{name}{suffix}_{scope}");
                let config = HarmonyConfig {
                    selection,
                    ..config.clone()
                };
                let capture = traces.is_some()
                    && selection == Select::UserMessages
                    && config.exchange_share > 0.0;
                for (qi, (query, out)) in replay
                    .queries
                    .iter()
                    .zip(&mut replay.predictions)
                    .enumerate()
                {
                    let response = if capture {
                        let (resp, stage) = brain.harmony_search_traced(
                            Some(&index),
                            &query.text,
                            Public,
                            contexts.get(qi).unwrap_or(&ctx),
                            &config,
                            MESSAGES,
                            BYTES,
                        )?;
                        if let Some(qt) = traces.as_mut() {
                            qt[qi]
                                .detail_probes
                                .insert(key.clone(), config.prefer_details);
                            qt[qi].methods.insert(key.clone(), stage);
                        }
                        resp
                    } else {
                        brain.harmony_search(
                            Some(&index),
                            &query.text,
                            Public,
                            contexts.get(qi).unwrap_or(&ctx),
                            &config,
                            MESSAGES,
                            BYTES,
                        )?
                    };
                    ensure!(response.reused_index && response.matches.len() == response.hits.len());
                    ensure!(response
                        .matches
                        .iter()
                        .zip(&response.hits)
                        .all(|(r, h)| r.key == h.key));
                    let basis = match config.vector_debias_components {
                        1 => debias_u1.as_deref(),
                        3 => debias_u3.as_deref(),
                        _ => None,
                    };
                    for hit in &response.matches {
                        verify_exchange(
                            &replay.history,
                            &positions,
                            hit,
                            embed.map(|v| (v.as_ref(), qi, basis)),
                            operations.is_some() && config.exchange_share > 0.0,
                            config.prefer_details,
                            config.prefer_clarifications,
                            config.prefer_exchange_bm25,
                            config.prefer_tool_followups,
                        )?;
                    }
                    let keys = response.hits.into_iter().map(|h| h.key).collect();
                    out.record(&key, keys)?;
                }
                elapsed(&key, start);
            }
        }
    }
    if let (Some(path), Some(rows)) = (trace_path, traces) {
        let pending = path.with_extension("jsonl.pending");
        ensure!(pending != path);
        let mut out = BufWriter::new(File::create(&pending)?);
        for row in &rows {
            serde_json::to_writer(&mut out, row)?;
            out.write_all(b"\n")?;
        }
        out.flush()?;
        drop(out);
        fs::rename(pending, path)?;
    }
    Ok(())
}

fn operation(query: &Query) -> Result<OperationCue> {
    let Some(((role, name), fields)) = query.events.split_first() else {
        anyhow::bail!("missing operation");
    };
    ensure!(role == "operation");
    let mut names = Vec::with_capacity(fields.len());
    for (role, name) in fields {
        ensure!(role == "input" && !name.trim().is_empty());
        names.push(name.as_str());
    }
    ensure!(names.windows(2).all(|w| w[0] < w[1]));
    OperationCue::new(name, &names).ok_or_else(|| anyhow::anyhow!("invalid operation name"))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Partition {
    key: String,
    rows: usize,
}

fn evaluate(
    mode: Run,
    replay: &mut Replay,
    vectors: Option<&Arc<Vectors>>,
    operations: Option<&[OperationCue]>,
    trace_path: Option<&Path>,
) -> Result<()> {
    if mode != Run::Engine {
        controls(replay, vectors.map(Arc::as_ref), operations)?;
    }
    if mode != Run::Controls {
        engine(replay, vectors, operations, trace_path)?;
    }
    Ok(())
}

/// Each question belongs to its own user. Isolate even document frequencies,
/// nearest neighbors, duplicate detection, vocabulary and candidate generation.
fn transfer(args: &Args, replay: &mut Replay, vectors: Option<Arc<Vectors>>) -> Result<()> {
    let parts: Vec<Partition> = super::read(&args.inputs.join("partitions.jsonl"))?;
    ensure!(parts.len() == replay.queries.len(), "wrong partition count");
    let mut offset = 0;
    for (p, q) in parts.iter().zip(&replay.queries) {
        ensure!(q.key == p.key, "partition out of order");
        ensure!(
            p.rows > 0 && p.rows <= replay.history.len() - offset,
            "invalid partition size"
        );
        ensure!(
            replay.history[offset].step == 0,
            "partition splits an episode"
        );
        offset += p.rows;
    }
    ensure!(offset == replay.history.len(), "unassigned history");
    let sizes: Vec<_> = parts.iter().map(|p| p.rows).collect();
    let banks = vectors.map(|v| v.partition(&sizes)).transpose()?;
    let mut docs = std::mem::take(&mut replay.history).into_iter();
    for (i, ((query, out), size)) in replay
        .queries
        .drain(..)
        .zip(&mut replay.predictions)
        .zip(sizes)
        .enumerate()
    {
        let mut one = Replay {
            history: docs.by_ref().take(size).collect(),
            queries: vec![query],
            predictions: vec![std::mem::take(out)],
        };
        evaluate(
            args.run,
            &mut one,
            banks.as_ref().map(|b| &b[i]),
            None,
            None,
        )?;
        *out = one.predictions.remove(0);
    }
    Ok(())
}

pub(super) fn run(args: &Args, replay: &mut Replay) -> Result<()> {
    ensure!(replay.queries.iter().all(|q| !q.text.trim().is_empty()));
    let operations = if args.task == Task::Operations {
        Some(
            replay
                .queries
                .iter()
                .map(operation)
                .collect::<Result<Vec<_>>>()?,
        )
    } else {
        ensure!(replay.queries.iter().all(|q| q.events.is_empty()));
        None
    };
    ensure!(replay.history.iter().all(|m| matches!(
        m.role.as_str(),
        "user" | "assistant" | "tool" | "tool_calls"
    )));
    let vectors = Vectors::read(
        args,
        "history.jsonl",
        replay.history.len(),
        replay.queries.len(),
    )?;
    if args.task == Task::Transfer {
        return transfer(args, replay, vectors);
    }
    evaluate(
        args.run,
        replay,
        vectors.as_ref(),
        operations.as_deref(),
        args.trace.as_deref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(i: u32, episode: &str, text: &str) -> Memory {
        Memory {
            step: i,
            episode: episode.into(),
            key: format!("k{i}"),
            text: text.into(),
            role: "user".into(),
        }
    }

    #[test]
    fn matched_control_counts_only_novel_terms_once() -> Result<()> {
        let index = sparse::Index::new(&[vec![1], vec![2], vec![3]], |_| true)?;
        let scores = hinted_bm25(&index, &[1, 1], &[1, 2, 2]);
        assert_eq!(scores[0], 4.0 * scores[1]);
        assert_eq!(scores[2], 0.0);
        Ok(())
    }

    #[test]
    fn packing_charges_utf8_and_delimiter_and_keeps_looking() {
        let h = vec![
            item(0, "a", &"é".repeat(BYTES / 2)),
            item(1, "a", "small"),
            item(2, "a", "small"),
            item(3, "b", "ok"),
        ];
        let ranked = [0, 1, 2, 3];
        assert_eq!(pack(&h, &ranked, false), ["k1", "k2", "k3"]);
        assert_eq!(pack(&h, &ranked, true), ["k1", "k3"]);
        assert_eq!(
            neighborhood(&h, &[0.0, 0.0, 1.0, 0.0]),
            [0.25, 0.5, 1.25, 0.0]
        );
    }

    #[test]
    fn reciprocal_ranks_begin_at_one() {
        let v = fused(3, &[&[2, 0], &[0, 1]], 60.0);
        assert_eq!(v, [1.0 / 61.0 + 1.0 / 62.0, 1.0 / 62.0, 1.0 / 61.0]);
    }
}
