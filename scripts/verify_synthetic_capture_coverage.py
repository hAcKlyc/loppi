#!/usr/bin/env python3
"""Predeclare a synthetic recording window and inspect raw database time ranges.

Run verify_synthetic_capture.py build first. Then pass a new evidence directory
name and optionally --seconds 600. Only the isolated, synthetic Core is used.
No gap, rounding correction or inferred coverage is added to input intervals.
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

import verify_synthetic_capture as fixture

SOURCES = fixture.SOURCES


def write_json(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + '\n')


def plan_window(data, out, seconds, version):
    anchors = {s: int((data / f'{s}.start').read_text()) for s in SOURCES}
    declared = fixture.now_ms()
    start = (declared // 5000 + 3) * 5000
    window = [start, start + seconds * 1000]
    plan = dict(
        window_ms=window, declared_ms=declared, fixture_sha256=version,
        source_anchors_ms=anchors, phrase_ms=5000,
        plan={key: [window] for key in ('enabled', 'requested', 'schedule', 'awake', *SOURCES)},
        meetings=[window], injections=[], synthetic=True,
        scenario='continuous synthetic dual input under warning, no exclusions',
    )
    write_json(out / 'coverage-plan.json', plan)
    fixture.emit(plan=window, declared_ms=declared)
    return plan


def observe(data, call, plan, out):
    start, end = plan['window_ms']
    ticks = []
    clock = time.monotonic_ns()
    with (out / 'coverage-clock.jsonl').open('w') as file:
        while fixture.now_ms() < end + 12000:
            t = fixture.now_ms()
            elapsed = (time.monotonic_ns() - clock) // 1000000
            state = call('status')['state']
            resources = json.loads((data / 'diagnostics.json').read_text())['resources']
            frames = [(v or {}).get('metrics') for v in resources['capture']]
            if (len(frames) != 2 or not all(frames)) and t < start:
                time.sleep(.2)
                continue
            assert len(frames) == 2 and all(frames)
            row = dict(
                t_ms=t, elapsed_ms=elapsed, enabled=state['enabled_intent'],
                stage=[state[s+'_progress']['stage'] for s in SOURCES],
                accepted=[v['accepted_frames'] for v in frames],
                dropped=[v['dropped_frames'] for v in frames],
                os=resources['os'], actual_os=resources.get('actual_os'),
            )
            ticks.append(row)
            print(json.dumps(row), file=file, flush=True)
            time.sleep(1)
    drift = max(abs((r['elapsed_ms'] - ticks[0]['elapsed_ms']) -
                    (r['t_ms'] - ticks[0]['t_ms'])) for r in ticks)
    step = max(b['t_ms'] - a['t_ms'] for a, b in zip(ticks, ticks[1:]))
    assert ticks[0]['t_ms'] < start and ticks[-1]['t_ms'] > end
    assert all(r['enabled'] and r['os']['memory_pressure'] >= 1 for r in ticks)
    assert all(not any(r['dropped']) for r in ticks)
    assert drift < 1000 and step <= 5000
    fixture.emit(ticks=len(ticks), max_clock_drift_ms=drift, max_step_ms=step)


def collect(data, plan, out):
    start, end = plan['window_ms']
    evidence = {s: dict(ingested=[], gaps=[], journal=[], playable=[],
                        verified_before_cleanup=[]) for s in SOURCES}
    with fixture.read_only(data) as db:
        blocks = db.execute(
            'SELECT source,started_ms,ended_ms,sample_start,frames,bytes,media_path '
            'FROM audio_blocks WHERE started_ms<? AND ended_ms>? ORDER BY source,started_ms',
            (end, start),
        ).fetchall()
        for src, a, b in db.execute(
            'SELECT source,started_ms,ended_ms FROM media_gaps WHERE started_ms<? AND ended_ms>?',
            (end, start)
        ):
            evidence[src]['gaps'].append([a, b])
        assert db.execute('PRAGMA integrity_check').fetchone()[0] == 'ok'
    for journal in (data / 'ingestion').glob('*/*.ready'):
        obj = json.loads(journal.read_text())
        if obj['started_ms'] < end and obj['ended_ms'] > start:
            evidence[obj['session']['source']]['journal'].append([obj['started_ms'], obj['ended_ms']])
    with (out / 'coverage-blocks.jsonl').open('w') as file:
        for src, a, b, first, frames, size, path in blocks:
            assert src in SOURCES and path
            media = data / path
            assert not media.is_symlink()
            assert media.resolve().is_relative_to((data / 'media' / src).resolve())
            assert media.stat().st_size == size and size > 0
            raw = subprocess.check_output([
                'ffmpeg', '-nostdin', '-v', 'error', '-xerror', '-threads', '1', '-i', media,
                '-f', 's16le', '-ac', '1', '-ar', '48000', '-',
            ])
            assert len(raw) // 2 == frames == 240000 and any(raw)
            evidence[src]['ingested'].append([a, b])
            evidence[src]['playable'].append([a, b])
            row = dict(source=src, a=a, b=b, sample_start=first, frames=frames,
                       bytes=size, sha256=hashlib.sha256(media.read_bytes()).hexdigest(),
                       decoded_frames=len(raw) // 2)
            print(json.dumps(row), file=file)
    for src in SOURCES:
        rows = [row for row in blocks if row[0] == src]
        boundaries = [b[1] - a[2] for a, b in zip(rows, rows[1:])]
        sample_gaps = [b[3] - a[3] - a[4] for a, b in zip(rows, rows[1:])]
        fixture.emit(source=src, blocks=len(rows), sample_discontinuities=sum(x != 0 for x in sample_gaps),
                     holes_ms=sum(max(x, 0) for x in boundaries),
                     overlaps_ms=sum(max(-x, 0) for x in boundaries))
    result = dict(plan, plan_complete=True, diagnostics_truncated=False, evidence_complete=True,
                  evidence=evidence)
    artifact = out / 'coverage-input.json'
    write_json(artifact, result)
    with (out / 'coverage-report.json').open('w') as report:
        subprocess.run([sys.executable, fixture.ROOT / 'scripts/verify_coverage.py',
                        '--input', artifact], stdout=report, check=True)
    for src in SOURCES:
        rows = [row for row in blocks if row[0] == src]
        assert all(a[2] == b[1] and a[3] + a[4] == b[3] for a, b in zip(rows, rows[1:]))


def run(destination, seconds, core=fixture.CORE):
    assert __debug__ and seconds > 0 and Path(destination).name == destination
    out = fixture.OUT / destination
    out.mkdir(parents=True, exist_ok=False)
    version = hashlib.sha256(core.read_bytes()).hexdigest()
    with tempfile.TemporaryDirectory(dir='/tmp', prefix='loppi-s3-') as temp:
        data = Path(temp)
        fixture.prepare(data)
        fixture.seed(data, core)
        (data / 'warning').touch()
        with fixture.running(data, True, core) as call:
            began = time.monotonic()
            while not all((data / f'{s}.start').is_file() and
                          (data / f'{s}.start').stat().st_size for s in SOURCES):
                assert time.monotonic() - began < 180, 'fixture startup timeout'
                time.sleep(.25)
            plan = plan_window(data, out, seconds, version)
            observe(data, call, plan, out)
        collect(data, plan, out)


if __name__ == '__main__':
    if not __debug__:
        raise RuntimeError('Safety checks require a Python interpreter without -O')
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('destination')
    parser.add_argument('--seconds', type=int, default=180)
    args = parser.parse_args()
    run(args.destination, args.seconds)
