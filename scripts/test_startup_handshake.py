#!/usr/bin/env python3
"""macOS GUI handshake fault injection, using no application, recording or database.

cargo build --locked -p loppi-protocol --example gui_lifecycle
python3 scripts/test_startup_handshake.py
"""
import argparse
import concurrent.futures
import json
import os
from pathlib import Path
import select
import shlex
import socket
import subprocess
import sys
import tempfile
import time


# Just the required status fields for the driver's one AppOpened response.
STATUS = dict(revision=0, enabled_intent=False, paused_intent=True, storage_paused=False,
              microphone_enabled=False, system_enabled=False, capture_state="paused",
              microphone_recording=False, system_recording=False, microphone_phase="idle",
              system_phase="idle", capture_blocker="none")
HANDOFF = ('handoff-ack', 'handoff-status')
OLD_ACTIONS = ('status', 'inspect', 'status', 'inspect', 'handoff')
NEW_ACTIONS = ('status', 'inspect', 'status', 'inspect', 'quit')


def listen(root):
    server = socket.socket(socket.AF_UNIX)
    server.bind(str(root/'core.sock'))
    server.listen()
    server.settimeout(4)
    return server


def serve(root, build, phase, delay, previous=None):
    if phase == 'before':
        time.sleep(delay)
    with previous or listen(root) as server:
        assert select.select([server], [], [], 4)[0]
        sequence = ('status', 'inspect', 'app_opened')
        if phase in HANDOFF:
            sequence = OLD_ACTIONS if previous else NEW_ACTIONS
        else:
            (root/'connected').touch()
        if phase in ('after', 'cancel', 'deadline'):
            time.sleep(delay)
        for index, expected in enumerate(sequence):
            channel, _ = server.accept()
            with channel:
                channel.settimeout(3)
                packet = json.loads(channel.makefile('rb').read())
                assert packet['version'] == build['protocol_version']
                req = packet['request']
                action = req.get('action', req['type'])
                assert action == expected, (action, expected)
                with (root/'actions').open('a') as trace:
                    print(action, file=trace)
                reply = dict(type='status', id=packet['id'], state=STATUS)
                if (phase == 'handoff-ack' and action == 'handoff') or (
                        phase == 'handoff-status' and not previous and index == 0):
                    (root/'connected').touch()
                    time.sleep(delay)
                if action in ('inspect', 'handoff', 'quit'):
                    reply = dict(type='lifecycle', id=packet['id'], build=build,
                                 allow_capture=phase in HANDOFF, normal_run=phase in HANDOFF)
                    if phase == 'inspect':
                        time.sleep(delay)
                    if phase == 'wrong-build':
                        reply['build'] = build | dict(version='9.0.0')
                    if phase == 'wrong-id':
                        reply['id'] = 'invalid'
                if phase == 'lost' and action == 'app_opened':
                    return
                channel.sendall(json.dumps(reply).encode())
        (root/'core.sock').unlink()


def child():
    import fcntl
    root = Path(os.environ['LOPPI_DATA_DIR'])
    assert root.parent == Path('/tmp') and root.name.startswith('loppi-handshake-')
    if sys.argv[2:] == ['--build-info']:
        (root/'probed').touch()
        print(os.environ['TEST_BUILD'])
        return
    phase = os.environ['PHASE']
    args = ['--handoff', 'capture'] if phase in HANDOFF else ['--on-demand']
    assert sys.argv[2:] == ['serve', *args]
    with (root/'launched').open('a') as attempts:
        print('serve', file=attempts)
    with (root/'core.lock').open('a') as owner:
        fcntl.flock(owner, fcntl.LOCK_EX | fcntl.LOCK_NB)
        serve(root, json.loads(os.environ['TEST_BUILD']), phase, float(os.environ['DELAY']))
        if phase in HANDOFF:
            # The new owner completed Quit and removed its own socket before unlocking.
            (root/'graceful').touch()


def trial(driver, build, phase, delay):
    import fcntl
    with tempfile.TemporaryDirectory(prefix='loppi-handshake-', dir='/tmp') as tmp:
        root = Path(tmp)
        launcher = root/'test-core'
        cmd = shlex.join([sys.executable, '-IB', str(Path(__file__).resolve()), 'child'])
        launcher.write_text(f'#!/bin/sh\nexec {cmd} "$@"\n')
        launcher.chmod(0o700)
        env = dict(PATH='/usr/bin:/bin', HOME=tmp, LOPPI_DATA_DIR=tmp, LOPPI_CORE_BIN=str(launcher),
                   TEST_BUILD=json.dumps(build), PHASE=phase, DELAY=str(delay))
        action = 'cancel-startup' if phase == 'cancel' else 'opened'
        if phase in HANDOFF:
            action = 'quit-handoff'
        independent = phase in ('late-owner', 'reserved')
        with (root/'core.lock').open('a') as owner, (root/'lifecycle.lock').open('a') as gate, \
                (root/'core-start.lock').open('a') as reservation:
            if phase == 'late-owner':
                fcntl.flock(owner, fcntl.LOCK_EX)
            if phase == 'reserved':
                fcntl.flock(reservation, fcntl.LOCK_EX)
            if phase == 'deadline':
                fcntl.flock(gate, fcntl.LOCK_EX)
            if phase in HANDOFF:
                fcntl.flock(owner, fcntl.LOCK_EX)
                previous = listen(root)
            start = time.monotonic()
            with subprocess.Popen([driver, action], env=env, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, text=True) as process:
                if phase in HANDOFF:
                    serve(root, build | dict(version='0.1.33'), phase, delay, previous)
                    fcntl.flock(owner, fcntl.LOCK_UN)
                if independent:
                    while not (root/'probed').exists():
                        assert time.monotonic() - start < 3
                        time.sleep(.01)
                    time.sleep(delay)
                    if phase == 'reserved':
                        fcntl.flock(owner, fcntl.LOCK_EX | fcntl.LOCK_NB)
                        fcntl.flock(reservation, fcntl.LOCK_UN)
                    serve(root, build, phase, 0)
                if phase == 'deadline':
                    # A new deadline at bind would incorrectly allow 34 seconds.
                    time.sleep(4)
                    fcntl.flock(gate, fcntl.LOCK_UN)
                stdout, stderr = process.communicate(timeout=38)
            elapsed = time.monotonic() - start
            if not independent:
                # A successful synthetic owner can be returning from sendall.
                while True:
                    try:
                        fcntl.flock(owner, fcntl.LOCK_EX | fcntl.LOCK_NB)
                        break
                    except BlockingIOError:
                        assert time.monotonic() - start < elapsed + 2
                        time.sleep(.01)
            launched = (root/'launched').read_text().splitlines() if (root/'launched').exists() else []
            assert launched == ([] if independent else ['serve'])
        failed = phase in ('deadline', 'wrong-id', 'wrong-build', 'lost')
        assert process.returncode == int(failed), (phase, stderr, elapsed)
        actions = (root/'actions').read_text().splitlines() if (root/'actions').exists() else []
        expected = ['status', 'inspect', 'app_opened']
        if phase in HANDOFF:
            assert actions == [*OLD_ACTIONS, *NEW_ACTIONS], actions
            assert (root/'graceful').exists() and delay <= elapsed < 8, elapsed
        elif phase in ('deadline', 'cancel'):
            assert not actions and (root/'connected').exists()
            if phase == 'deadline':
                assert 29 <= elapsed < 32, elapsed
        elif phase in ('wrong-id', 'wrong-build'):
            assert actions == expected[:2] and elapsed < 4
        else:
            assert actions == expected and elapsed >= delay
            if phase != 'lost':
                assert json.loads(stdout)['type'] == 'status'
        print(json.dumps(dict(phase=phase, delay_s=delay, elapsed_ms=round(elapsed*1000, 1),
                              driver_exit=process.returncode, actions=actions)), flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--driver', type=Path, default=Path('target/debug/examples/gui_lifecycle'))
    driver = parser.parse_args().driver.resolve()
    build = json.loads(subprocess.check_output([driver, 'expected-core']))
    cases = [(phase, delay) for delay in (20, 10, 5.6, 4.5) for phase in ('before', 'after')]
    cases += [('inspect', 5.6), ('late-owner', .35), ('wrong-id', 0), ('wrong-build', 0),
              ('reserved', .35), ('lost', 0), ('cancel', 35)]
    cases += [(phase, 2) for phase in HANDOFF]
    with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
        list(pool.map(lambda pair: trial(driver, build, *pair), [('deadline', 35), *cases]))


if __name__ == '__main__':
    if sys.argv[1:2] == ['child']:
        child()
    else:
        main()
