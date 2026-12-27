"""R08/R09 macOS Core IPC benchmarks. Only disposable, query-only synthetic stores."""
import argparse
import contextlib
import json
import math
import os
from pathlib import Path
import random
import sqlite3
import subprocess
import tempfile
import time
import uuid
from test_upgrade_lifecycle import rpc, wait_status


@contextlib.contextmanager
def session(binary, version, directory):
    env = {k: v for k, v in os.environ.items() if not k.startswith('LOPPI_')}
    env.update(LOPPI_DATA_DIR=str(directory), LOPPI_TEST_PARENT_PID=str(os.getpid()))
    process = subprocess.Popen([binary, 'serve', '--on-demand'], env=env,
                               stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
    try:
        assert not wait_status(directory, version)['state']['enabled_intent']
        assert not rpc(directory, version, {'type': 'lifecycle', 'action': 'inspect'})['allow_capture']
        yield lambda request: rpc(directory, version, request)
    finally:
        try:
            if process.poll() is None:
                rpc(directory, version, {'type': 'quit'})
                process.wait(timeout=15)
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=5)


def seed(db, n):
    rng = random.Random(20261226)

    def uid():
        return str(uuid.UUID(int=rng.getrandbits(128), version=4))

    people = [uid() for _ in range(n)]
    db.executemany("INSERT INTO people VALUES(?,?,1,1)", ((p, 'p'+str(i)) for i, p in enumerate(people)))
    for i in range(250*n):
        sid = uid()
        db.execute("""INSERT INTO speaker_bindings VALUES
          (?,?,?,?,'system',?,?,'automatic','segment','active',?,?)""",
                   (uid(), sid, sid, people[i % n], 6000*i, 6000*i+5800, i, i))
    event = uid()
    db.execute("""INSERT INTO named_events(id,started_ms,ended_ms,title,source_mask,revision,origin,
        boundary_locked,title_locked,asr_required,created_ms)
        VALUES(?,0,10800000,'synthetic',3,1,'manual',1,1,0,0)""", [event])
    for i in range(1800):
        sid = uid()
        db.execute("INSERT INTO coarse_segments VALUES (?,'b','s',?,?,?,'synthetic','test')",
                   (sid, ['microphone', 'system'][i % 2], 6000*i, 6000*(i+1)))
    db.commit()
    return event, sid


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--core', type=Path, default=Path('target/release/loppi-core'))
    parser.add_argument('--samples', type=int, default=200)
    args = parser.parse_args()
    assert args.samples > 0
    binary = args.core.resolve()
    build = json.loads(subprocess.check_output([binary, '--build-info']))
    print(json.dumps(build), flush=True)
    version = build['protocol_version']
    passed = True
    for size in (100, 200):
        with tempfile.TemporaryDirectory(prefix='loppi-reads-', dir='/tmp') as temp:
            directory = Path(temp)
            with session(binary, version, directory):
                pass
            # Never write the test database while Core is active.
            with contextlib.closing(sqlite3.connect(directory/'loppi.sqlite')) as db:
                event, sid = seed(db, size)
                plan = db.execute("""EXPLAIN QUERY PLAN SELECT id,original_segment_id,current_segment_id,state
                    FROM speaker_bindings WHERE person_id=? AND state IN ('active','pending_review') ORDER BY id""", ('p',))
                print(json.dumps({'bindings': size*250, 'plan': [row[3] for row in plan]}), flush=True)
            with session(binary, version, directory) as call:
                ordinary = dict(type='event_detail', event_id=event, offset=0, limit=30)
                target = dict(type='detail_window', query=dict(scope=dict(kind='event', event_id=event),
                              at_ms=10795000, limit=30))
                people = dict(type='people')
                expected = call(people)['people']
                assert len(expected) == size
                # The serialized client alternates different projection keys on
                # the single free first reader, evicting its one cached page.
                assert len(call(ordinary)['event']['coarse_segments']) == 30
                measurements = []
                for _ in range(args.samples+5):
                    sample = {}
                    for key, request in [('people_miss', people), ('people_hot', people),
                                         ('ordinary', ordinary), ('tail', target)]:
                        try:
                            t = time.monotonic_ns()
                            result = call(request)
                            d = (time.monotonic_ns()-t)/1e6
                            if key.startswith('people'):
                                assert result['people'] == expected
                            elif key == 'ordinary':
                                assert len(result['event']['coarse_segments']) == 30
                            else:
                                assert result['window']['matched_id'] == sid
                                assert result['event']['coarse_segments'][-1]['id'] == sid
                                assert result['window']['before'] and not result['window']['after']
                            sample[key] = d
                        except (OSError, ValueError, KeyError, AssertionError):
                            sample[key] = math.inf
                    measurements.append(sample)
                for key in measurements[0]:
                    values = [row[key] for row in measurements]
                    errors = sum(not math.isfinite(v) for v in values)
                    ordered = sorted(values[5:])
                    def percentile(p):
                        v = ordered[math.ceil(p*args.samples)-1]
                        return round(v, 3) if math.isfinite(v) else None
                    print(json.dumps(dict(label=key, people=size, n=args.samples, warmup=5, errors=errors,
                                          p50=percentile(.5), p95=percentile(.95), p99=percentile(.99),
                                          maximum=percentile(1), ms=[round(v, 3) if math.isfinite(v) else None for v in values[5:]])), flush=True)
                    passed &= not errors and (key != 'people_miss' or percentile(.95) <= 500)
    assert passed


if __name__ == '__main__':
    main()
