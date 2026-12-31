"""Run the same frozen panel using two test-only Core builds. Defaults to no network."""

import argparse
import concurrent.futures as cf
import datetime
import hashlib
import json
import os
import random
import subprocess
from pathlib import Path

os.umask(0o077)
parser = argparse.ArgumentParser()
parser.add_argument("--allow-paid", action="store_true")
parser.add_argument("--jobs", type=int, default=8)
parser.add_argument("--root", type=Path, default=Path("build/grain"))
parser.add_argument("--only", nargs="*")
parser.add_argument("--structured", action="store_true")
parser.add_argument("--repeat", type=int, choices=[1, 2, 3])
args = parser.parse_args()
p = args.root.resolve()
mode = "paid" if args.allow_paid else "dry"
out = p / mode
out.mkdir(exist_ok=True)
if not __debug__:
    raise SystemExit("Input checks require Python assertions")


def digest(f):
    return hashlib.sha256(f.read_bytes()).hexdigest()


panel = {c.name: digest(c) for c in sorted((p / "cases").iterdir())}
if (out / "panel.json").exists():
    assert panel == json.loads((out / "panel.json").read_text())
else:
    (out / "panel.json").write_text(json.dumps(panel, indent=2))
if args.allow_paid:
    assert json.loads((p / "dry/panel.json").read_text()) == panel


def run(key):
    name, rep, order = key
    if args.allow_paid and args.structured and name[0] not in "cers":
        return
    if args.allow_paid and (
        args.only and name not in args.only or args.repeat and rep != args.repeat
    ):
        return
    data = []
    for arm in order:
        result = out / f"{name}.{rep}.{arm}.json"
        if not result.exists():
            if result.with_suffix(".partial").exists():
                raise RuntimeError(
                    f"Incomplete paid task, review usage before resuming: {result.name}"
                )
            env = dict(
                os.environ,
                LOPPI_CASE=str(p / f"cases/{name}.json"),
                LOPPI_RESULT=str(result),
            )
            env.pop("LOPPI_REAL_UNDERSTANDING_EFFORT", None)
            env.pop("LOPPI_REAL_UNDERSTANDING_ALLOW", None)
            if args.allow_paid:
                env["LOPPI_REAL_UNDERSTANDING_ALLOW"] = "1"
                if name != "verify":
                    env["LOPPI_EXPECTED_HASH"] = json.loads(
                        (p / "dry" / f"{name}.1.{arm}.json").read_text()
                    )["windows"][0]["hash"]
            ret = subprocess.run(
                [str(p / f"core-{arm}"), "paired_replay", "--ignored", "--nocapture"],
                env=env,
                capture_output=True,
                check=False,
            )
            if ret.returncode or not result.exists():
                (out / (result.name + ".error")).write_bytes(ret.stderr + ret.stdout)
                raise RuntimeError(result.name)
        obj = json.loads(result.read_text())
        if name != "verify" and args.allow_paid:
            dry = json.loads((p / "dry" / f"{name}.1.{arm}.json").read_text())
            assert dry["windows"][0]["hash"] == obj["windows"][0]["hash"], result.name
        data.append(obj)
        if args.allow_paid:
            a = obj["windows"][-1]
            print(
                datetime.datetime.now().isoformat(timespec="seconds"),
                result.stem,
                a["ok"],
                round(a["us"] / 1000000, 2),
                len(obj["usage"]),
                flush=True,
            )
            if any(
                x.get("code") in ["provider_http_401", "provider_http_402"]
                for x in a.get("attempts", [])
            ):
                raise RuntimeError("blocked")
    if name != "verify":
        assert data[0]["windows"][0]["hash"] == data[1]["windows"][0]["hash"], name
    elif not all(o["windows"][0]["ok"] for o in data):
        raise RuntimeError("verification failed")


seed = random.Random(261231)
schedule = []
for rep in range(1, 4):
    section = []
    for prefix in "cersw":
        names = [f"{prefix}{i:02}" for i in range(1, 25)]
        seed.shuffle(names)
        section.extend(
            (name, rep, "AG" if i < 12 else "GA") for i, name in enumerate(names)
        )
    seed.shuffle(section)
    schedule.append(section)
chains = [(f"chainc{i:02}", 1, "GA" if i % 2 else "AG") for i in range(1, 13)]
controls = [("x01", 1, "AG"), ("x02", 1, "GA")]
if args.allow_paid:
    for name, rep, _ in schedule[0] + chains + controls:
        a, g = [
            json.loads((p / "dry" / f"{name}.1.{arm}.json").read_text()) for arm in "AG"
        ]
        assert a["windows"][0]["hash"] == g["windows"][0]["hash"]
    run(("verify", 1, "AG"))
errors = []
with cf.ThreadPoolExecutor(args.jobs) as pool:
    jobs = (
        chains + controls + [job for section in schedule for job in section]
        if args.allow_paid
        else schedule[0] + chains + controls
    )
    futures = {pool.submit(run, k): k for k in jobs}
    for f in cf.as_completed(futures):
        if f.exception():
            print("ERROR", futures[f], f.exception(), flush=True)
            errors.append(futures[f])
            if args.allow_paid:
                for pending in futures:
                    pending.cancel()
                raise f.exception()
print("completed", mode, "errors", len(errors), flush=True)
if errors:
    raise SystemExit(1)
