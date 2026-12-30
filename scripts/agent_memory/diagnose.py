#!/usr/bin/env python3
"""Development-only stage-by-stage loss diagnostic for source retrieval.

Joins opaque stage traces with development labels exclusively in the scorer.
Refuses reserved test splits so evaluation data stays sealed.
"""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass
import hashlib
import json
from pathlib import Path
from statistics import fmean

from prepare import pack, read_lines
from score import check, merge, verify_files

MAX_MESSAGES = 6
MAX_BYTES = 6000


@dataclass(frozen=True)
class TurnInfo:
    key: str
    episode: str
    step: int
    role: str
    size: int
    digest: bytes


def load_history(path: Path):
    by_key: dict[str, TurnInfo] = {}
    by_episode: dict[str, list[TurnInfo]] = defaultdict(list)
    for row in read_lines(path):
        body = row["text"].encode("utf-8")
        info = TurnInfo(
            key=row["key"],
            episode=row["episode"],
            step=row["step"],
            role=row["role"],
            size=len(body) + 1,
            digest=hashlib.sha256(body).digest(),
        )
        check(info.key not in by_key, "duplicate history key")
        by_key[info.key] = info
        by_episode[info.episode].append(info)
    for rows in by_episode.values():
        rows.sort(key=lambda r: r.step)
    return by_key, by_episode


def best_rank(keys: list[str], rank_map: dict[str, int]) -> int | None:
    ranks = [rank_map[k] for k in keys if k in rank_map]
    return min(ranks) if ranks else None


def episode_role_span(ep_rows: list[TurnInfo], a_step: int, b_step: int) -> tuple[str, ...]:
    lo, hi = min(a_step, b_step), max(a_step, b_step)
    return tuple(r.role for r in ep_rows if lo <= r.step <= hi)


def prior_user_chain(ep_rows: list[TurnInfo], target_step: int):
    """Find the immediately preceding user turn before target_step in the same episode."""
    pos = None
    for idx, row in enumerate(ep_rows):
        if row.step == target_step:
            pos = idx
            break
    if pos is None:
        return None
    for j in range(pos - 1, -1, -1):
        if ep_rows[j].role == "user":
            span = tuple(ep_rows[k].role for k in range(j, pos + 1))
            return ep_rows[j].key, target_step - ep_rows[j].step, span
    return None


def classify_reference(
    ref: dict,
    trace: dict,
    deep: dict,
    by_key: dict[str, TurnInfo],
    by_episode: dict[str, list[TurnInfo]],
    use_minilm: bool,
    prefer_details: bool,
) -> dict:
    verb = list(ref["verbatim"])
    if not verb:
        return {
            "status": "missed",
            "first_loss": "missing_text",
            "same_episode_status": "none",
            "packed_rank": None,
            "fusion_rank": None,
            "direct_rank": None,
            "exchange_rank": None,
            "deep_direct_rank": None,
            "deep_exchange_rank": None,
            "aux_channels": [],
        }

    packed = trace["packed"]
    packed_rank = {k: i for i, k in enumerate(packed)}
    direct_keys = [row[0] for row in trace["direct"]]
    exchange_keys = [row[0] for row in trace["exchange"]]
    direct_rank = {k: i for i, k in enumerate(direct_keys)}
    exchange_rank = {k: i for i, k in enumerate(exchange_keys)}
    fusion_entries = trace["fusion"]
    fusion_rank = {row["key"]: i for i, row in enumerate(fusion_entries)}
    fusion_by_key = {row["key"]: row for row in fusion_entries}
    drop_reasons = defaultdict(set)
    for k, reason in trace.get("packing_drops", []):
        drop_reasons[k].add(reason)

    aux_channels = {
        "constellation": set(trace.get("constellation", [])),
        "acr": set(trace.get("acr", [])),
        "concept": set(trace.get("concept", [])),
        "qa_transfer": set(trace.get("qa_transfer", [])),
        "situation": set(trace.get("situation", [])),
    }

    suffix = "minilm" if use_minilm else "lexical"
    deep_direct = {k: i for i, k in enumerate(deep.get(f"direct_{suffix}", []))}
    ex_key = f"exchange_{'detail' if prefer_details else 'plain'}_{suffix}"
    deep_exchange = {k: i for i, k in enumerate(deep.get(ex_key, []))}

    p_rank = best_rank(verb, packed_rank)
    d_rank = best_rank(verb, direct_rank)
    e_rank = best_rank(verb, exchange_rank)
    f_rank = best_rank(verb, fusion_rank)
    dd_rank = best_rank(verb, deep_direct)
    de_rank = best_rank(verb, deep_exchange)

    nominated = set(fusion_rank.keys())
    in_aux = sorted(ch for ch, ks in aux_channels.items() if any(v in ks for v in verb))

    base = {
        "packed_rank": p_rank,
        "fusion_rank": f_rank,
        "direct_rank": d_rank,
        "exchange_rank": e_rank,
        "deep_direct_rank": dd_rank,
        "deep_exchange_rank": de_rank,
        "aux_channels": in_aux,
    }

    if p_rank is not None:
        return {"status": "recovered", "first_loss": "recovered", "same_episode_status": "recovered", **base}

    uverb = [v for v in verb if by_key[v].role == "user"]
    if not uverb:
        return {"status": "missed", "first_loss": "wrong_user", "same_episode_status": "wrong_user", **base}

    if all(by_key[v].size > MAX_BYTES for v in uverb):
        return {
            "status": "missed",
            "first_loss": "byte_limit_single",
            "same_episode_status": "byte_limit_single",
            **base,
        }

    # Check episode-level presence of OTHER turns across packed and nominated candidates.
    ep = ref["episode"]
    ep_rows = by_episode.get(ep, []) if ep is not None else []
    verb_set = set(verb)
    packed_in_ep = [k for k in packed if k not in verb_set and by_key[k].episode == ep] if ep is not None else []
    nom_in_ep = [k for k in fusion_rank if k not in verb_set and by_key[k].episode == ep] if ep is not None else []

    same_ep_detail = {}
    if packed_in_ep:
        same_ep_status = "same_episode_delivered"
        # Pick highest-ranked packed turn in this episode
        anchor = min(packed_in_ep, key=lambda k: packed_rank[k])
        target = min(uverb, key=lambda v: abs(by_key[v].step - by_key[anchor].step))
        diff = by_key[target].step - by_key[anchor].step
        same_ep_detail = {
            "anchor_key": anchor,
            "anchor_packed_rank": packed_rank[anchor],
            "target_key": target,
            "step_diff": diff,
            "role_span": list(episode_role_span(ep_rows, by_key[anchor].step, by_key[target].step)),
        }
    elif nom_in_ep:
        same_ep_status = "same_episode_nominated"
        anchor = min(nom_in_ep, key=lambda k: fusion_rank[k])
        target = min(uverb, key=lambda v: abs(by_key[v].step - by_key[anchor].step))
        diff = by_key[target].step - by_key[anchor].step
        same_ep_detail = {
            "anchor_key": anchor,
            "anchor_fusion_rank": fusion_rank[anchor],
            "target_key": target,
            "step_diff": diff,
            "role_span": list(episode_role_span(ep_rows, by_key[anchor].step, by_key[target].step)),
        }
    else:
        same_ep_status = "episode_unseen"

    # Also check immediate preceding user turn (potential clarification parent).
    prior_info = None
    target_first = min(uverb, key=lambda v: by_key[v].step)
    chain = prior_user_chain(ep_rows, by_key[target_first].step)
    if chain is not None:
        prev_key, gap, span = chain
        prior_info = {
            "prev_user_key": prev_key,
            "step_gap": gap,
            "role_span": list(span),
            "prev_packed_rank": packed_rank.get(prev_key),
            "prev_fusion_rank": fusion_rank.get(prev_key),
            "prev_exchange_rank": exchange_rank.get(prev_key),
            "prev_direct_rank": direct_rank.get(prev_key),
            "prev_deep_exchange_rank": deep_exchange.get(prev_key),
            "prev_deep_direct_rank": deep_direct.get(prev_key),
        }

    # Primary mutually-exclusive first-stage loss classification.
    if f_rank is None:
        # Never entered fusion candidate union (nominated).
        nom_digests = {by_key[k].digest for k in direct_keys} | {by_key[k].digest for k in exchange_keys}
        if any(by_key[v].digest in nom_digests for v in uverb):
            first_loss = "duplicate_in_nomination"
        elif dd_rank is not None or de_rank is not None:
            first_loss = "pool_cutoff_beyond_128"
        else:
            first_loss = "no_nomination"
    else:
        # Entered fusion candidate union; check why it did not survive packing.
        best_v = min((v for v in uverb if v in fusion_rank), key=lambda v: fusion_rank[v])
        reasons = drop_reasons.get(best_v, set())
        if "duplicate" in reasons:
            first_loss = "duplicate_in_packing"
        elif "byte_limit" in reasons or "oversized" in reasons:
            first_loss = "byte_limit_in_packing"
        elif f_rank < MAX_MESSAGES:
            first_loss = "lost_in_packing"
        elif (e_rank is not None and e_rank < MAX_MESSAGES) or (d_rank is not None and d_rank < MAX_MESSAGES):
            first_loss = "lost_in_fusion"
        else:
            first_loss = "ranking_error"

    entry = None
    if f_rank is not None:
        best_v = min((v for v in uverb if v in fusion_by_key), key=lambda v: fusion_rank[v])
        entry = fusion_by_key[best_v]

    return {
        "status": "missed",
        "first_loss": first_loss,
        "same_episode_status": same_ep_status,
        "same_episode_detail": same_ep_detail,
        "prior_user": prior_info,
        "fusion_entry": entry,
        **base,
    }


def diagnose(data: Path, trace_path: Path, method: str | None = None,
             compare: str | None = None, predictions: Path | None = None) -> dict:
    manifest, queries, gold = verify_files(data)
    check(manifest["split"] == "dev", "stage diagnostic is restricted to development splits")
    check(manifest["dataset"] in ("mem2act", "operations"), "unsupported dataset for stage diagnostic")
    by_key, by_episode = load_history(data / "inputs" / "history.jsonl")
    answers = merge([predictions], gold.keys())[0] if predictions is not None else None
    # Trace rows contain every switch combination. Retain just the plans
    # being compared and share each query's deep pools between them.
    traces = {}
    detail_probes = {}
    needed = set()
    selected = [method] if method else []
    if method and compare and compare != method:
        selected.append(compare)
    for row in read_lines(trace_path):
        key = row["key"]
        check(key not in traces, "duplicate query")
        check(key in gold, "trace keys do not match dataset")
        methods = row["methods"]
        if not traces and not method:
            selected = sorted(methods)
            check(compare is None or compare in methods, f"unknown compare method {compare}")
        for name in selected:
            check(name in methods, f"unknown method {name}")
            # Older replays encoded the choice only in the method name.
            # Aligned BM25F variants inherit user_clarifications(), including echoes.
            if "detail_probes" in row:
                detail = row["detail_probes"].get(name)
                check(type(detail) is bool, f"invalid detail probe for {name}")
            else:
                detail = "detail" in name or "_aligned_bm25f_" in name
            check(detail_probes.setdefault(name, detail) == detail, f"inconsistent probe for {name}")
            suffix = "minilm" if "_minilm_" in name else "lexical"
            needed.add(f"direct_{suffix}")
            needed.add(f"exchange_{'detail' if detail else 'plain'}_{suffix}")
            if answers is not None:
                check(name in answers[key] and methods[name]["packed"] == answers[key][name],
                      f"trace differs from delivered predictions for {name}")
        traces[key] = {"methods": {name: methods[name] for name in selected},
                       "deep": {k: v for k, v in row.get("deep", {}).items() if k in needed}}
    check(traces.keys() == gold.keys(), "trace keys do not match dataset")

    reports = {}
    per_method_qscore: dict[str, dict[str, float]] = {}

    for m in selected:
        use_minilm = "_minilm_" in m
        prefer_details = detail_probes[m]
        loss_counts = Counter()
        same_ep_counts = Counter()
        same_ep_by_loss = defaultdict(Counter)
        prior_span_counts = Counter()
        prior_uau_ranks = Counter()
        funnel = Counter()
        total_links = 0
        verifiable_links = 0
        no_link_questions = 0
        q_scores = {}
        missed_cases = []

        for qkey, label in gold.items():
            row = traces[qkey]
            mtrace = row["methods"][m]
            deep = row.get("deep", {})
            refs = label["references"]
            if not refs:
                no_link_questions += 1
                q_scores[qkey] = 0.0
                continue
            hits = 0
            for ri, ref in enumerate(refs):
                total_links += 1
                cls = classify_reference(
                    ref, mtrace, deep, by_key, by_episode, use_minilm, prefer_details
                )
                if ref["verbatim"]:
                    verifiable_links += 1
                if cls["status"] == "recovered":
                    hits += 1
                    funnel["packed@6"] += 1
                if cls["fusion_rank"] is not None:
                    funnel["nominated"] += 1
                    if cls["fusion_rank"] < 6:
                        funnel["fusion@6"] += 1
                    if cls["fusion_rank"] < 12:
                        funnel["fusion@12"] += 1
                    if cls["fusion_rank"] < 32:
                        funnel["fusion@32"] += 1
                if cls["direct_rank"] is not None:
                    funnel["direct@128"] += 1
                    if cls["direct_rank"] < 6:
                        funnel["direct@6"] += 1
                if cls["deep_direct_rank"] is not None:
                    funnel["direct@2000"] += 1
                if cls["exchange_rank"] is not None:
                    funnel["exchange@128"] += 1
                    if cls["exchange_rank"] < 6:
                        funnel["exchange@6"] += 1
                if cls["deep_exchange_rank"] is not None:
                    funnel["exchange@2000"] += 1

                if cls["status"] == "missed":
                    loss_counts[cls["first_loss"]] += 1
                    same_ep_counts[cls["same_episode_status"]] += 1
                    same_ep_by_loss[cls["first_loss"]][cls["same_episode_status"]] += 1
                    prior = cls.get("prior_user")
                    if prior is not None:
                        span_s = "->".join(prior["role_span"])
                        prior_span_counts[span_s] += 1
                        if prior["role_span"] == ["user", "assistant", "user"]:
                            if prior["prev_packed_rank"] is not None:
                                prior_uau_ranks["prev_in_packed@6"] += 1
                            elif prior["prev_exchange_rank"] is not None and prior["prev_exchange_rank"] < 6:
                                prior_uau_ranks["prev_in_exchange@6"] += 1
                            elif prior["prev_fusion_rank"] is not None:
                                prior_uau_ranks["prev_in_nominated"] += 1
                            elif prior["prev_deep_exchange_rank"] is not None:
                                prior_uau_ranks["prev_in_deep_exchange@2000"] += 1
                            else:
                                prior_uau_ranks["prev_unseen"] += 1
                    missed_cases.append({"query": qkey, "ref_index": ri, **cls})
            q_scores[qkey] = hits / len(refs)

        per_method_qscore[m] = q_scores
        reports[m] = {
            "macro_recall_at_6": fmean(q_scores.values()),
            "questions": len(gold),
            "no_link_questions": no_link_questions,
            "total_links": total_links,
            "verifiable_links": verifiable_links,
            "recovered_links": funnel["packed@6"],
            "missed_links": total_links - funnel["packed@6"],
            "funnel": dict(funnel),
            "first_loss": dict(loss_counts),
            "same_episode_status": dict(same_ep_counts),
            "same_episode_by_first_loss": {k: dict(v) for k, v in same_ep_by_loss.items()},
            "missed_prior_user_spans": dict(prior_span_counts.most_common(12)),
            "missed_uau_prev_user_rank": dict(prior_uau_ranks),
            "missed_cases": missed_cases,
        }

    result = {
        "dataset": manifest["dataset"],
        "split": manifest["split"],
        "cases": len(gold),
        "methods": reports,
    }

    if compare is not None and method is not None and compare != method:
        diffs = []
        for qkey, label in gold.items():
            a = per_method_qscore[method][qkey]
            b = per_method_qscore[compare][qkey]
            if a != b:
                refs_detail = []
                for ri, ref in enumerate(label["references"]):
                    ta = traces[qkey]["methods"][method]
                    tb = traces[qkey]["methods"][compare]
                    deep = traces[qkey].get("deep", {})
                    ca = classify_reference(ref, ta, deep, by_key, by_episode, "_minilm_" in method, "detail" in method)
                    cb = classify_reference(ref, tb, deep, by_key, by_episode, "_minilm_" in compare, "detail" in compare)
                    refs_detail.append({"ref_index": ri, method: ca, compare: cb})
                diffs.append({"query": qkey, method: a, compare: b, "delta": a - b, "references": refs_detail})
        result["paired_diff"] = {
            "primary": method,
            "compare": compare,
            "wins": sum(d["delta"] > 0 for d in diffs),
            "losses": sum(d["delta"] < 0 for d in diffs),
            "cases": diffs,
        }
    return result


def print_summary(rep: dict):
    print(f"Dataset: {rep['dataset']} ({rep['split']}), cases={rep['cases']}")
    for m, stats in rep["methods"].items():
        print(f"\n=== {m} ===")
        print(
            f"  macro_recall@6={stats['macro_recall_at_6']:.6f} "
            f"(recovered {stats['recovered_links']}/{stats['total_links']}, "
            f"verifiable={stats['verifiable_links']}, missed={stats['missed_links']})"
        )
        f = stats["funnel"]
        print(
            f"  Funnel: direct@6={f.get('direct@6',0)} direct@128={f.get('direct@128',0)} direct@2000={f.get('direct@2000',0)} | "
            f"exchange@6={f.get('exchange@6',0)} exchange@128={f.get('exchange@128',0)} exchange@2000={f.get('exchange@2000',0)} | "
            f"nominated={f.get('nominated',0)} fusion@6={f.get('fusion@6',0)} fusion@12={f.get('fusion@12',0)} packed@6={f.get('packed@6',0)}"
        )
        print("  First-stage loss:", pack(stats["first_loss"]))
        print("  Same-episode status (missed):", pack(stats["same_episode_status"]))
        print("  Same-episode by first-stage loss:", pack(stats["same_episode_by_first_loss"]))
        print("  Missed prior-user U->A->U parent rank:", pack(stats["missed_uau_prev_user_rank"]))
        print("  Top missed prior-user spans:", pack(stats["missed_prior_user_spans"]))
    if "paired_diff" in rep:
        pd = rep["paired_diff"]
        print(f"\n=== Paired diff: {pd['primary']} vs {pd['compare']} (wins={pd['wins']}, losses={pd['losses']}) ===")
        for c in pd["cases"]:
            print(f"  query={c['query'][:12]} delta={c['delta']:+.2f}")
            for rd in c["references"]:
                pa = rd[pd["primary"]]
                pb = rd[pd["compare"]]
                if pa["status"] != pb["status"]:
                    print(
                        f"    ref[{rd['ref_index']}]: "
                        f"{pd['primary']}={pa['first_loss']}(ex={pa['exchange_rank']},dir={pa['direct_rank']},fus={pa['fusion_rank']},pk={pa['packed_rank']}) vs "
                        f"{pd['compare']}={pb['first_loss']}(ex={pb['exchange_rank']},dir={pb['direct_rank']},fus={pb['fusion_rank']},pk={pb['packed_rank']})"
                    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("data", type=Path)
    parser.add_argument("trace", type=Path)
    parser.add_argument("--method", default=None)
    parser.add_argument("--compare", default=None)
    parser.add_argument("--predictions", type=Path, help="check selected deliveries against replay output")
    parser.add_argument("--output", type=Path, default=None)
    args = parser.parse_args()
    rep = diagnose(args.data, args.trace, method=args.method, compare=args.compare,
                   predictions=args.predictions)
    if args.output is not None:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        tmp = args.output.with_suffix(args.output.suffix + ".pending")
        tmp.write_text(json.dumps(rep, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        tmp.replace(args.output)
    print_summary(rep)


if __name__ == "__main__":
    main()
