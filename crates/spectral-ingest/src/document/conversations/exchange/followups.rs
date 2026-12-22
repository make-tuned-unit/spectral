//! Opt-in single-hop backward post-tool follow-up link
//! (`u_prev -> [replies ending in Tool] -> u_follow`) inside one visible,
//! uninterrupted episode.
//!
//! When an initiating user exchange (`u_prev`) terminates on a `Tool` output
//! without a prose assistant summary, and the immediately following user turn
//! (`u_follow`) explicitly acknowledges that tool output and asks for a
//! summary or continuation (e.g. `"Thanks! Can you summarize the findings..."`),
//! `u_follow`'s assistant summary often matches a later query while the user's
//! original parameters sit in `u_prev`. When enabled, `u_prev` inherits bounded
//! support from `u_follow` with an explicit inspect-only witness. Neither
//! `u_follow` nor the intervening `Tool` record earns delivery receipts or
//! outcome credit through this link.

use super::super::EvidenceSelection;
use super::clarifications::{FLAG_CORRECTION, FLAG_REFUSAL, FLAG_RETRACTION, FLAG_TOOL_FOLLOWUP};
use super::{details, ConversationIndex, Layout, Reply, NONE};

/// Bounded fraction of `u_follow`'s score inherited by `u_prev` when `u_prev`
/// had zero independent match of its own.
const BASE_INHERIT_SHARE: f64 = 0.98;
/// Additional bounded fraction of `u_prev`'s own positive score when `u_prev`
/// also independently matched, capped at `MAX_INHERIT_CAP * score(u_follow)`.
const OWN_SUPPORT_BONUS: f64 = 0.10;
const MAX_INHERIT_CAP: f64 = 1.02;

/// Explicit provenance for an opt-in backward post-tool follow-up link
/// (`u_prev -> [replies ending in Tool] -> u_follow`). All referenced keys are
/// inspect-only dependencies and never receive delivery receipts or outcome
/// credit through this link.
#[derive(Debug, Clone, PartialEq)]
pub struct FollowUpWitness {
    /// Immediately following user turn (`u_follow`) acknowledging the prior
    /// tool output and requesting a summary or continuation.
    pub followup_key: String,
    /// Final visible `Tool` reply immediately preceding `u_follow` inside
    /// `u_prev`'s uninterrupted exchange.
    pub tool_key: String,
    /// Positive score lift inherited from `u_follow` before detail refinement.
    pub contribution: f64,
}

#[derive(Clone, Copy)]
struct Link {
    u_prev: u32,
    tool: u32,
    u_follow: u32,
}

pub(super) struct MatchLift {
    pub(super) tool: u32,
    pub(super) u_follow: u32,
    pub(super) contribution: f64,
}

/// Lazy, zero-text list of structurally eligible `(u_prev, tool, u_follow)`
/// triples in the clean layout. Built only on first opt-in follow-up query.
pub(super) struct Table {
    links: Vec<Link>,
}

impl Table {
    pub(super) fn get<'a>(idx: &ConversationIndex, layout: &'a Layout) -> &'a Self {
        layout.followups.get_or_init(|| Self::build(idx, layout))
    }

    fn build(idx: &ConversationIndex, layout: &Layout) -> Self {
        let mut links = Vec::new();
        for conv in &idx.convs {
            if conv.id.is_none() || conv.slots.len() < 3 {
                continue;
            }
            for pos in 2..conv.slots.len() {
                let u_follow = conv.slots[pos];
                let tool = conv.slots[pos - 1];
                let s_follow = &idx.slots[u_follow as usize];
                let s_tool = &idx.slots[tool as usize];
                if s_follow.role != Some(EvidenceSelection::UserMessages)
                    || !s_follow.follows
                    || (s_follow.dialogue_flags & FLAG_TOOL_FOLLOWUP) == 0
                    || (s_follow.dialogue_flags
                        & (FLAG_REFUSAL | FLAG_RETRACTION | FLAG_CORRECTION))
                        != 0
                {
                    continue;
                }
                if s_tool.reply_label != Some(Reply::Tool) {
                    continue;
                }
                let u_prev = layout.source[tool as usize];
                if u_prev == NONE || layout.source[u_follow as usize] != u_follow {
                    continue;
                }
                let s_prev = &idx.slots[u_prev as usize];
                // Only reject an explicitly retracted initiating request.
                // Ordinary uncertainty in a request (e.g. "I'm not sure if...")
                // is often the reason the user invoked the tool.
                if (s_prev.dialogue_flags & FLAG_RETRACTION) != 0 {
                    continue;
                }
                links.push(Link {
                    u_prev,
                    tool,
                    u_follow,
                });
            }
        }
        Self { links }
    }

    pub(super) fn apply(
        &self,
        clean: &Layout,
        restricted: Option<&Layout>,
        details: Option<&details::View<'_>>,
        scores: &mut [f64],
        active: &mut Vec<usize>,
    ) -> Vec<Option<MatchLift>> {
        if self.links.is_empty() {
            return Vec::new();
        }
        let layout = restricted.unwrap_or(clean);
        // Snapshot pre-lift scores so follow-ups remain strictly single-hop.
        let mut lifts: Vec<Option<MatchLift>> = (0..scores.len()).map(|_| None).collect();
        let mut updates: Vec<(usize, u32, u32, f64)> = Vec::new();
        let mut detail_scratch = details::Scratch::new();
        for &link in &self.links {
            let p = link.u_prev as usize;
            let t = link.tool as usize;
            let f = link.u_follow as usize;
            let sf = scores[f];
            if sf <= 0.0 {
                continue;
            }
            if restricted.is_some()
                && (layout.source[p] != link.u_prev
                    || layout.source[t] != link.u_prev
                    || layout.source[f] != link.u_follow)
            {
                continue;
            }
            let sp = scores[p];
            // Compare in post-detail score space when echoed details are enabled
            // so a follow-up summary's detail multiplier neither suppresses a
            // short initiating prompt nor lets a verbose prompt leap above it.
            let (mf, mp) = match details {
                Some(view) => (
                    view.multiplier_for(f, &mut detail_scratch),
                    view.multiplier_for(p, &mut detail_scratch),
                ),
                None => (1.0, 1.0),
            };
            let final_f = sf * mf;
            let final_p = sp * mp;
            let target_final = if final_p > 0.0 {
                (BASE_INHERIT_SHARE * final_f + OWN_SUPPORT_BONUS * final_p)
                    .min(MAX_INHERIT_CAP * final_f)
            } else {
                BASE_INHERIT_SHARE * final_f
            };
            if target_final > final_p {
                let target_pre = target_final / mp;
                if target_pre > sp {
                    updates.push((p, link.tool, link.u_follow, target_pre - sp));
                }
            }
        }
        for (p, tool, u_follow, delta) in updates {
            let new_target = scores[p] + delta;
            let better = lifts[p]
                .as_ref()
                .is_none_or(|prev| delta > prev.contribution);
            if better {
                if scores[p] == 0.0 {
                    active.push(p);
                }
                // Replace rather than sum if multiple links ever targeted p.
                let prev_c = lifts[p].as_ref().map_or(0.0, |l| l.contribution);
                let base_p = scores[p] - prev_c;
                let contrib = (new_target - prev_c) - base_p;
                if contrib > 0.0 {
                    scores[p] = base_p + contrib;
                    lifts[p] = Some(MatchLift {
                        tool,
                        u_follow,
                        contribution: contrib,
                    });
                }
            }
        }
        lifts
    }

    pub(super) fn witness(&self, idx: &ConversationIndex, lift: &MatchLift) -> FollowUpWitness {
        FollowUpWitness {
            followup_key: idx.slots[lift.u_follow as usize].key.to_string(),
            tool_key: idx.slots[lift.tool as usize].key.to_string(),
            contribution: lift.contribution,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::{ConversationIndex, ConversationQuery, ConversationRow};
    use chrono::DateTime;
    use spectral_core::visibility::Visibility;
    use std::collections::HashSet;

    fn row<'a>(key: &'a str, sec: i64, text: &'a str) -> ConversationRow<'a> {
        ConversationRow {
            key,
            text,
            conversation: Some("ep"),
            at: DateTime::from_timestamp(sec, 0),
        }
    }

    #[test]
    fn post_tool_followup_recovers_initiating_prompt_and_matches_redacted_rebuild() {
        let specs = [
            (
                "u0",
                1,
                "User: Calculate the carbon footprint of traveling 250 km by rail.",
            ),
            (
                "a1",
                2,
                "Assistant: Calculating your transit footprint now.",
            ),
            ("t2", 3, "Tool: {\"carbon_footprint_kg_co2\": 12.5}"),
            (
                "u3",
                4,
                "User: Thanks! Can you summarize the findings and tell me the total emission?",
            ),
            (
                "a4",
                5,
                "Assistant: Summary of your trip emission: 12.5 kg CO2 for the rail leg.",
            ),
            ("u5", 6, "User: Unrelated greeting."),
        ];
        let build_rows = |mask: u8| {
            specs
                .iter()
                .enumerate()
                .map(|(bit, &(k, sec, txt))| {
                    let body = if (mask & (1 << bit)) == 0 {
                        txt
                    } else {
                        "[redacted]"
                    };
                    row(k, sec, body)
                })
                .collect::<Vec<_>>()
        };

        let idx = ConversationIndex::build_scoped(build_rows(0), Visibility::Public).unwrap();
        let plain = idx
            .exchange_pool(
                &ConversationQuery::new("summarize findings total emission"),
                6,
                6000,
                0,
                &HashSet::new(),
            )
            .unwrap();
        assert!(plain.iter().all(|h| h.followup.is_none()));
        assert!(!plain.iter().any(|h| h.key == "u0"));

        let q = ConversationQuery::new("summarize findings total emission").with_tool_followups();
        let q_det = ConversationQuery::new("summarize findings total emission")
            .with_echoed_details()
            .with_tool_followups();
        let got = idx.exchange_pool(&q, 6, 6000, 0, &HashSet::new()).unwrap();
        let u0 = got
            .iter()
            .find(|h| h.key == "u0")
            .expect("u0 recovered via follow-up");
        let w = u0.followup.as_ref().expect("followup witness");
        assert_eq!(w.followup_key, "u3");
        assert_eq!(w.tool_key, "t2");
        assert!(w.contribution > 0.0);
        let rkeys: HashSet<&str> = u0.reply_keys().collect();
        assert!(rkeys.contains("u3") && rkeys.contains("t2"));

        // Exhaustive 64-mask veto-redaction parity against independent rebuild
        // both without and with echoed details enabled.
        for mask in 0u8..(1 << specs.len()) {
            let blocked: HashSet<String> = specs
                .iter()
                .enumerate()
                .filter(|(bit, _)| (mask & (1 << bit)) != 0)
                .map(|(_, &(k, _, _))| k.to_string())
                .collect();
            let fresh =
                ConversationIndex::build_scoped(build_rows(mask), Visibility::Public).unwrap();
            assert_eq!(
                idx.exchange_pool(&q, 6, 6000, 0, &blocked).unwrap(),
                fresh
                    .exchange_pool(&q, 6, 6000, 0, &HashSet::new())
                    .unwrap(),
                "follow-up redaction mismatch for mask {mask:#08b}"
            );
            assert_eq!(
                idx.exchange_pool(&q_det, 6, 6000, 0, &blocked).unwrap(),
                fresh
                    .exchange_pool(&q_det, 6, 6000, 0, &HashSet::new())
                    .unwrap(),
                "follow-up+details redaction mismatch for mask {mask:#08b}"
            );
        }
    }

    #[test]
    fn post_tool_followup_allows_uncertain_request_and_blocks_retracted_request() {
        let uncertain =
            ConversationIndex::build_scoped(
                vec![
                row(
                    "u0",
                    1,
                    "User: I'm not sure if video1.mp4 contains sign language. Could you check?",
                ),
                row("t1", 2, "Tool: {\"video\": \"video1.mp4\", \"contains_IS\": true}"),
                row(
                    "u2",
                    3,
                    "User: Thank you! Which videos contain sign language and can you summarize?",
                ),
                row(
                    "a3",
                    4,
                    "Assistant: Summary: video1.mp4 contains sign language.",
                ),
            ],
                Visibility::Public,
            )
            .unwrap();
        let q = ConversationQuery::new("summary sign language")
            .with_echoed_details()
            .with_tool_followups();
        let got = uncertain
            .exchange_pool(&q, 6, 6000, 0, &HashSet::new())
            .unwrap();
        assert!(
            got.iter().any(|h| h.key == "u0" && h.followup.is_some()),
            "uncertain initiating request should still link via post-tool follow-up: {got:?}"
        );

        let retracted = ConversationIndex::build_scoped(
            vec![
                row("u0", 1, "User: Nevermind, cancel that earlier video check."),
                row("t1", 2, "Tool: {\"status\": \"cancelled\"}"),
                row("u2", 3, "User: Thanks! Can you summarize the findings?"),
                row("a3", 4, "Assistant: Summary of findings: cancelled."),
            ],
            Visibility::Public,
        )
        .unwrap();
        let got_ret = retracted
            .exchange_pool(
                &ConversationQuery::new("summarize findings").with_tool_followups(),
                6,
                6000,
                0,
                &HashSet::new(),
            )
            .unwrap();
        assert!(
            got_ret.iter().all(|h| h.followup.is_none()),
            "retracted initiating request must not link: {got_ret:?}"
        );
    }

    #[test]
    fn post_tool_followup_abstains_without_tool_or_on_refusal_or_non_followup() {
        let cases = [
            (
                "no_tool_ended_with_assistant",
                vec![
                    row("u0", 1, "User: Plan trip 250 km."),
                    row("a1", 2, "Assistant: Done planning."),
                    row("u2", 3, "User: Thanks! Can you summarize the findings?"),
                    row("a3", 4, "Assistant: Summary of findings."),
                ],
            ),
            (
                "refusal_in_followup",
                vec![
                    row("u0", 1, "User: Plan trip 250 km."),
                    row("t1", 2, "Tool: {\"ok\": true}"),
                    row(
                        "u2",
                        3,
                        "User: Thanks, actually disregard that and cancel it.",
                    ),
                    row("a3", 4, "Assistant: Cancelled findings."),
                ],
            ),
            (
                "fresh_unrelated_question",
                vec![
                    row("u0", 1, "User: Plan trip 250 km."),
                    row("t1", 2, "Tool: {\"ok\": true}"),
                    row("u2", 3, "User: What is the weather in Paris?"),
                    row("a3", 4, "Assistant: Sunny in Paris."),
                ],
            ),
        ];
        for (name, rows) in cases {
            let idx = ConversationIndex::build_scoped(rows, Visibility::Public).unwrap();
            let q = ConversationQuery::new("summarize findings cancelled weather paris")
                .with_tool_followups();
            let got = idx.exchange_pool(&q, 6, 6000, 0, &HashSet::new()).unwrap();
            assert!(
                got.iter().all(|h| h.followup.is_none()),
                "case {name} falsely linked: {got:?}"
            );
        }
    }
}
