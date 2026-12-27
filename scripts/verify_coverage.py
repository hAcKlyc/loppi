"""R14 offline acceptance, never reads a product database.

Run with an explicit JSON evidence file, or --synthetic-hours 8/72 to try it.
Use UTC integer millisecond pairs [start, end). A separate test clock supplies
plan.enabled (after first enablement), requested (latest intent, excluding
manual pauses), schedule (expanded local windows, including DST), awake and
per-source switch intervals. Full-window lists mean continuously allowed.
Hardware, permission, disk and process failures do not shorten these lists.
Evidence contains only intervals. 'ingested' includes confirmed silence,
'verified_before_cleanup' is independent evidence recorded before deletion.
'journal' is pending import. 'playable' describes retained, verified media.
Each injected fault must name its source and be declared before its start.
Input schema is illustrated by synthetic(). Results do not modify health_7d.
"""
import argparse
import json
import sys
from pathlib import Path

SOURCES = ("microphone", "system")


def pair(span):
    if (not isinstance(span, (list, tuple)) or len(span) != 2
            or any(type(x) is not int for x in span) or span[0] >= span[1]):
        raise ValueError("expected a nonempty [start_ms, end_ms) integer interval")
    return tuple(span)


def union(spans):
    merged = []
    for a, b in sorted(map(pair, spans)):
        if merged and a <= merged[-1][1]:
            merged[-1] = merged[-1][0], max(merged[-1][1], b)
        else:
            merged.append((a, b))
    return merged


def intersect(left, right):
    out = []
    i = j = 0
    while i < len(left) and j < len(right):
        a, b = left[i]
        c, d = right[j]
        if max(a, c) < min(b, d):
            out.append((max(a, c), min(b, d)))
        if b <= d:
            i += 1
        else:
            j += 1
    return out


def subtract(left, right):
    out, j = [], 0
    for a, b in left:
        while j < len(right) and right[j][1] <= a:
            j += 1
        while j < len(right) and right[j][0] < b:
            c, d = right[j]
            if a < c:
                out.append((a, c))
            a = max(d, a)
            if a >= b:
                break
            j += 1
        if a < b:
            out.append((a, b))
    return out


def duration(spans):
    return sum(b - a for a, b in spans)


def longest(spans):
    return max((b - a for a, b in spans), default=0)


def summarize(expected, confirmed, gaps, journal, playable, meetings):
    known = subtract(intersect(expected, gaps), confirmed)
    lost = subtract(expected, confirmed)
    unknown = subtract(lost, known)
    if union(known + unknown + confirmed) != expected or (
        duration(known) + duration(unknown) + duration(confirmed) != duration(expected)
    ):
        raise ValueError("inconsistent partition")
    intervals = dict(expected=expected, confirmed=confirmed, known_gap=known, unknown=unknown)
    eligible = [m for m in meetings if intersect(expected, [m])]
    affected = sum(longest(intersect(lost, [m])) > 10_000 for m in eligible)
    total = duration(expected)
    success = duration(confirmed)
    return {
        "intervals_ms": intervals,
        "seconds": {key: duration(value) / 1000 for key, value in intervals.items()},
        "coverage": success / total if total else None,
        "pending_journal_seconds": duration(intersect(journal, lost)) / 1000,
        "playable_seconds": duration(intersect(playable, confirmed)) / 1000,
        "longest_gap_ms": longest(known),
        "longest_unknown_ms": longest(unknown),
        "longest_unconfirmed_ms": longest(lost),
        "meetings": len(eligible),
        "meetings_over_10s": affected,
        "meeting_fraction_over_10s": affected / len(eligible) if eligible else None,
        "coverage_gate": (success * 1000 >= total * 999 and longest(lost) <= 10_000
                          and not unknown) if total else None,
    }


def report(data):
    window = pair(data["window_ms"])
    reasons = []
    if data.get("diagnostics_truncated") is not False:
        reasons.append("diagnostics_truncated_or_unverified")
    if data.get("plan_complete") is not True:
        reasons.append("missing_plan_evidence")
    if data.get("evidence_complete") is not True:
        reasons.append("incomplete_export")
    plan = data.get("plan", {})
    evidence = data.get("evidence", {})
    meetings = [pair(m) for m in data["meetings"]]
    if not all(k in plan for k in ("enabled", "requested", "schedule", "awake", *SOURCES)):
        # Missing clock data is not evidence of an empty schedule.
        return {"status": "unverified", "reasons": reasons + ["missing_plan_intervals"]}
    base = [window]
    for key in ("enabled", "requested", "schedule", "awake"):
        base = intersect(base, union(plan[key]))
    faults = {source: [] for source in SOURCES}
    recoveries = []
    for item in data["injections"]:
        source = item["source"]
        start, end = pair(item["interval_ms"])
        if source not in (*SOURCES, "both"):
            raise ValueError("invalid source")
        declared = item.get("declared_ms")
        if type(declared) is not int or declared > start:
            reasons.append("retrospective_injection")
            continue
        for s in SOURCES if source == "both" else (source,):
            faults[s].append((start, end))
    full, normal = {}, {}
    for source in SOURCES:
        expected = intersect(base, union(plan[source]))
        e = evidence.get(source, {})
        if not all(k in e for k in ("ingested", "gaps", "playable", "journal", "verified_before_cleanup")):
            reasons.append("missing_evidence_" + source)
        verified = union(e.get("ingested", []) + e.get("verified_before_cleanup", []))
        confirmed = intersect(expected, verified)
        gaps = union(e.get("gaps", []))
        journal = union(e.get("journal", []))
        playable = union(e.get("playable", []))
        full[source] = (expected, confirmed, gaps, journal, playable)
        clean = subtract(expected, union(faults[source]))
        normal[source] = (clean, intersect(clean, confirmed), gaps, journal, playable)
        for start, end in faults[source]:
            if not intersect(expected, [(start, end)]):
                continue
            # Keep the full recovery tail even if a later fault overlaps it.
            resumed = next((max(a, end) for a, b in confirmed if b > end), None)
            recoveries.append({"source": source, "interval_ms": (start, end),
                               "first_confirmed_after_ms": resumed,
                               "delay_ms": None if resumed is None else resumed - end})
    result = {"window_ms": window, "reasons": reasons, "recovery": recoveries,
              "synthetic": data.get("synthetic", False),
              "diagnostics_truncated": data.get("diagnostics_truncated")}
    for name, sample in (("full", full), ("normal", normal)):
        a, b = [sample[s] for s in SOURCES]
        # A confirmed gap on either side proves simultaneous coverage failed.
        # Journaled time for both requires evidence on both sides.
        sample["both"] = (intersect(a[0], b[0]), intersect(a[1], b[1]),
                          union(a[2] + b[2]),
                          intersect(union(a[1] + a[3]), union(b[1] + b[3])),
                          intersect(a[4], b[4]))
        result[name] = {s: summarize(*args, meetings) for s, args in sample.items()}
    gates = [v["coverage_gate"] for v in result["normal"].values()]
    result["status"] = ("unverified" if reasons else "fail" if False in gates else
                        "pass" if True in gates else "not_applicable")
    return result


def synthetic(hours):
    window = [0, hours * 3_600_000]
    return {
        "synthetic": True, "window_ms": window, "plan_complete": True,
        "evidence_complete": True, "diagnostics_truncated": False,
        "plan": {key: [window] for key in ("enabled", "requested", "schedule", "awake", *SOURCES)},
        "evidence": {s: {"ingested": [window], "playable": [window],
                         "verified_before_cleanup": [], "journal": [], "gaps": []}
                     for s in SOURCES},
        "meetings": [[0, min(window[1], 3 * 3_600_000)]], "injections": [],
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--input", type=Path)
    mode.add_argument("--synthetic-hours", type=int, choices=(8, 72))
    args = parser.parse_args()
    try:
        sample = (json.loads(args.input.read_text(encoding="utf-8"))
                  if args.input else synthetic(args.synthetic_hours))
        result = report(sample)
    except (KeyError, TypeError, ValueError, OSError) as error:
        parser.error(f"invalid evidence ({type(error).__name__})")
    print(json.dumps(result, ensure_ascii=False, indent=2))
    sys.exit(1 if result["status"] in ("fail", "unverified") else 0)
