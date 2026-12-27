"""macOS R07, offline. No user data, real services or live capture.

Build the broker with cargo test --locked -p loppi-core --no-run.
Pass its loppi_core-<hash> path using --broker. Run from the checkout root.
QueueView and QueueIntents run inside a WKWebView test host. A test bridge
connects them to the production IPC handler, admission, receipts and a disk
WAL. LLM uses loopback HTTP. ASR only exercises query admission via a stub.
"""
import argparse
import contextlib
import hashlib
import json
import math
import os
from pathlib import Path
import subprocess
import tempfile
import time
import uuid

CASES = ['stream', 'silent', 'refused', '402', '401', '429', '503', 'drop']
TEST = 'task_runtime::tests::queue_integration::interactive_queue'


def emit(**data):
    print(json.dumps(data, ensure_ascii=False), flush=True)


def recv(child):
    for line in child.stdout:
        marker = line.find("R07 ")
        if marker >= 0:
            return json.loads(line[marker + 4:])
    raise RuntimeError("queue fixture exited early")


def rpc(child, req, request_id=None):
    if isinstance(req, dict):
        request_id = request_id or str(uuid.uuid4())
        req = dict(version=30, client="gui", request=req, id=request_id)
    print(json.dumps(req), file=child.stdin, flush=True)
    res = recv(child)
    if request_id:
        assert res['id'] == request_id and res['type'] != 'error', res.get('code')
    return res


@contextlib.contextmanager
def broker(binary, case):
    env = {k: v for k, v in os.environ.items() if not k.startswith('LOPPI_')}
    env.update(LOPPI_TEST_PARENT_PID=str(os.getpid()), LOPPI_QUEUE_CASE=case)
    with subprocess.Popen([binary, TEST, '--exact', '--ignored', '--nocapture'],
                          text=True, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
        try:
            first = recv(child)
            assert first['ready'] and first['mode'] == case
            emit(case=case, build=first['build'], broker_sha256=hashlib.sha256(binary.read_bytes()).hexdigest())
            yield child
            report = rpc(child, "stop")
            assert report['passed'] and report['revision_after_reopen'][0] == report['revision_after_reopen'][1]
            assert child.wait(timeout=12) == 0
            emit(case=case, audit=report)
        finally:
            if child.poll() is None:
                child.terminate()


def status(child):
    return rpc(child, dict(type='cloud_status'))['queues']


def change(child, q, paused, rev):
    return rpc(child, dict(type='set_cloud_paused', provider=q, paused=paused, expected_revision=rev))


def check(child, case):
    queues = status(child)
    assert len(queues) == 2
    for q in queues:
        assert q["configured"] and not q["paused"]
        assert q["progress"]["in_flight"] == (case in ['stream', 'silent'])
        if case in ['401', '402']:
            assert q["blocked_reason"] == 'provider_http_' + case
    return queues


def prepare_ui(directory):
    host = directory/'view'
    subprocess.run(['swiftc', 'scripts/measure_detail_webview.swift', '-o', host], check=True)
    subprocess.run(['node', '--input-type=module', '-e', """
        import {build} from 'vite';
        await build({logLevel:'warn', define:{'process.env.NODE_ENV':JSON.stringify('production')},
            build:{emptyOutDir:true,outDir:process.argv[1],lib:{
              entry:'scripts/verify_queue_integration.jsx', name:'QueueTiming',formats:['iife'],
              fileName:()=> 'main.js',cssFileName:'style'
        }}});""", directory/'ui'], check=True)
    return host


def stats(rows):
    values = sorted(rows[5:])
    n = len(values)
    return {k: values[math.ceil(p * n) - 1] for k, p in
            [('p50_ms', .5), ('p95_ms', .95), ('p99_ms', .99), ('max_ms', 1)]}


def webview(directory, host, child, case, n, queues):
    page = directory/'test.html'
    css = (directory/'ui/style.css').read_text()
    js = (directory/'ui/main.js').read_text().replace('</script', '<\\/script')
    fixture = json.dumps(dict(n=n, queues=queues, mode=case))
    page.write_text(f"""<!doctype html><meta charset=utf-8><style>{css}</style><div id="root"></div>
        <script>window.fixture={fixture};window.onerror=msg=>window.webkit.messageHandlers.bench.postMessage(JSON.stringify({{failure:msg}}));</script><script>{js}</script>""")
    with subprocess.Popen([host, page], text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as view:
        try:
            for line in view.stdout:
                msg = json.loads(line)
                if 'samples' in msg:
                    return msg['samples']
                assert 'failure' not in msg, msg
                if msg.get('repeat'):
                    assert rpc(child, "repeat")['ready']
                    reply = check(child, case)
                else:
                    request = msg['request']
                    assert request['type'] in ('set_cloud_paused', 'usage_statistics', 'cloud_status')
                    reply = rpc(child, request, msg['requestId'])
                print(json.dumps(reply), file=view.stdin, flush=True)
            raise RuntimeError('WKWebView exited before reporting results')
        finally:
            if view.poll() is None:
                view.terminate()


def run(args, directory, host, case):
    with broker(args.broker, case) as child:
        began = time.monotonic()
        queues = check(child, case)
        if host:
            samples = webview(directory, host, child, case, args.samples, queues)
        else:
            samples = {}
            for i in range(args.samples + 5):
                if i and case in ('401', '402'):
                    assert rpc(child, 'repeat')['ready']
                    check(child, case)
                for paused in (True, False):
                    for provider in ('llm', 'asr'):
                        start = time.monotonic()
                        result = change(child, provider, paused, 2 * i + int(not paused))
                        q = next(q for q in result['queues'] if q['provider'] == provider)
                        assert q['paused'] == paused
                        elapsed = (time.monotonic() - start) * 1000
                        key = provider + ('_pause' if paused else '_resume')
                        samples.setdefault(key, []).append(elapsed)
        assert len(samples) == 4
        for key, rows in samples.items():
            assert len(rows) == args.samples + 5
            metrics = stats(rows)
            emit(case=case, group=key, scope='ui' if host else 'ipc',
                 n=args.samples, warmup=5, errors=0, metrics=metrics, raw_ms=rows)
            assert metrics['p95_ms'] <= 1000
        rev = 2 * (args.samples + 5)
        for p in ('llm', 'asr'):
            change(child, p, True, rev)
        assert all(q['paused'] and q['progress']['revision'] == rev + 1 for q in status(child))
        if case == 'stream' and host and args.samples >= 200:
            time.sleep(max(0, 60.1 - (time.monotonic() - began)))


def main():
    if not __debug__:
        raise RuntimeError("verification requires Python assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--broker', type=Path, required=True)
    parser.add_argument('--samples', type=int, default=200)
    parser.add_argument('--cases', nargs='+', choices=CASES, default=CASES)
    parser.add_argument('--ipc-only', action='store_true')
    args = parser.parse_args()
    assert args.samples > 0
    with tempfile.TemporaryDirectory(prefix='loppi-q-', dir='/tmp') as temp:
        directory = Path(temp)
        host = None if args.ipc_only else prepare_ui(directory)
        for case in args.cases:
            run(args, directory, host, case)


if __name__ == '__main__':
    main()
