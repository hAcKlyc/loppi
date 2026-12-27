"""Synthetic macOS WKWebView + real release Core IPC, with a stdio test bridge."""
import argparse
import contextlib
import json
import math
from pathlib import Path
import sqlite3
import subprocess
import tempfile
from measure_read_windows import seed, session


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
    with tempfile.TemporaryDirectory(prefix='loppi-view-', dir='/tmp') as temp:
        directory = Path(temp)
        host = directory/'view'
        subprocess.run(['swiftc', 'scripts/measure_detail_webview.swift', '-o', host], check=True)
        subprocess.run(['node', '--input-type=module', '-e', """
            import { build } from 'vite';
            await build({logLevel:'warn', define:{'process.env.NODE_ENV':JSON.stringify('production')}, build:{emptyOutDir:true,outDir:process.argv[1],lib:{
                entry:'scripts/measure_detail_webview.jsx', name:'ViewTiming',
                formats:['iife'],fileName:()=> 'main.js',cssFileName:'style'
            }}});""", directory/'ui'], check=True)
        with session(binary, version, directory):
            pass
        with contextlib.closing(sqlite3.connect(directory/'loppi.sqlite')) as db:
            event, sid = seed(db, 0)
        with session(binary, version, directory) as call:
            item = call(dict(type='timeline', from_ms=0, to_ms=10800000))['items'][0]
            assert item['id'] == event
            first = call(dict(type='event_detail', event_id=event, offset=0, limit=1))['event']['coarse_segments'][0]['id']
            page = directory/'test.html'
            css = (directory/'ui/style.css').read_text()
            script = (directory/'ui/main.js').read_text().replace('</script', '<\\/script')
            fixture = json.dumps(dict(item=item, sid=sid, first=first, n=args.samples))
            page.write_text(f"""<!doctype html><meta charset=utf-8><style>{css}</style>
                <button id="open">Open</button><div id="root"></div>
                <script>window.fixture={fixture};
                window.onerror=msg=>window.webkit.messageHandlers.bench.postMessage(JSON.stringify({{failure:msg}}));</script>
                <script>{script}</script>""")
            with subprocess.Popen([host, page], text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as view:
                try:
                    for line in view.stdout:
                        message = json.loads(line)
                        if 'samples' in message:
                            break
                        assert 'failure' not in message, message
                        request = message['request']
                        assert request['type'] in ('event_detail', 'detail_window', 'moments', 'session_speakers', 'workflow'), request['type']
                        if request['type']=='workflow':
                            assert request['action']['op'] in ('strategies', 'config_show', 'runs', 'output'), request['action']['op']
                        print(json.dumps(call(request)), file=view.stdin, flush=True)
                    else:
                        raise RuntimeError('WKWebView timing failed')
                finally:
                    if view.poll() is None:
                        view.terminate()
        for group, rows in message['samples'].items():
            assert len(rows) == args.samples + 5
            samples = sorted(row['ms'] for row in rows[5:])
            def quantile(p):
                return samples[math.ceil(len(samples)*p)-1]
            print(json.dumps(dict(group=group, n=args.samples, warmup=5, p50=quantile(.5),
                                  p95=quantile(.95), p99=quantile(.99), maximum=quantile(1),
                                  max_reads=max(row['reads'] for row in rows), samples=rows)), flush=True)
            assert max(row['reads'] for row in rows) <= 2
            assert quantile(.95) <= (500 if group == 'ordinary' else 1000)


if __name__ == '__main__':
    main()
