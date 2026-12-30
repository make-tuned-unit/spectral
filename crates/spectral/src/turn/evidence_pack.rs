//! Canonical structured evidence-pack renderer for [`EvidenceTurn`].
//!
//! Renders delivered sources, surfaced contradictions/supersessions, prior
//! outcomes, episode precedents (exact vs. structural template), associative
//! connections, and graph facts into clearly delimited sections. Receipt-
//! attributable sources (`turn.hits`) stay strictly segregated from inspect-
//! only context (`connections`, `used_together`, `episodes`, `graph`).

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use spectral_recognition::RecognitionConflict;

use super::conflicts::HitConflictKind;
use super::plan::{EvidenceTurn, OutcomeAdjustment};
use crate::RenderOptions;

mod handoff;

/// Render one [`EvidenceTurn`] into a deterministic, auditable structured
/// evidence pack suitable for actor prompts and inspection logs.
///
/// Pure formatting over the snapshot: no retrieval, recognition, writes, or
/// automatic reinforcement.
pub(crate) fn render(
    evidence: &EvidenceTurn,
    options: &RenderOptions<'_>,
    handoff_gap: Option<usize>,
) -> String {
    let mut sections: Vec<String> = Vec::new();

    // 1. Delivered sources (receipt-attributable).
    let disputed_keys: HashSet<&str> = evidence
        .outcome_adjustments
        .iter()
        .filter(|a| a.flagged_dispute)
        .map(|a| a.key.as_str())
        .collect();
    let mut delivered = String::from("[Delivered Sources (receipt-attributable)]\n");
    if evidence.turn.hits.is_empty() {
        delivered.push_str("(none)");
    } else {
        for (idx, hit) in evidence.turn.hits.iter().enumerate() {
            let at = evidence.observed.get(&hit.id).or(hit.created_at.as_ref());
            let line = crate::render::flat_hit_at(hit, options, at.map(String::as_str));
            if idx > 0 {
                delivered.push('\n');
            }
            let _ = write!(delivered, "[{}] {}", idx + 1, line);
            if disputed_keys.contains(hit.key.as_str()) {
                delivered.push_str(" [DISPUTED: prior Wrong/Contested outcome]");
            }
        }
    }
    sections.push(delivered);

    // 2. Non-destructive contradictions & supersessions.
    if !evidence.hit_conflicts.is_empty() {
        let mut block = String::from("[Contradictions & Supersessions]\n");
        for (idx, c) in evidence.hit_conflicts.iter().enumerate() {
            if idx > 0 {
                block.push('\n');
            }
            match &c.kind {
                HitConflictKind::Superseded { topic } => {
                    let _ = write!(
                        block,
                        "- Supersession on \"{topic}\": `{}` superseded by newer `{}`",
                        c.older_key, c.newer_key
                    );
                }
                HitConflictKind::Reversed(RecognitionConflict::Polarity) => {
                    let _ = write!(
                        block,
                        "- Polarity reversal between `{}` and `{}`",
                        c.older_key, c.newer_key
                    );
                }
                HitConflictKind::Reversed(RecognitionConflict::Direction) => {
                    let _ = write!(
                        block,
                        "- Direction/role swap between `{}` and `{}`",
                        c.older_key, c.newer_key
                    );
                }
                HitConflictKind::Reversed(RecognitionConflict::Value) => {
                    let _ = write!(
                        block,
                        "- Value change between `{}` and `{}`",
                        c.older_key, c.newer_key
                    );
                }
            }
        }
        sections.push(block);
    }

    // 3. Prior source outcomes & auditable ledger reranking adjustments.
    let notable_adjustments: Vec<&OutcomeAdjustment> = evidence
        .outcome_adjustments
        .iter()
        .filter(|a| {
            a.original_rank != a.final_rank
                || a.flagged_dispute
                || a.used_sessions > 0
                || a.wrong_sessions > 0
                || a.mixed_sessions > 0
        })
        .collect();
    if !evidence.prior_outcomes.is_empty()
        || !evidence.similar_outcomes.is_empty()
        || !notable_adjustments.is_empty()
    {
        let mut block = String::from("[Prior Source Outcomes]\n");
        let mut first = true;
        for out in &evidence.prior_outcomes {
            if !first {
                block.push('\n');
            }
            first = false;
            let _ = write!(
                block,
                "- [exact] `{}`: {:?} (used={}, wrong={}, mixed={}, ignored={})",
                out.memory.key,
                out.verdict(),
                out.used_sessions,
                out.wrong_sessions,
                out.mixed_sessions,
                out.ignored_sessions
            );
            write_withheld(&mut block, evidence, &out.memory.key);
        }
        for out in &evidence.similar_outcomes {
            if !first {
                block.push('\n');
            }
            first = false;
            let _ = write!(
                block,
                "- [pattern] `{}`: {:?} (used={}, wrong={}, mixed={}, ignored={})",
                out.memory.key,
                out.verdict(),
                out.used_sessions,
                out.wrong_sessions,
                out.mixed_sessions,
                out.ignored_sessions
            );
            write_withheld(&mut block, evidence, &out.memory.key);
        }
        for adj in notable_adjustments {
            if !first {
                block.push('\n');
            }
            first = false;
            let dispute = if adj.flagged_dispute {
                ", DISPUTED"
            } else {
                ""
            };
            let _ = write!(
                block,
                "- [ledger] `{}`: rank {} -> {} (x{:.2}, used={}, wrong={}, mixed={}{})",
                adj.key,
                adj.original_rank + 1,
                adj.final_rank + 1,
                adj.multiplier,
                adj.used_sessions,
                adj.wrong_sessions,
                adj.mixed_sessions,
                dispute
            );
        }
        sections.push(block);
    }

    // 4. Episode precedents (inspect-only; exact kept distinct from template).
    let exact = evidence.episodes();
    let pattern = evidence.pattern_episodes();
    let mut block = String::from("[Episode Precedents (inspect-only, non-receipt)]\n");
    if let Some(ep) = &exact {
        let chosen = ep.sequence.as_ref().unwrap_or(&ep.cue);
        let _ = write!(
            block,
            "- [exact] matched_steps={}, episodes={}, conflicts={}, unfinished={}",
            chosen.matched_steps,
            chosen.episodes(),
            chosen.conflicts.len(),
            chosen.unfinished.len()
        );
        if let Some(maj) = chosen.majority() {
            let _ = write!(
                block,
                "\n- Majority ({}/{}): {}",
                maj.witnesses.len(),
                chosen.episodes(),
                maj.content
            );
        } else {
            block.push_str("\n- No exact majority");
        }
        for branch in chosen.branches.iter().take(4) {
            if chosen
                .majority()
                .is_some_and(|m| m.content == branch.content)
            {
                continue;
            }
            let _ = write!(
                block,
                "\n- Branch ({}/{}): {}",
                branch.witnesses.len(),
                chosen.episodes(),
                branch.content
            );
        }
        if chosen.branches.len() > 4 {
            block.push_str("\n- Additional exact branches omitted. See the full comparison.");
        }
    }
    if let Some(pat) = &pattern {
        let chosen = pat.sequence.as_ref().unwrap_or(&pat.cue);
        if let Some(ep) = &exact {
            let bytes = ep.sequence.as_ref().unwrap_or(&ep.cue);
            block.push_str("\n- These histories can overlap. Do not add their votes.\n");
            if bytes.matched_steps != chosen.matched_steps {
                block.push_str("- The two comparisons cover different observation windows.\n");
            } else if let (Some(a), Some(b)) = (bytes.majority(), chosen.majority()) {
                if crate::normalize_template(a.content).template != b.template {
                    block.push_str("- Exact and template majorities disagree.\n");
                }
            }
        }
        let _ = write!(
            block,
            "- [template] matched_steps={}, episodes={}, conflicts={}, unfinished={}",
            chosen.matched_steps,
            chosen.episodes(),
            chosen.conflicts.len(),
            chosen.unfinished.len()
        );
        if let Some(maj) = chosen.majority() {
            let _ = write!(
                block,
                "\n- Majority ({}/{}, exact={}): {}",
                maj.witnesses.len(),
                chosen.episodes(),
                maj.exact_votes,
                maj.sample_content
            );
            if let Some(w) = maj.witnesses.iter().find(|w| !w.variations.is_empty()) {
                let diffs: Vec<String> = w
                    .variations
                    .iter()
                    .flat_map(|v| {
                        v.parameter_diffs.iter().map(move |(observed, prior)| {
                            format!(
                                "step {} prior \"{prior}\" -> observed \"{observed}\"",
                                v.step + 1
                            )
                        })
                    })
                    .collect();
                if !diffs.is_empty() {
                    let _ = write!(block, " [diffs: {}]", diffs.join("; "));
                }
            }
        } else {
            block.push_str("\n- No template majority");
        }
        for branch in chosen.branches.iter().take(4) {
            if chosen
                .majority()
                .is_some_and(|m| m.template == branch.template)
            {
                continue;
            }
            let _ = write!(
                block,
                "\n- Branch ({}/{}, exact={}): {}",
                branch.witnesses.len(),
                chosen.episodes(),
                branch.exact_votes,
                branch.sample_content
            );
        }
        if chosen.branches.len() > 4 {
            block.push_str("\n- Additional template branches omitted. See the full comparison.");
        }
    }
    if exact.is_some() || pattern.is_some() {
        sections.push(block);
    }

    if let Some(gap) = handoff_gap {
        let majority = exact.as_ref().and_then(|ep| {
            let chosen = ep.sequence.as_ref().unwrap_or(&ep.cue);
            Some((chosen.matched_steps, chosen.majority()?.content))
        });
        sections.push(handoff::position(evidence, gap, majority));
    }

    if let Some(routine) = evidence.verified_routine.as_deref() {
        use crate::ReplayLocation;
        let mut block = String::from("[Prior routine evidence (inspect-only, non-receipt)]");
        if let Some(tentative) = routine.current_position() {
            let _ = write!(
                block,
                "\nTentative topic match at {:?}. Consecutive misses {}.",
                tentative.matched_step.key, tentative.consecutive_misses
            );
        }
        let (steps, skipped) = routine.window();
        let _ = write!(block, "\nChecking the last {steps} stream inputs in order, allowing up to {skipped} missing historical records.");
        match routine.replay_location() {
            Some(ReplayLocation::Unique(end)) => {
                let _ = write!(block, "\nOne exact ending at {:?}.", end.last().key);
                if let Some(next) = end.following().first() {
                    let _ = write!(block, " Record {:?} followed. Outcome unknown.", next.key);
                } else {
                    block.push_str(" No later record in that run.");
                }
            }
            Some(ReplayLocation::Ambiguous([a, b])) => {
                let _ = write!(
                    block,
                    "\nMultiple exact endings include {:?} and {:?}. No unique position.",
                    a.last().key,
                    b.last().key
                );
            }
            None => block.push_str("\nNo exact position established for this window."),
        }
        sections.push(block);
    }

    if evidence.verified_workflow.is_some() {
        let mut block = String::from("[Recorded workflow actions (inspect-only, non-receipt)]");
        if let Some(past) = evidence.workflow() {
            let latest = past.config.basis == crate::WorkflowBasis::LatestAction
                && past.observed_actions > 0;
            if latest {
                let _ = write!(block,
                    "\n{} earlier runs shared the latest of {} observed actions. Counting the first occurrence in each run. Earlier actions may differ.",
                    past.episodes, past.observed_actions);
            } else {
                let _ = write!(
                    block,
                    "\n{} earlier runs shared {} observed actions from the start.",
                    past.episodes, past.matched_actions
                );
            }
            let _ = write!(
                block,
                " {} had no next action. Outcomes unknown.",
                past.unfinished.len()
            );
            if past.unfinished_projection.is_some() {
                block.push_str(
                    "\nRanked with a projection of earlier observations. Counts are unadjusted.",
                );
            }
            if past.counts_only {
                block.push_str("\nNo observation overlap. Showing counts only.");
            }
            // Escape untrusted names and keys and disclose any alternatives
            // omitted here. The full comparison retains every witness.
            for branch in past.branches.iter().take(4) {
                let _ = write!(
                    block,
                    "\n- {:?} followed in {}/{} runs. Example record {:?}.",
                    branch.action,
                    branch.witnesses.len(),
                    past.episodes,
                    branch.witnesses[0].next.memory.key,
                );
                if let Some(projected) = branch.projection {
                    let _ = write!(
                        block,
                        " Direct share {:.4}, signed projection {projected:.4}, rank score {:.4}.",
                        branch.weight, branch.ranking_score
                    );
                }
                if latest {
                    let witness = branch.witnesses[0];
                    let _ = write!(
                        block,
                        " The last {} actions matched ({} recorded, {} observed).",
                        witness.shared_actions, witness.recorded_actions, past.observed_actions
                    );
                }
            }
            if past.branches.len() > 4 {
                let _ = write!(
                    block,
                    "\n{} more alternatives in the full comparison.",
                    past.branches.len() - 4
                );
            }
            if let (Some(gap), Some(history)) = (handoff_gap, &evidence.history) {
                if let Some(subset) = history.with_cues(|_, steps| past.replay(steps, gap)) {
                    handoff::workflow(&mut block, &subset);
                }
            }
        } else {
            block.push_str("\nNo matching observed run.");
        }
        sections.push(block);
    }

    // 5. Associative connections & co-use companions (inspect-only).
    if !evidence.turn.connections.is_empty() || !evidence.turn.used_together.is_empty() {
        let mut block = String::from("[Associative Connections (inspect-only, non-receipt)]\n");
        let mut first = true;
        for conn in &evidence.turn.connections {
            if !first {
                block.push('\n');
            }
            first = false;
            let _ = write!(
                block,
                "- [connection] `{}` (cues={}): {}",
                conn.memory.key,
                conn.via.len(),
                conn.memory.content
            );
        }
        for comp in &evidence.turn.used_together {
            if !first {
                block.push('\n');
            }
            first = false;
            let _ = write!(
                block,
                "- [used-together] `{}` (turns={}): {}",
                comp.memory.key, comp.turns, comp.memory.content
            );
        }
        sections.push(block);
    }

    // 6. Graph facts (inspect-only).
    if let Some(graph) = &evidence.graph {
        if !graph.triples.is_empty() {
            let names: HashMap<_, _> = graph
                .neighborhood
                .entities
                .iter()
                .map(|e| (e.id, e.canonical.as_str()))
                .collect();
            let mut block = String::from("[Graph Facts (inspect-only, non-receipt)]\n");
            for (idx, t) in graph.triples.iter().enumerate() {
                if idx > 0 {
                    block.push('\n');
                }
                let from = names.get(&t.from).copied().unwrap_or("?");
                let to = names.get(&t.to).copied().unwrap_or("?");
                let _ = write!(
                    block,
                    "- {} --{}--> {} (conf={:.2})",
                    from, t.predicate, to, t.confidence
                );
                if let Some(Some(source)) = graph.triple_sources.get(idx) {
                    let _ = write!(block, " via {:?}", source);
                }
            }
            sections.push(block);
        }
    }

    // 7. Harmony per-layer attribution (when with_harmony ran).
    if let Some(tel) = &evidence.harmony_telemetry {
        if tel.rescued_count > 0
            || tel.constellation_candidates > 0
            || tel.spectral_target_active
            || tel.situation_candidates > 0
            || tel.exchange_candidates > 0
            || evidence.harmony.iter().any(|m| {
                m.reply_witness.is_some()
                    || m.acr_witness.as_ref().is_some_and(|w| w.via_key.is_some())
            })
        {
            let mut block = String::from("[Harmony Layer Attribution (inspect-only)]\n");
            let dims = if tel.spectral_target_dims.is_empty() {
                "none".to_string()
            } else {
                tel.spectral_target_dims.join(", ")
            };
            let _ = write!(
                block,
                "- Target cognitive dims: [{dims}]; rescued={} (spectrogram={}, constellation={}, acr={}, concept={}); ledger_vetoed={}",
                tel.rescued_count,
                tel.rescued_by_spectrogram,
                tel.rescued_by_constellation,
                tel.rescued_by_acr,
                tel.rescued_by_concept,
                tel.ledger_vetoed
            );
            for m in evidence
                .harmony
                .iter()
                .filter(|m| {
                    m.reply_witness.is_some()
                        || m.acr_witness.as_ref().is_some_and(|w| w.via_key.is_some())
                })
                .take(6)
            {
                if let Some(path) = &m.reply_witness {
                    let _ = write!(
                        block,
                        "\n- Reply {:?} follows question {:?}",
                        m.key, path.question_key
                    );
                    if let Some(via) = &path.via_key {
                        let _ = write!(block, " through {:?}", via);
                    }
                }
                if let Some((path, via)) = m
                    .acr_witness
                    .as_ref()
                    .and_then(|p| p.via_key.as_ref().map(|k| (p, k)))
                {
                    let _ = write!(
                        block,
                        "\n- Bridge from {:?} through {:?} to {:?}",
                        path.seed_key, via, m.key
                    );
                }
            }
            for trace in &evidence.harmony {
                if let Some(source) = &trace.exchange_witness {
                    let _ = write!(
                        block,
                        "\n- User record {:?}, exchange contribution {:.4}.",
                        source.key, trace.exchange_score
                    );
                    if let Some(similarity) = &source.similarity {
                        let _ = write!(block, " User cosine {:.4}.", similarity.prompt);
                        if let Some(reply) = &similarity.reply_key {
                            let _ = write!(
                                block,
                                " Assistant reply {:?} cosine {:.4}.",
                                reply, similarity.reply
                            );
                        }
                    }
                    if !source.details.is_empty() {
                        let _ = write!(
                            block,
                            " Detail multiplier {:.4}.",
                            source.detail_multiplier()
                        );
                        for detail in &source.details {
                            let _ = write!(
                                block,
                                " Reply {:?} echoed user stem {:?}.",
                                detail.reply_key, detail.stem
                            );
                        }
                    }
                    if let Some(clar) = &source.clarification {
                        let _ = write!(
                            block,
                            " Clarification link from question {:?} via {:?} (cues {:?}, novel {}, +{:.4}).",
                            clar.question_key,
                            clar.clarification_key,
                            clar.matched_cues,
                            clar.novel_stems,
                            clar.contribution,
                        );
                        if let Some(confirm) = &clar.confirmation_key {
                            let _ = write!(block, " Confirmed by reply {:?}.", confirm);
                        }
                    }
                    if let Some(fu) = &source.followup {
                        let _ = write!(
                            block,
                            " Post-tool follow-up link from {:?} via tool {:?} (+{:.4}).",
                            fu.followup_key, fu.tool_key, fu.contribution
                        );
                    }
                    if let Some(bm25) = &source.bm25 {
                        let _ = write!(
                            block,
                            " Fielded exchange BM25F {:.4} (share {:.2}).",
                            bm25.score, bm25.share
                        );
                        for cue in &bm25.cues {
                            if !cue.reply_keys.is_empty() {
                                let _ = write!(
                                    block,
                                    " BM25F stem {:?} via replies {:?}.",
                                    cue.stem, cue.reply_keys
                                );
                            }
                        }
                    }
                    for cue in &source.cues {
                        if cue.from_operation {
                            let _ =
                                write!(block, " Selected operation supplied stem {:?}.", cue.stem);
                        }
                        if let Some(reply) = &cue.reply_key {
                            let _ =
                                write!(block, " Reply {:?} matched stem {:?}.", reply, cue.stem);
                        }
                    }
                }
                if let Some(prior) = trace.situation {
                    let basis = match prior.basis {
                        crate::SituationBasis::Exact => "exact",
                        crate::SituationBasis::Template => "template",
                    };
                    let _ = write!(
                        block,
                        "\n- {} situation for {} ({} sessions used, {} ignored, +{:.3} before packing)",
                        basis, trace.key, prior.used_sessions, prior.ignored_sessions, prior.contribution
                    );
                    if prior.disputed_elsewhere > 0 {
                        let _ = write!(
                            block,
                            "; rejected in {} sessions under other observations",
                            prior.disputed_elsewhere
                        );
                    }
                    if prior.disputed_here > 0 {
                        let _ = write!(
                            block,
                            "; rejected here in {} sessions before the latest use",
                            prior.disputed_here
                        );
                    }
                }
            }
            for m in evidence
                .harmony
                .iter()
                .filter(|m| !m.rescued_by.is_empty())
                .take(6)
            {
                let layers: Vec<&str> = m
                    .rescued_by
                    .iter()
                    .map(|l| match l {
                        crate::HarmonyLayer::Lexical => "lexical",
                        crate::HarmonyLayer::Spectrogram => "spectrogram",
                        crate::HarmonyLayer::Constellation => "constellation",
                        crate::HarmonyLayer::AcrBridge => "acr",
                        crate::HarmonyLayer::ConceptBridge => "concept",
                        crate::HarmonyLayer::Exchange => "exchange",
                        crate::HarmonyLayer::Ambient => "ambient",
                        crate::HarmonyLayer::Situation => "situation",
                    })
                    .collect();
                let _ = write!(
                    block,
                    "\n- Rescued `{}` (rank {} <- {:?}) via [{}]",
                    m.key,
                    m.final_rank + 1,
                    m.lexical_rank.map(|r| r + 1),
                    layers.join(", ")
                );
            }
            sections.push(block);
        }
    }

    // 8. Cross-domain structural analogies (inspect-only, non-receipt).
    if !evidence.analogies.is_empty() {
        let mut block = String::from("[Structural Analogies (inspect-only, non-receipt)]\n");
        for (idx, a) in evidence.analogies.iter().enumerate() {
            if idx > 0 {
                block.push('\n');
            }
            let _ = write!(
                block,
                "- `{}` ({}, sim={:.2}): {}",
                a.memory.key,
                a.action_type.as_str(),
                a.similarity,
                a.memory.content
            );
        }
        sections.push(block);
    }

    sections.join("\n\n")
}

/// The counts of one window say nothing about a run that met the source
/// there and reported its failure later. Say so where the counts are read.
fn write_withheld(block: &mut String, evidence: &EvidenceTurn, key: &str) {
    let found = evidence.harmony.iter().find(|trace| trace.key == key);
    if let Some(kept) = found.and_then(|trace| trace.withheld.as_ref()) {
        let _ = write!(
            block,
            "; earlier uses not counted: rejected by {} sessions that may have met it here, {} elsewhere",
            kept.rejected_here, kept.rejected_elsewhere
        );
        if kept.kept_in_view {
            block.push_str("; delivered in the last place because only one run rejected it here since its latest use");
        }
    }
}
