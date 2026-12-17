#!/usr/bin/env python3
"""Compare conversation search with word and embedding baselines.

The engine reads only message text, session start times, questions, budgets
and the embedding baseline's vectors. Labels stay in this process. Run Python with -I because the
datasets are untrusted. See docs/CONVERSATION_SEARCH.md for the protocol.
"""
import argparse
import ast
import hashlib
import json
import math
import pathlib
import random
import re
import sqlite3
import subprocess
import tempfile
from datetime import datetime, timedelta

BUDGETS = [(40, 6000), (6, 6000), (40, 24000)]
CONVOMEM = ["user_evidence/1_evidence", "assistant_facts_evidence/1_evidence",
            "changing_evidence/2_evidence", "preference_evidence/1_evidence",
            "implicit_connection_evidence/1_evidence"]
QUESTIONS, FILLER = 6, 40
OURS = ["conversations", "conversations+embeddings"]
STOPWORDS = set("""a an the is are was were be been being am do does did have has had i me my
mine you your yours we our us he she it its they them their this that these those what which who
whom whose when where why how of in on at to for with by from as and or but if so than then not no
can could should would will shall may might must about into over after before again there here just
also any some""".split())


def stable(*parts):
    return hashlib.sha256("/".join(map(str, parts)).encode()).hexdigest()


def numbered_sessions(c):
    keys = [k for k in c if re.fullmatch(r"session_\d+", k) and isinstance(c[k], list)]
    return sorted(keys, key=lambda k: int(k.split("_")[1]))


def references(evidence, ids):
    """Read IDs, lists and ranges such as "D1:2; D1:5-D1:7". None if any is missing."""
    place = {d: i for i, d in enumerate(ids)}
    gold = set()
    for e in evidence:
        for part in filter(None, re.split(r"[;,.\s]+", re.sub(r"\s*-\s*", "-", str(e)))):
            ends = [place.get(d) for d in part.split("-")]
            if None in ends or len(ends) > 2 or ends[0] > ends[-1]:
                return None
            if ids[ends[0]].split(":")[0] != ids[ends[-1]].split(":")[0]:
                return None
            gold.update(range(ends[0], ends[-1] + 1))
    return sorted(gold) or None


def plain(text):
    return " " + " ".join(re.findall(r"\w+", text.lower())) + " "


def quoted(evidence, conversations):
    """The first message by that speaker equal to the quote, else containing it."""
    speaker, text = evidence["speaker"].lower(), evidence["text"]
    spots = [(a, b, m[1]) for a, c in enumerate(conversations)
             for b, m in enumerate(c) if m[0].lower() == speaker]
    for same in (lambda t: t == text,
                 lambda t: plain(text).strip() and plain(text) in plain(t)):
        for a, b, t in spots:
            if same(t):
                return a, b
    return None


def dialogue(name, conversation, qa, text, date_format, categories):
    """Keep a question only if every evidence reference names a message with text."""
    sessions, ids = [], []
    for key in numbered_sessions(conversation):
        turns = [t for t in conversation[key] if (t.get(text) or "").strip()]
        start = datetime.strptime(conversation[key + "_date_time"], date_format)
        sessions.append({"start": start.isoformat() + "Z",
                         "texts": [t["speaker"] + ": " + t[text].strip() for t in turns]})
        ids += [t["dia_id"] for t in turns]
    asked = [q for q in qa if q["category"] in categories]
    kept = []
    for q in asked:
        gold = references(q.get("evidence") or [], ids)
        if gold:
            kept.append({"question": q["question"], "gold": gold,
                         "kind": categories[q["category"]]})
    return {"name": name, "sessions": sessions, "questions": kept,
            "excluded": len(asked) - len(kept)}


def locomo(path):
    names = {1: "multi-hop", 2: "temporal", 4: "single-hop"}
    return [dialogue(str(i), s["conversation"], s["qa"], "text", "%I:%M %p on %d %B, %Y", names)
            for i, s in enumerate(json.loads(path.read_text()))]


def realtalk(path):
    names = {1: "category 1", 2: "category 2", 3: "category 3"}
    return [dialogue(f.stem, d, d["qa"], "clean_text", "%d.%m.%Y, %H:%M:%S", names)
            for f in sorted(path.glob("Chat_*.json")) for d in [json.loads(f.read_text())]]


def convomem(path):
    """One history per persona: its evidence conversations and unrelated ones."""
    out = []
    for filler in sorted((path / "filler").glob("*.json")):
        persona, pool, asked, excluded = filler.name, [], [], 0
        for group in CONVOMEM:
            items = json.loads((path / group / persona).read_text())["evidence_items"]
            order = sorted(range(len(items)), key=lambda i: stable(persona, group, i))
            for i in order[:QUESTIONS]:
                q, places, first = items[i], [], len(pool)
                turns = [[(m["speaker"], m["text"]) for m in c["messages"]]
                         for c in q["conversations"]]
                for e in q["message_evidences"]:
                    spot = quoted(e, turns)
                    places.append(spot and (first + spot[0], spot[1]))
                pool += turns
                if places and None not in places and all(m[1].strip() for c in turns for m in c):
                    asked.append((q["question"], places, group.split("_evidence")[0]))
                else:
                    excluded += 1
        items = json.loads(filler.read_text())["evidence_items"]
        order = sorted(range(len(items)), key=lambda i: stable(persona, "filler", i))
        for i in order[:FILLER]:
            pool += [[(m["speaker"], m["text"]) for m in c["messages"]]
                     for c in items[i]["conversations"]]
        order = sorted(range(len(pool)), key=lambda i: stable(persona, "order", i))
        sessions, place, total = [], {}, 0
        for day, i in enumerate(order):
            start = datetime(2024, 1, 1) + timedelta(days=day)
            sessions.append({"start": start.isoformat() + "Z",
                             "texts": [f"{s}: {t.strip()}" for s, t in pool[i]]})
            place.update({(i, b): total + b for b in range(len(pool[i]))})
            total += len(pool[i])
        questions = [{"question": q, "gold": sorted({place[p] for p in spots}), "kind": kind}
                     for q, spots, kind in asked]
        out.append({"name": persona, "sessions": sessions, "questions": questions,
                    "excluded": excluded})
    return out


def flat(ids):
    """BEAM gives message IDs as a list, or as lists under several names."""
    if isinstance(ids, dict):
        ids = list(ids.values())
    return [i for x in ids for i in flat(x)] if isinstance(ids, list) else [ids]


def unmarked(text):
    """Drop the plan number that BEAM's generator left after most user messages."""
    return re.sub(r"\s*->-> ?\d+(,(\d+|N/A))?|\s*->->[\s\w,.-]*$", "", text).strip()


def beam(path):
    """One history per chat. Questions without evidence IDs are excluded."""
    import pyarrow.parquet
    out = []
    for file in [path / "100K.parquet", path / "500K.parquet"]:
        for n, chat in enumerate(pyarrow.parquet.read_table(file).to_pylist()):
            sessions, place = [], {}
            for day, batch in enumerate(chat["chat"]):
                start = datetime(2024, 1, 1) + timedelta(days=day)
                texts = [m["role"].capitalize() + ": " + unmarked(m["content"]) for m in batch]
                place.update({m["id"]: len(place) + i for i, m in enumerate(batch)})
                sessions.append({"start": start.isoformat() + "Z", "texts": texts})
            questions, excluded = [], 0
            for kind, asked in sorted(ast.literal_eval(chat["probing_questions"]).items()):
                for q in asked if kind != "abstention" else []:
                    gold = {place.get(i) for i in flat(q.get("source_chat_ids") or [])}
                    if gold and None not in gold:
                        questions.append({"question": q["question"], "gold": sorted(gold),
                                          "kind": kind})
                    else:
                        excluded += 1
            out.append({"name": f"{file.stem}-{n}", "sessions": sessions,
                        "questions": questions, "excluded": excluded})
    return out


def pack(order, texts, messages, limit):
    selected, used = [], 0
    for i in dict.fromkeys(order):
        cost = len(texts[i].encode()) + 1
        if used + cost <= limit:
            selected.append(i)
            used += cost
            if len(selected) == messages:
                break
    return selected


def with_neighbors(order, owner):
    """Follow each hit with the messages before and after it."""
    for i in order:
        yield i
        for j in (i - 1, i + 1):
            if 0 <= j < len(owner) and owner[j] == owner[i]:
                yield j


def fused(*orders):
    """Reciprocal rank fusion with the usual constant of 60."""
    score = {}
    for order in orders:
        for rank, i in enumerate(order):
            score[i] = score.get(i, 0) + 1 / (61 + rank)
    return sorted(score, key=lambda i: (-score[i], i))


class Words:
    """SQLite FTS5 BM25 with Porter stemming. Any content word may match."""

    def __init__(self, texts):
        self.db = sqlite3.connect(":memory:")
        self.db.execute("CREATE VIRTUAL TABLE t USING fts5(x, tokenize='porter unicode61')")
        self.db.executemany("INSERT INTO t(rowid, x) VALUES(?, ?)", enumerate(texts))

    def rank(self, question):
        words = re.findall(r"\w+", question.lower().replace("_", " "))
        words = [w for w in words if w not in STOPWORDS] or words
        if not words:
            return []
        match = " OR ".join(f'"{w}"' for w in dict.fromkeys(words))
        return [r[0] for r in self.db.execute(
            "SELECT rowid FROM t WHERE t MATCH ? ORDER BY bm25(t), rowid", [match])]


class Embeddings:
    """all-MiniLM-L6-v2 through ONNX, the usual local embedding baseline."""

    def __init__(self, cache):
        import numpy
        from chromadb.utils.embedding_functions import ONNXMiniLM_L6_V2
        ONNXMiniLM_L6_V2.DOWNLOAD_PATH = cache / "model"
        self.np, self.cache = numpy, cache
        model = ONNXMiniLM_L6_V2(preferred_providers=["CPUExecutionProvider"])
        model(["download"])
        self.session, self.tokenizer = model.model, model.tokenizer
        self.tokenizer.enable_padding()

    def batch(self, texts):
        """Mean of the token vectors. Batching similar lengths changes only the speed."""
        np = self.np
        tokens = self.tokenizer.encode_batch(texts)
        ids = np.array([t.ids for t in tokens], dtype="int64")
        mask = np.array([t.attention_mask for t in tokens], dtype="int64")
        out = self.session.run(None, {"input_ids": ids, "attention_mask": mask,
                                      "token_type_ids": np.zeros_like(ids)})[0]
        v = (out * mask[..., None]).sum(1) / mask.sum(1, keepdims=True)
        return (v / np.linalg.norm(v, axis=1, keepdims=True)).astype("float32")

    def encode(self, texts):
        file = self.cache / (stable(*texts) + ".npy")
        if not file.exists():
            order = sorted(range(len(texts)), key=lambda i: len(texts[i]))
            rows = [None] * len(texts)
            for start in range(0, len(order), 64):
                part = order[start:start + 64]
                for i, v in zip(part, self.batch([texts[i] for i in part])):
                    rows[i] = v
            self.np.save(file, self.np.stack(rows))
        return self.np.load(file, allow_pickle=False)

    def rank(self, documents, questions):
        scores = self.encode(questions) @ self.encode(documents).T
        return [self.np.argsort(-s, kind="stable").tolist() for s in scores]


def replay(histories, binary, embeddings=None):
    """Ask the engine. With embeddings, it also gets the baseline's own vectors."""
    with tempfile.TemporaryDirectory() as folder:
        lines = []
        for i, h in enumerate(histories):
            asked = [q["question"] for q in h["questions"]]
            line = {"sessions": h["sessions"], "budgets": BUDGETS, "questions": asked}
            if embeddings:
                file = pathlib.Path(folder) / str(i)
                with file.open("wb") as out:
                    for texts in ([t for s in h["sessions"] for t in s["texts"]], asked):
                        embeddings.encode(texts).astype("<f4").tofile(out)
                line["vectors"] = str(file)
            lines.append(json.dumps(line))
        out = subprocess.run([binary], input="\n".join(lines) + "\n", text=True,
                             stdout=subprocess.PIPE, check=True).stdout.splitlines()
    if len(out) != len(histories):
        raise SystemExit("the reader did not answer every history")
    return [json.loads(line) for line in out]


def evaluate(histories, engine, embeddings):
    rows = []
    for h, e in zip(histories, engine):
        texts = [t for s in h["sessions"] for t in s["texts"]]
        owner = [i for i, s in enumerate(h["sessions"]) for _ in s["texts"]]
        asked = [q["question"] for q in h["questions"]]
        words, whole = Words(texts), Words(["\n".join(s["texts"]) for s in h["sessions"]])
        dense = embeddings.rank(texts, asked) if embeddings else [None] * len(asked)
        users = [i for i, t in enumerate(texts) if t.startswith("User: ")]
        for q, a, d in zip(h["questions"], e["answers"], dense):
            bm25 = words.rank(q["question"])
            arms = {"bm25": bm25, "bm25+neighbors": with_neighbors(bm25, owner)}
            if d is not None:
                both = fused(bm25, d)
                arms |= {"embeddings": d, "embeddings+neighbors": with_neighbors(d, owner),
                         "bm25+embeddings": both,
                         "bm25+embeddings+neighbors": with_neighbors(both, owner)}
                if users:
                    mine = set(users)
                    arms["bm25+embeddings, user only"] = [i for i in both if i in mine]
            arms = {name: list(order) for name, order in arms.items()}
            gold, found, possible = set(q["gold"]), {}, []
            smallest = sorted(gold, key=lambda i: len(texts[i].encode()))
            for b, budget in enumerate(BUDGETS):
                possible.append(len(pack(smallest, texts, *budget)))
                chosen = {n: pack(order, texts, *budget) for n, order in arms.items()}
                chosen |= {"dialogue": a["dialogue"][b], "conversations v1": a["first_rule"][b],
                           "conversations": a["selected"][b]}
                if a["with_vectors"]:
                    chosen["conversations+embeddings"] = a["with_vectors"][b]
                for name, picked in chosen.items():
                    cost = sum(len(texts[i].encode()) + 1 for i in picked)
                    if len(picked) > budget[0] or cost > budget[1]:
                        raise SystemExit(f"{name} exceeded its budget")
                    found.setdefault(name, []).append(len(gold & set(picked)))
            rows.append({"history": h["name"], "kind": q["kind"], "gold": len(gold),
                         "possible": possible,
                         "found": found, "ms": a["ms"],
                         "relevant": sorted({owner[g] for g in gold}),
                         "ranked": {"bm25": whole.rank(q["question"])[:10],
                                    "conversations": a["conversations"][:10]}})
    return rows


def interval(rows, left, right, level, draws=20000):
    """Resample whole histories, because their questions share messages."""
    clusters = {}
    for r in rows:
        c = clusters.setdefault(r["history"], [0, 0])
        c[0] += right(r) - left(r)
        c[1] += r["gold"]
    values, rng = list(clusters.values()), random.Random(421)
    rate = lambda v: 100 * sum(a for a, _ in v) / sum(b for _, b in v)
    means = sorted(rate(rng.choices(values, k=len(values))) for _ in range(draws))
    tail = (1 - level) / 2
    return {"difference": rate(values), "low": means[int(tail * draws)],
            "high": means[int((1 - tail) * draws) - 1],
            "histories_better": sum(a > 0 for a, _ in values),
            "histories_worse": sum(a < 0 for a, _ in values), "histories": len(values)}


def session_quality(rows, arm):
    hit1 = hit5 = gain = 0
    for r in rows:
        ranked, relevant = r["ranked"][arm], set(r["relevant"])
        hit1 += bool(relevant & set(ranked[:1]))
        hit5 += bool(relevant & set(ranked[:5]))
        ideal = sum(1 / math.log2(i + 2) for i in range(min(10, len(relevant))))
        gain += sum(1 / math.log2(i + 2) for i, s in enumerate(ranked) if s in relevant) / ideal
    return {"any@1": 100 * hit1 / len(rows), "any@5": 100 * hit5 / len(rows),
            "nDCG@10": 100 * gain / len(rows)}


def report(rows, histories, level):
    total = sum(r["gold"] for r in rows)
    arms = list(rows[0]["found"])
    out = {"histories": len(histories), "questions": len(rows), "evidence_messages": total,
           "messages": sum(len(s["texts"]) for h in histories for s in h["sessions"]),
           "excluded_questions": sum(h["excluded"] for h in histories), "budgets": {},
           "conversation_ranking": {a: session_quality(rows, a) for a in ("bm25", "conversations")}}
    for b, (messages, size) in enumerate(BUDGETS):
        rate = lambda rs, a: 100 * sum(r["found"][a][b] for r in rs) / sum(r["gold"] for r in rs)
        out["budgets"][f"{messages} messages, {size} bytes"] = {
            "possible": 100 * sum(r["possible"][b] for r in rows) / total,
            "recall": {a: rate(rows, a) for a in arms},
            "by_kind": {k: {a: rate([r for r in rows if r["kind"] == k], a) for a in arms}
                        for k in sorted({r["kind"] for r in rows})},
            "minus": {ours: {
                a: interval(rows, lambda r: r["found"][a][b],
                            lambda r: r["found"][ours][b], level)
                for a in arms if a != ours} for ours in OURS if ours in arms}}
    return out


def show(result, level):
    print(f"{result['questions']} questions, {result['evidence_messages']} evidence messages, "
          f"{result['messages']} messages in {result['histories']} histories, "
          f"{result['excluded_questions']} questions excluded")
    for name, b in result["budgets"].items():
        print(f"\n{name}: evidence found (%), at most {b['possible']:.2f}")
        for arm, value in b["recall"].items():
            print(f"  {arm:28}{value:7.2f}")
        for ours, others in b["minus"].items():
            print(f"  {ours} minus each, {level:.1%} interval")
            for arm, d in others.items():
                print(f"    {arm:28}{d['difference']:+6.2f} [{d['low']:+.2f}, {d['high']:+.2f}]"
                      f"  better in {d['histories_better']}, worse in {d['histories_worse']}")
    print("\nconversation ranking:", json.dumps(result["conversation_ranking"]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dataset", choices=["locomo", "realtalk", "convomem", "beam"])
    parser.add_argument("path", type=pathlib.Path)
    parser.add_argument("--binary", type=pathlib.Path, required=True)
    parser.add_argument("--embedding-cache", type=pathlib.Path)
    parser.add_argument("--level", type=float, default=0.995)
    parser.add_argument("--check", action="store_true", help="count inputs without scoring")
    parser.add_argument("--output", type=pathlib.Path)
    args = parser.parse_args()
    histories = globals()[args.dataset](args.path)
    if args.check:
        for h in histories:
            print(h["name"], len(h["sessions"]), "conversations",
                  sum(len(s["texts"]) for s in h["sessions"]), "messages",
                  len(h["questions"]), "questions", h["excluded"], "excluded")
        return
    embeddings = Embeddings(args.embedding_cache) if args.embedding_cache else None
    rows = evaluate(histories, replay(histories, args.binary.resolve(), embeddings), embeddings)
    result = report(rows, histories, args.level)
    show(result, args.level)
    if args.output:
        args.output.write_text(json.dumps({"summary": result, "rows": rows}) + "\n")


if __name__ == "__main__":
    main()
