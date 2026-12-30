#!/usr/bin/env python3
"""macOS GUI/Core ownership, handoff and exit, using disposable data only."""
import argparse
import concurrent.futures
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import threading
import time
import uuid


def rpc(directory, version, request):
    request_id = str(uuid.uuid4())
    with socket.socket(socket.AF_UNIX) as sock:
        sock.settimeout(8)
        sock.connect(str(directory / 'core.sock'))
        sock.sendall(json.dumps(dict(version=version, id=request_id, client='gui', request=request)).encode())
        sock.shutdown(socket.SHUT_WR)
        chunks = []
        while chunk := sock.recv(65536):
            chunks.append(chunk)
    reply = json.loads(b''.join(chunks))
    assert reply['id'] == request_id
    return reply


def wait_status(directory, version):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        try:
            return rpc(directory, version, {'type': 'status'})
        except (OSError, ValueError):
            time.sleep(.05)
    raise AssertionError('Core did not start')


def main():
    # This opt-in macOS socket smoke is not part of portable unit discovery.
    import fcntl

    parser = argparse.ArgumentParser()
    parser.add_argument('--core', type=Path, default=Path('target/debug/loppi-core'))
    parser.add_argument('--driver', type=Path, default=Path('target/debug/examples/gui_lifecycle'))
    args = parser.parse_args()
    core, driver = args.core.resolve(), args.driver.resolve()
    build = json.loads(subprocess.check_output([core, '--build-info']))
    version = build['protocol_version']

    def drive(directory, *action, **overrides):
        env = os.environ | {"LOPPI_TEST_PARENT_PID": str(os.getpid()), 'LOPPI_DATA_DIR': str(directory), 'LOPPI_CORE_BIN': str(core)} | overrides
        return subprocess.run([driver, *action], env=env, capture_output=True, text=True, timeout=45)

    with tempfile.TemporaryDirectory(prefix='loppi-wave-',dir='/tmp') as tmp:
        directory=Path(tmp)
        wrapper=directory/'launch'
        wrapper.write_text("""#!/bin/sh
if [ "$1" = serve ]; then
  echo $$ >> "$LOPPI_DATA_DIR/attempts"
  if [ -f "$LOPPI_DATA_DIR/fail" ]; then exit 1; fi
fi
exec "$REAL_CORE" "$@"
""")
        wrapper.chmod(0o700)
        result=drive(directory,'disconnect',LOPPI_CORE_BIN=str(wrapper),REAL_CORE=str(core))
        assert result.returncode==0,result.stderr
        attempts=(directory/'attempts').read_text().splitlines()
        assert len(attempts)==22,attempts
        assert not (directory/'core.sock').exists()
        for pid in attempts:
            try:
                os.kill(int(pid),0)
            except ProcessLookupError:
                continue
            raise AssertionError('unreaped child')
        print('PASS 8 simultaneous GUI callers, 20 failed waves and retry',result.stdout.strip(),flush=True)

    # Delay only the GUI transport. A second, isolated, real Core still
    # creates the archive and owns its own lock and database.
    import tarfile
    with tempfile.TemporaryDirectory(prefix='loppi-export-', dir='/tmp') as tmp:
        root = Path(tmp)
        directory, backend = root/'gui', root/'backend'
        directory.mkdir()
        backend.mkdir()
        env = {k: v for k,v in os.environ.items() if not k.startswith('LOPPI_')}
        env.update(LOPPI_TEST_PARENT_PID=str(os.getpid()), LOPPI_DATA_DIR=str(backend))
        child = subprocess.Popen([core, 'serve', '--on-demand'], env=env,
                                 stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        try:
            assert not wait_status(backend, version)['state']['enabled_intent']
            for trial in range(3):
                for name in ('export-in-flight', 'frozen', 'core.sock', 'fixture.tar'):
                    (directory/name).unlink(missing_ok=True)
                with (directory/'core.lock').open('w') as owner, socket.socket(socket.AF_UNIX) as server:
                    fcntl.flock(owner, fcntl.LOCK_EX)
                    server.bind(str(directory/'core.sock'))
                    server.listen()
                    server.settimeout(10)
                    actions = []
                    with concurrent.futures.ThreadPoolExecutor(1) as pool:
                        pending = pool.submit(drive, directory, 'slow-export')
                        while True:
                            conn, _ = server.accept()
                            with conn:
                                packet = json.loads(conn.makefile('rb').read())
                                req = packet['request']
                                action = req.get('action', req['type'])
                                actions.append(action)
                                if action == 'quit':
                                    (directory/'core.sock').unlink()
                                    owner.close()
                                    conn.sendall(json.dumps(dict(id=packet['id'], type='lifecycle', allow_capture=False, normal_run=False)).encode())
                                    break
                                if action == 'export_range':
                                    (directory/'export-in-flight').touch()
                                    deadline = time.monotonic()+3
                                    while not (directory/'frozen').is_file():
                                        assert time.monotonic()<deadline
                                        time.sleep(.005)
                                    # Any quit in the next two seconds would
                                    # race the outstanding command.
                                    import select
                                    assert not select.select([server], [], [], 2)[0]
                                reply = rpc(backend, version, req)
                                reply['id'] = packet['id']
                                conn.sendall(json.dumps(reply).encode())
                        result = pending.result(timeout=12)
                    assert result.returncode == 0, result.stderr
                    assert actions.count('export_range') == 1 and actions.count('quit') == 1
                    assert actions == ['status', 'inspect', 'export_range', 'status', 'inspect', 'quit'], actions
                    with tarfile.open(directory/'fixture.tar') as tf:
                        assert tf.getnames()
                    print('PASS GUI slow export before quit', trial, result.stdout.strip(), flush=True)
        finally:
            if child.poll() is None:
                try:
                    rpc(backend, version, dict(type='quit'))
                    child.wait(timeout=8)
                finally:
                    if child.poll() is None:
                        child.terminate()
                        child.wait(timeout=5)

    for late in (False,True):
        with tempfile.TemporaryDirectory(prefix='loppi-uncertain-',dir='/tmp') as tmp:
            directory=Path(tmp)
            owner=(directory/'core.lock').open('w')
            fcntl.flock(owner,fcntl.LOCK_EX)
            server=socket.socket(socket.AF_UNIX)
            server.bind(str(directory/'core.sock'))
            server.listen()
            server.settimeout(0.2)
            stop=threading.Event()
            actions=[]
            def uncertain():
                while not stop.is_set():
                    try:
                        conn,_=server.accept()
                    except socket.timeout:
                        continue
                    with conn:
                        packet=json.loads(conn.makefile('rb').read())
                        req=packet['request']
                        action=req.get('action',req['type'])
                        actions.append(action)
                        if action=='quit':
                            if late:
                                server.close()
                                (directory/'core.sock').unlink()
                                owner.close()
                                return
                            continue
                        reply=dict(id=packet['id'],type=req['type'],build=build,allow_capture=False,normal_run=False)
                        conn.sendall(json.dumps(reply).encode())
            thread=threading.Thread(target=uncertain)
            thread.start()
            try:
                result=drive(directory,'uncertain',**({'EXPECT_STOPPED':'1'} if late else {}))
                assert result.returncode==0,result.stderr
                assert actions.count('quit')==(1 if late else 20)
                assert set(actions)=={'status','inspect','quit'}
                print('PASS lost quit acknowledgement, owner stopped' if late else 'PASS 20 unconfirmed exits without reactivation',flush=True)
            finally:
                stop.set()
                thread.join(timeout=3)
                server.close()
                owner.close()

    # A fresh directory is initialized once across simultaneous GUI requests.
    with tempfile.TemporaryDirectory(prefix='loppi-lifecycle-') as tmp:
        directory = Path(tmp)
        try:
            with concurrent.futures.ThreadPoolExecutor(2) as pool:
                results = list(pool.map(lambda _: drive(directory), range(2)))
            for result in results:
                assert result.returncode == 0, result.stderr
            info = rpc(directory, version, {'type':'lifecycle','action':'inspect'})
            assert info['build'] == build and not info['allow_capture']
            assert (directory / 'loppi.sqlite').is_file()
            assert drive(directory, 'quit').returncode == 0
            assert not (directory / 'core.sock').exists()
            assert drive(directory, 'quit').returncode == 0
            assert not (directory / 'core.sock').exists()
            result = drive(directory, 'update-abort')
            assert result.returncode == 0, result.stderr
            assert not (directory / 'core.sock').exists()
            print('PASS aborted update reopens GUI barrier, re-inspects Core and exits cleanly', flush=True)
            print('PASS concurrent initialization and complete exit; no relaunch', flush=True)
        finally:
            if (directory / 'core.sock').exists():
                drive(directory, 'quit')

    with tempfile.TemporaryDirectory(prefix='loppi-upgrade-busy-') as tmp:
        directory = Path(tmp)
        with (directory / 'lifecycle.lock').open('w') as gate:
            fcntl.flock(gate, fcntl.LOCK_EX)
            started = time.monotonic()
            result = drive(directory)
            assert result.returncode != 0 and '稍后重试' in result.stderr
            assert time.monotonic() - started < 40
            assert not (directory / 'core.sock').exists()
        print('PASS bounded busy-owner coordination timeout; no Core launched', flush=True)

    # Controlled stable lifecycle server covers active/query permissions and a
    # newer build. The real replacement Core still loads the same real DB path.
    for permission, late in [('capture', False), ('normal', False), ('query', False),
                             ('newer', False), ('capture', True), ('newer', True)]:
        with tempfile.TemporaryDirectory(prefix='loppi-handoff-') as tmp:
            directory = Path(tmp)
            owner_lock = (directory / 'core.lock').open('w')
            fcntl.flock(owner_lock, fcntl.LOCK_EX)
            server = socket.socket(socket.AF_UNIX)
            overrides = {}
            if late:
                # The login item has the lock but is not listening when GUI
                # first probes. Wait for packaging checks before binding.
                launcher = directory/'launch'
                launcher.write_text("""#!/bin/sh
if [ "$1" = --build-info ]; then touch "$LOPPI_DATA_DIR/probed"; fi
exec "$REAL_CORE" "$@"
""")
                launcher.chmod(0o700)
                overrides.update(LOPPI_CORE_BIN=str(launcher), REAL_CORE=str(core))
            else:
                server.bind(str(directory / 'core.sock'))
                server.listen()
            server.settimeout(.2)
            stopped = threading.Event()
            actions = []
            fake_build = build | {'built_at_epoch': build['built_at_epoch'] + (1 if permission == 'newer' else -1)}

            def serve():
                if late:
                    deadline = time.monotonic() + 4
                    while not (directory/'probed').exists():
                        assert time.monotonic() < deadline
                        time.sleep(.01)
                    time.sleep(.3)
                    server.bind(str(directory / 'core.sock'))
                    server.listen()
                while not stopped.is_set():
                    try:
                        conn, _ = server.accept()
                    except socket.timeout:
                        continue
                    with conn:
                        chunks = []
                        while chunk := conn.recv(65536):
                            chunks.append(chunk)
                        value = json.loads(b''.join(chunks))
                        req = value['request']
                        if req['type'] == 'status':
                            reply = {'id':value['id'], 'type':'status'}
                        else:
                            actions.append(req['action'])
                            reply = {'id':value['id'], 'type':'lifecycle','build':fake_build,'allow_capture':permission == 'capture','normal_run':permission in ['capture','normal']}
                        conn.sendall(json.dumps(reply).encode())
                    if req.get('action') == 'handoff':
                        server.close()
                        (directory / 'core.sock').unlink()
                        owner_lock.close()
                        return
            thread = threading.Thread(target=serve)
            thread.start()
            try:
                result = drive(directory, **overrides)
                if permission == 'newer':
                    assert result.returncode != 0 and '更新' in result.stderr, result.stderr
                    assert 'handoff' not in actions and 'quit' not in actions
                else:
                    assert result.returncode == 0, result.stderr
                    info = rpc(directory, version, {'type':'lifecycle','action':'inspect'})
                    assert info['allow_capture'] == (permission == 'capture')
                    assert info['normal_run'] == (permission in ['capture','normal'])
                    assert actions.count('handoff') == 1
                    assert drive(directory, 'quit').returncode == 0
                print(f'PASS stable handoff {permission} late={late}', flush=True)
            finally:
                stopped.set()
                thread.join(timeout=5)
                server.close()
                owner_lock.close()


if __name__ == '__main__':
    main()
