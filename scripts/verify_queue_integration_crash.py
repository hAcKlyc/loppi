"""Terminate only the spawned queue broker, then reopen its paused WAL in Core.

Run from the project root with --broker <test executable> --core <loppi-core>.
Only uses fresh, private directories and synthetic, offline, paused services.
"""
import argparse
import contextlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import time

from verify_queue_integration import TEST, change, check, emit, recv
from verify_upgrade_031 import rpc, start, wait_status


def pause_then_kill(binary, root, mode):
    env = {k: v for k, v in os.environ.items() if not k.startswith('LOPPI_')}
    env.update(LOPPI_TEST_PARENT_PID=str(os.getpid()), LOPPI_QUEUE_CASE=mode,
               TMPDIR=str(root), NO_PROXY='127.0.0.1,localhost')
    with subprocess.Popen([binary, TEST, '--exact', '--ignored', '--nocapture'],
                          text=True, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
        try:
            first = recv(child)
            assert first['ready'] and first['mode'] == mode
            check(child, mode)
            for provider in ['llm', 'asr']:
                change(child, provider, True, 0)
            (store,) = root.glob('*/loppi.sqlite')
            assert store.parent.resolve().parent == root.resolve()
            assert store.with_name('loppi.sqlite-wal').stat().st_size > 0
            child.kill()
            assert child.wait(timeout=5) == -9
            return store, first['build']
        finally:
            if child.poll() is None:
                child.terminate()


def disk(store):
    with contextlib.closing(sqlite3.connect(store.as_uri() + '?mode=ro', uri=True)) as db:
        assert db.execute('PRAGMA integrity_check').fetchall() == [('ok',)]
        assert db.execute('SELECT count(*) FROM cloud_queues WHERE paused=1 AND intent_revision=1').fetchone() == (2,)
        usage, accepted, unknown, rejected = db.execute(
            "SELECT count(*),sum(accepted),sum(state='unknown'),sum(state='rejected') FROM usage_requests"
        ).fetchone()
        state, charges = db.execute("SELECT state,possible_charges FROM cloud_tasks WHERE provider='llm'").fetchone()
        return dict(usage=usage, accepted=accepted, unknown=unknown, rejected=rejected,
                    charges=charges, llm_state=state)


def restart(binary, store):
    root = store.parent
    t = time.monotonic()
    proc = start(binary, root)
    try:
        status = wait_status(root, 30)
        assert status['type'] == 'status'
        life = rpc(root, 30, dict(type='lifecycle', action='inspect'))
        assert not life['allow_capture'] and not life['normal_run']
        queues = rpc(root, 30, dict(type='cloud_status'))['queues']
        assert len(queues) == 2
        for q in queues:
            assert q['paused'] and q['progress']['revision'] == 1 and not q['progress']['in_flight']
        ms = round((time.monotonic() - t) * 1000, 3)
        rpc(root, 30, dict(type='quit'))
        assert proc.wait(timeout=12) == 0
        return dict(ready_ms=ms, **disk(store))
    finally:
        if proc.poll() is None:
            proc.terminate()
            proc.wait(timeout=5)
        proc.stderr.close()


def main():
    if not __debug__:
        raise RuntimeError("verification requires Python assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--broker', type=Path, required=True)
    parser.add_argument('--core', type=Path, required=True)
    args = parser.parse_args()
    info = json.loads(subprocess.check_output([args.core, '--build-info']))
    assert info['component'] == 'core' and info['version'] == '0.1.31' and info['protocol_version'] == 30
    for mode in ['silent', 'stream', '402', 'refused']:
        in_flight = mode in ['silent', 'stream']
        for trial in range(3):
            with tempfile.TemporaryDirectory(prefix='loppi-qk-', dir='/tmp') as tmp:
                store, build = pause_then_kill(args.broker, Path(tmp).resolve(), mode)
                before = disk(store)
                assert before['usage'] == 1
                assert before['charges'] == before['unknown'] == int(in_flight)
                assert before['rejected'] == int(not in_flight)
                if in_flight:
                    assert before['llm_state'] == 'processing'
                runs = [restart(args.core, store) for _ in range(2)]
                for run in runs:
                    assert all(run[k] == before[k] for k in before if k != 'llm_state')
                    if in_flight:
                        assert run['llm_state'] == 'pending'
                emit(case=mode, trial=trial, broker=build, core=info, at_kill=before,
                     restarts=runs, paused_after_restart=True)


if __name__ == '__main__':
    main()
