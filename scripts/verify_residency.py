"""R13 cost comparison. No data directories, paths or command lines in reports.

Build the sampler with clang scripts/macos_rusage.c -o target/loppi-rusage.
Use --app on a dedicated test installation in an externally controlled scenario.
--core starts only a query-only Core in a disposable directory for attribution.
It can never provide a full product pass. Each command prints one JSON record.
Pass records to --compare in chronological AB, BA, AB order, one file per run.
"""
import argparse
import contextlib
import json
import os
from pathlib import Path
import platform
import statistics
import subprocess
import tempfile
import time

from sample_macos_resources import HELPER, inventory
from test_upgrade_lifecycle import rpc, wait_status

MODES = ('disabled', 'silence', 'meeting', 'playback', 'hidden')
COST = dict(cpu_s=1e-9, interrupt_wakeups=1, written_bytes=1)
BASE = 'c349f6a79751741b4bfe71c824ee3cd982ff600d'


def compare(runs):
    if not runs:
        raise ValueError('missing paired input')
    n = len(runs)//2
    result = dict(pairs=n, verdict='unverified', metrics={})
    if len(runs) % 2:
        return result
    groups = [[], []]
    for i, sample in enumerate(runs):
        groups[(i+i//2) % 2].append(sample)
    valid = n >= 3 and all(x['duration_s'] >= 1800 and x['warmup_s'] >= 300 and
                           x['scope'] == 'app' and x['complete'] for x in runs)
    for key in ('host', 'condition', 'scenario'):
        valid &= all(x[key] == runs[0][key] for x in runs)
    valid &= bool(runs[0]['condition'])
    valid &= all(x['build']['git_sha'] == BASE and x['build']['version'] == '0.1.30'
                 and not x['build']['dirty'] for x in groups[0])
    valid &= all(x['build'] == groups[1][0]['build'] and x['build']['version'] == '0.1.31'
                 and not x['build']['dirty'] for x in groups[1])
    failed = False
    for key, resolution in COST.items():
        a,b = [[x['per_hour'][key] for x in g] for g in groups]
        if not all(0 <= v < float('inf') for v in a+b):
            raise ValueError('invalid counter')
        before,after = statistics.median(a),statistics.median(b)
        spread = max(a)-min(a)
        floor = max(resolution*3600/x['duration_s'] for x in runs)
        allowed = max(floor,before*.10,spread)
        if spread > max(floor,before*.20):
            valid = False
            result['unstable'] = 'need five controlled pairs' if n<5 else 'baseline remains unstable'
        result['metrics'][key] = dict(before=before, after=after, delta=after-before,
                                      spread=spread, allowed=allowed, resolution=floor)
        failed |= after-before > allowed
    if valid:
        result['verdict'] = 'failed' if failed else 'passed'
    return result


@contextlib.contextmanager
def isolated(binary, version):
    with tempfile.TemporaryDirectory(prefix='loppi-cost-', dir='/tmp') as tmp:
        env = {k:v for k,v in os.environ.items() if not k.startswith('LOPPI_')}
        env.update(LOPPI_DATA_DIR=tmp,LOPPI_TEST_PARENT_PID=str(os.getpid()))
        child = subprocess.Popen([binary,'serve','--on-demand'],env=env,stdout=subprocess.DEVNULL)
        try:
            assert not wait_status(Path(tmp),version)['state']['enabled_intent']
            yield child.pid
        finally:
            try:
                if child.poll() is None:
                    rpc(Path(tmp),version,{'type':'quit'})
                    child.wait(timeout=10)
            finally:
                if child.poll() is None:
                    child.terminate()
                    child.wait(timeout=5)


def measure(args):
    app = args.app.resolve() if args.app else None
    binary = (app/'Contents/Library/LoginItems/LoppiCore.app/Contents/MacOS/loppi-core'
              if app else args.core.resolve())
    build = json.loads(subprocess.check_output([binary,'--build-info']))
    complete, previous, cache, totals, peaks = True, {}, {}, {}, {}
    helper = [HELPER,'--counters']
    with (contextlib.nullcontext(None) if app else isolated(binary,build['protocol_version'])) as pid:
        time.sleep(args.warmup)
        began = time.monotonic()
        last = began
        steps = 0
        while True:
            if app:
                processes,roles,unknown = inventory(app,cache)
                complete &= (not unknown and {'loppi-core','loppi-desktop','loppi-webview'}
                             <= set(roles.values()))
                if args.scenario in ('meeting','silence'):
                    complete &= list(roles.values()).count('loppi-capture') >= 2
            else:
                processes,roles = {pid:(0,0)}, {pid:'loppi-core'}
            rows = subprocess.check_output(helper+list(map(str,roles)),text=True).splitlines()
            current = {}
            for line in rows:
                values = list(map(int,line.split(',')))
                if len(values)!=14:
                    complete = False
                    continue
                p,u,s,_,mem,_,writes,energy,_,_,wake,pkg,threads,fds = values
                role = roles[p]
                ident = (p,processes[p][1],role)
                current[ident] = (u+s,wake,writes,energy,pkg)
                peak = peaks.setdefault(ident, [0,0,0])
                peak[:] = map(max,peak,[mem,threads,fds])
                complete &= fds >= 0
                if ident in previous:
                    delta = [b-a for a,b in zip(previous[ident],current[ident])]
                    complete &= min(delta)>=0
                    counts = totals.setdefault(role,[0]*len(delta))
                    counts[:] = [v+d for v,d in zip(counts,delta)]
            now = time.monotonic()
            complete &= (len(current)==len(roles) and now-last<3 and
                         (not steps or current.keys()==previous.keys()))
            previous,last = current,now
            steps += 1
            if now-began>=args.seconds:
                break
            time.sleep(min(1,max(0,began+args.seconds-now)))
    hours = (now-began)/3600
    def rates(row):
        return dict(cpu_s=row[0]/1e9/hours,interrupt_wakeups=row[1]/hours,
                    written_bytes=row[2]/hours,energy_nj=row[3]/hours,package_wakeups=row[4]/hours)
    return dict(build=build,host=[platform.mac_ver()[0],platform.machine(),
                subprocess.check_output(['sysctl','-n','hw.model'],text=True).strip(),
                int(subprocess.check_output(['sysctl','-n','hw.memsize']))],
                scenario=args.scenario,condition=args.condition,scope='app' if app else 'core',
                complete=complete and bool(totals),duration_s=now-began,warmup_s=args.warmup,
                samples=steps,peaks=[dict(role=k[2],physical_bytes=v[0],threads=v[1],fds=v[2])
                for k,v in peaks.items()],roles={k:rates(v) for k,v in totals.items()},
                per_hour=rates([sum(v[i] for v in totals.values()) for i in range(5)]))


if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    group=parser.add_mutually_exclusive_group(required=True)
    group.add_argument('--app',type=Path)
    group.add_argument('--core',type=Path)
    group.add_argument('--compare',nargs='+',type=Path)
    parser.add_argument('--scenario',choices=MODES,default='disabled')
    parser.add_argument('--condition',help='test rig, power, battery and thermal condition code')
    parser.add_argument('--seconds',type=int,default=1800)
    parser.add_argument('--warmup',type=int,default=300)
    args=parser.parse_args()
    if args.seconds < 1 or args.warmup<0 or (args.core and args.scenario!='disabled'):
        parser.error('invalid scenario or duration')
    report=compare([json.loads(p.read_text()) for p in args.compare]) if args.compare else measure(args)
    print(json.dumps(report,ensure_ascii=False))
