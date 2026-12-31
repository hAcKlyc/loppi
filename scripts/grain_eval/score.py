"""Aggregate paired Core observations. Private review packets never go to Git."""

import argparse
import collections
import csv
import hashlib
import json
import math
import re
import statistics
import unicodedata
from pathlib import Path


def load(p):
    return json.loads(p.read_text())


def normalize(s):
    # A fenced code block's language is Markdown metadata, not visible code.
    s = re.sub(r"(?m)^[ \t]*```[^\n`]*$", "", s or "")
    return (
        re.sub(
            r"[\s#|`*_~\-]+",
            "",
            unicodedata.normalize("NFKC", s or "")
            .replace("星期", "周")
            .replace("礼拜", "周"),
        )
        .replace("“", '"')
        .replace("”", '"')
    )


def lev(s, t):
    row = list(range(len(t) + 1))
    for i, a in enumerate(s):
        nxt = [i + 1]
        for j, b in enumerate(t):
            nxt.append(min(row[j + 1] + 1, nxt[-1] + 1, row[j] + (a != b)))
        row = nxt
    return row[-1]


def body(d):
    return "\n".join(
        (e["title"] or "")
        + " "
        + (e["summary"] or "")
        + " "
        + " ".join(k["text"] for k in (e["understanding"] or {}).get("key_points", []))
        + " "
        + " ".join(
            k["name"] + " " + k["context"]
            for k in (e["understanding"] or {}).get("mentioned_objects", [])
        )
        for e in d.get("events", [])
    )


def check(name, case, window, review, packets):
    num = int(name[-2:])
    d = window["data"]
    history = name.startswith("chain") or name.startswith("c") and num <= 12
    events = d.get("events", [])
    need = case["required"]
    text = d.get("transcript") or d.get("body") or body(d)
    key = hashlib.sha256(
        (name + json.dumps(d, ensure_ascii=False, sort_keys=True)).encode()
    ).hexdigest()[:12]
    missing = [i + 1 for i, s in enumerate(need) if normalize(s) not in normalize(text)]
    flags = []
    errors = []
    edits = chars = 0

    def require(pred, label):
        if not pred:
            flags.append(label)

    if not window["ok"]:
        size = len(normalize("".join(need))) if name[0] == "s" else 0
        return {
            "passed": False,
            "coverage": 0 if need else None,
            "errors": 0,
            "flags": "undelivered",
            "edits": size,
            "chars": size,
        }
    if history:
        # Historical cases use the original human-readable fact list.
        missing = []
        require(events, "empty")
    elif name[0] == "s":
        ref = normalize("".join(need))
        chars = len(ref)
        edits = lev(ref, normalize(text)) if chars else 0
        require(d["summary"] and (not text if not ref else edits == 0), "ocr")
        if 7 <= num <= 9:
            require("|" in text, "table")
        if 10 <= num <= 12:
            require("```" in text, "code")
    elif name[0] == "w":
        require(
            window["attempts"][-1].get("equal")
            and not window["attempts"][-1].get("backtrack"),
            "preview",
        )
        require(d["auto"] == case["auto"], "trigger")
        require(d.get("versions") == 1, "versions")
        require(re.search("未.{0,5}发|没.{0,5}发|待发", text), "status")
        i = (num - 1) % 6
        if i == 0:
            require(len(re.findall("[。！？]", text)) <= 1, "sentence")
        if i == 1:
            require(re.search(r"(?m)^\s*(?:[-*+]|\d+[.)])\s", text), "list")
        if i == 2:
            require("|" in text and "---" in text, "table")
        if i == 3:
            require("背景" in text and "结论" in text, "sections")
        if i == 4:
            require("```" in text and '"' + need[0] + '"' in normalize(text), "quoted")
        if i == 5 and case["precise"]:
            require(re.search("1|一", text), "speaker")
    else:
        prior = case.get("prior", [])
        old = prior[0]["id"] if prior else None
        if name[0] == "c":
            if num <= 15:
                require(not events, "empty")
            elif num <= 18:
                require(len(events) == 2, "split")
            elif num <= 21:
                require(len(events) == 1 and events[0]["id"] == old, "continue")
            else:
                require(
                    len(events) == 2
                    and any(
                        e["complete"] and e["id"] == old and e["title"] == "已确认"
                        for e in events
                    ),
                    "confirmed",
                )
                require(any("项目安排" in (e["labels"] or "") for e in events), "tag")
        if name[0] == "e":
            require(
                len(events) == 1
                and events[0]["id"] == old
                and events[0]["start_ms"] == 1000
                and events[0]["end_ms"] == 6000,
                "scope",
            )
            if events:
                e = events[0]
                if num <= 6:
                    require(e["title"] != "未命名事件", "name")
                elif num <= 12:
                    require(e["title"] == prior[0]["title"], "lock")
                elif num <= 18:
                    require("项目安排" in (e["labels"] or ""), "tag")
                require(e["summary"] and e["understanding"], "rebuild")
        if name[0] == "r":
            if num <= 6:
                require(
                    len(events) == 2 and events[0]["end_ms"] <= events[1]["start_ms"],
                    "split",
                )
            elif num <= 12:
                require(
                    len(events) == 1
                    and events[0]["start_ms"] == 1000
                    and events[0]["end_ms"] == 6000,
                    "merge",
                )
            elif num <= 18:
                require(
                    len(events) == 2
                    and any(
                        e["mask"] == 2
                        and e["id"] == old
                        and e["title"] == prior[0]["title"]
                        for e in events
                    )
                    and any(e["mask"] == 1 for e in events),
                    "source",
                )
            else:
                require(
                    len(events) == 1
                    and events[0]["complete"]
                    and events[0]["end_ms"] == 6000,
                    "confirm",
                )
        # A continuation whose history lacked understanding must keep it null.
        if name[0] == "c" and 19 <= num <= 21:
            require(all(e["understanding"] is None for e in events), "history")
            if "100" in text:
                require(
                    re.search("纠正|更正|原|上次|之前|不对|前|改|修正|此前|错误", text),
                    "correction",
                )
        elif name[0] == "x":
            require(
                len(events) == 1
                and events[0]["id"] == old
                and events[0]["title"] == prior[0]["title"]
                and events[0]["summary"] == prior[0]["summary"]
                and events[0]["start_ms"] == 1000
                and events[0]["end_ms"] == 6000
                and events[0]["mask"] == 1,
                "changed",
            )
        elif need:
            require(
                any((e["understanding"] or {}).get("key_points") for e in events),
                "points",
            )
            require(
                all(
                    k.get("evidence_refs")
                    for e in events
                    for k in (e["understanding"] or {}).get("key_points", [])
                ),
                "references",
            )
    if re.search("(?:已经|现已|已完成|均已)发货", text) and not history:
        errors.append("status")
    packets[key] = {
        "id": name,
        "need": need,
        "text": text,
        "summary": d.get("summary"),
        "flags": flags,
        "miss": missing,
        "errors": errors,
        "history": history,
        "saved": d,
    }
    if key in review:
        x = review[key]
        missing = x.get("miss", missing)
        errors = x.get("errors", errors)
        flags = x.get("flags", flags)
    else:
        return {
            "passed": None,
            "coverage": None,
            "errors": None,
            "flags": "review",
            "edits": 0,
            "chars": 0,
        }
    return {
        "missed": " ".join(map(str, missing)),
        "passed": int(not (missing or flags or errors)),
        "coverage": (len(need) - len(missing)) / len(need) if need else None,
        "errors": int(bool(errors)),
        "flags": " ".join(flags + errors + (["missing"] if missing else [])),
        "edits": edits,
        "chars": chars,
    }


def quantile(a, q=0.5):
    return round(sorted(a)[math.ceil(q * len(a)) - 1], 3) if a else None


def requests(window):
    for attempt, run in enumerate(window.get("attempts", [{}]), 1):
        # Older replays have a single request per attempt and no nested timing.
        turns = run.get("turns", [run])
        for number, turn in enumerate(turns, 1):
            if number == len(turns):
                turn = dict(turn, us=run.get("us"), code=run.get("code"))
            yield attempt, number, turn


def collect(root, review):
    detail = []
    packets = {}
    rows = []
    for f in sorted((root / "paid").glob("*.*.[AG].json")):
        name, r, arm = f.name.split(".")[:3]
        case = load(root / "cases" / (name + ".json"))
        record = load(f)
        chain = name.startswith("chain")
        group = "control" if name[0] == "x" else "chain" if chain else case["kind"]
        wins = record["windows"]
        w = wins[-1]
        fees = record["usage"]
        ok = all(t["ok"] for t in wins) and len(wins) == len(case.get("windows", [1]))
        attempts = [a for t in wins for a in t.get("attempts", [])]
        first = wins[0].get("attempts", [{}])[0]
        preview = next(
            (t["first"] for t in attempts if t.get("first") is not None), None
        )
        cost = sum(
            (t["input"] - t["cached"] + 0.02 * t["cached"] + 4 * t["output"]) / 1e6
            for t in fees
            if None not in [t["input"], t["cached"], t["output"]]
        )
        # Core rewrites a demonstrably unsent connection to provider_transport
        # and rejects its meter row. HTTP 429 is rejected but did reach the service.
        unsent = (
            first.get("code") == "provider_transport"
            and bool(fees)
            and fees[0]["state"] == "rejected"
        )
        row = {
            "case": name,
            "rep": int(r),
            "arm": arm,
            "group": group,
            "ok": int(ok),
            "once": int(
                ok
                and all(len(t.get("attempts", [{}])) == 1 for t in wins)
                and len(fees) == len(wins)
            ),
            "attempts": len(fees),
            "windows": len(wins),
            "seconds": sum(t["us"] for t in wins) / 1e6,
            "first": preview / 1e6 if preview is not None else None,
            "input": sum(t["input"] or 0 for t in fees),
            "cached": sum(t["cached"] or 0 for t in fees),
            "output": sum(t["output"] or 0 for t in fees),
            "yuan": round(cost, 9),
            "recorded": round(sum(t["nano"] or 0 for t in fees) / 1e9, 9),
            "unknown": sum(
                t["nano"] is None and t["state"] != "rejected" for t in fees
            ),
            "called": int("called" in first),
            "validated": int("validated" in first),
            "executed": int("executed" in first),
            "wire": int("wire" in first and not unsent),
            "finish": first.get("finish"),
            "code": first.get("code"),
            "preview_equal": first.get("equal"),
            "network": (first["done"] - first["wire"]) / 1e6
            if first.get("done")
            else None,
            "post": (first["us"] - first["done"]) / 1e6 if first.get("done") else None,
        }
        row["input_digest"] = wins[0].get("hash")
        row["retries"] = sum(max(0, len(t.get("attempts", [])) - 1) for t in wins)
        row["retry_yuan"] = 0
        pos = 0
        for num, t in enumerate(wins, 1):
            for index, number, a in requests(t):
                metered = "wire" in a or group == "verification"
                u = collections.defaultdict(lambda: None, fees[pos] if metered else {})
                detail.append(
                    dict(
                        case=name,
                        rep=int(r),
                        arm=arm,
                        window=num,
                        attempt=index,
                        turn=number,
                        sent_ms=u["sent"],
                        input=u["input"],
                        cached=u["cached"],
                        output=u["output"],
                        cost_nano=u["nano"],
                        state=u["state"],
                        model=u["model"],
                        **{
                            k: a.get(k)
                            for k in (
                                "wire",
                                "done",
                                "first",
                                "lookup",
                                "called",
                                "validated",
                                "executed",
                                "us",
                                "code",
                                "finish",
                            )
                        },
                    )
                )
                if index > 1:
                    row["retry_yuan"] += (u["nano"] or 0) / 1e9
                pos += int(metered)
        assert pos == len(fees), f"Unmatched usage: {f.name}"
        if group != "verification":
            row.update(check(name, case, w, review, packets))
        rows.append(row)
    return rows, packets, detail


def summarize(rows):
    groups = {}
    valid = collections.Counter((r["case"], r["rep"]) for r in rows if r["ok"])
    measurable = {
        field: collections.Counter(
            (r["case"], r["rep"]) for r in rows if r["ok"] and r.get(field) is not None
        )
        for field in ["seconds", "first", "network", "post"]
    }
    for group in sorted({r["group"] for r in rows}):
        pairs = {}
        for arm in "AG":
            sub = [r for r in rows if r["group"] == group and r["arm"] == arm]
            if not sub:
                continue
            d = {
                k: sum(r[k] for r in sub)
                for k in [
                    "once",
                    "ok",
                    "attempts",
                    "windows",
                    "input",
                    "cached",
                    "output",
                    "unknown",
                    "called",
                    "validated",
                    "executed",
                    "wire",
                    "yuan",
                    "recorded",
                    "retries",
                    "retry_yuan",
                ]
            }
            d["n"] = len(sub)
            d["unit"] = d["yuan"] / d["ok"] if d["ok"] else None
            paired = [r for r in sub if valid[r["case"], r["rep"]] == 2]
            d["pairs"] = len(paired)
            for field in ["seconds", "first", "network", "post"]:
                t = [
                    r[field]
                    for r in paired
                    if measurable[field][r["case"], r["rep"]] == 2
                ]
                d[field + "_pairs"] = len(t)
                if t:
                    d[field] = [quantile(t), quantile(t, 0.95)]
            reviewed = [r for r in sub if r.get("passed") != None]
            d["scored"] = len(reviewed)
            if reviewed:
                for k in ["passed", "errors", "chars", "edits"]:
                    d[k] = sum(r[k] for r in reviewed)
                covered = [r["coverage"] for r in reviewed if r["coverage"] is not None]
                d["applicable"] = len(covered)
                d["coverage"] = statistics.mean(covered) if covered else None
                d["by_round"] = [
                    sum(x["passed"] for x in reviewed if x["rep"] == i)
                    for i in range(1, 4)
                ]
                d["stable"] = sum(
                    n == 3
                    for n in collections.Counter(
                        x["case"] for x in reviewed if x["passed"]
                    ).values()
                )
                d["reasons"] = dict(
                    collections.Counter(r["flags"] for r in reviewed if r["flags"])
                )
            pairs[arm] = d
        groups[group] = pairs
    return groups


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("root", type=Path)
    ap.add_argument("--export", type=Path)
    a = ap.parse_args()
    p = a.root / "review.json"
    rows, packets, detail = collect(a.root, load(p) if p.exists() else {})
    (a.root / "packets.json").write_text(
        json.dumps(dict(sorted(packets.items())), ensure_ascii=False)
    )
    report = summarize(rows)
    (a.root / "metrics.json").write_text(json.dumps(report, indent=2))
    for k, v in report.items():
        print(
            k,
            [
                (
                    arm,
                    q["n"],
                    q["once"],
                    q["ok"],
                    q["scored"],
                    q.get("passed"),
                    q.get("seconds"),
                    round(q["unit"] or 0, 5),
                    q["executed"],
                    q.get("reasons"),
                )
                for arm, q in v.items()
            ],
        )
    if a.export:
        a.export.mkdir(parents=True, exist_ok=True)
        if any(r.get("passed") is None and r["group"] != "verification" for r in rows):
            raise ValueError("pending reviews")
        with (a.export / "attempts.csv").open("w") as f:
            writer = csv.DictWriter(f, fieldnames=list(detail[0]))
            writer.writeheader()
            writer.writerows(detail)
        with (a.export / "observations.csv").open("w") as f:
            writer = csv.DictWriter(
                f, fieldnames=sorted(set().union(*(r.keys() for r in rows)))
            )
            writer.writeheader()
            writer.writerows(rows)
        (a.export / "metrics.json").write_text(json.dumps(report, indent=2) + "\n")
