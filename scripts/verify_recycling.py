"""macOS production socket quota checks. All sessions and audio are synthetic.
Use --files to include real 5-second Ogg Opus files, generated with ffmpeg.
No capture or cloud processing is enabled.
"""
import math, resource
import argparse, contextlib, json, os, random, sqlite3, subprocess, sys, tempfile, time, uuid
from pathlib import Path
sys.path.insert(0,str(Path('scripts').resolve()))
from test_upgrade_lifecycle import rpc
parser=argparse.ArgumentParser()
parser.add_argument('binary',type=Path)
parser.add_argument('--files',action='store_true')
parser.add_argument('--rounds',type=int,default=3)
parser.add_argument('--rows',type=int,default=36000)
args=parser.parse_args()
core=args.binary.resolve()
build=json.loads(subprocess.check_output([core,'--build-info']))
assert build['component']=='core' and build['protocol_version']>=30
print(json.dumps(build),flush=True)
ver=build['protocol_version']

@contextlib.contextmanager
def instance(d,normal=False):
    env={k:v for k,v in os.environ.items() if not k.startswith('LOPPI_')}
    env.update(LOPPI_DATA_DIR=str(d),LOPPI_TEST_PARENT_PID=str(os.getpid()))
    start=['--handoff','normal'] if normal else ['--on-demand']
    p=subprocess.Popen([core,'serve',*start],env=env,stdout=subprocess.DEVNULL)
    try:
        for _ in range(300):
            if p.poll() is not None: raise RuntimeError("test Core exited")
            if (d/'core.sock').exists(): break
            time.sleep(.05)
        info=rpc(d,ver,{'type':'lifecycle','action':'inspect'})
        assert not info['allow_capture']
        yield
    finally:
        try:
            if p.poll() is None:
                rpc(d,ver,{'type':'quit'})
                p.wait(timeout=12)
        finally:
            if p.poll() is None:
                p.terminate()
                p.wait(timeout=4)

def call(d,op):
    start=time.monotonic()
    resp=rpc(d,ver,{'type':op})
    time_ms=round((time.monotonic()-start)*1000,2)
    out=dict(ms=time_ms,type=resp['type'])
    if op=='status':
        state=resp['state']
        assert not state['enabled_intent']
        out.update(used=state['audio_used_bytes'],quota=state['storage']['audio_quota_reached'],
                   paused=state['storage_paused'],can_recycle=state['storage'].get('can_recycle'))
    return out

def init(d):
    with instance(d): assert call(d,'status')['used']==0
def seed_audio(db,n):
    # Dual 48 kHz, 5s, 30kB/block, closed sessions. All work is complete.
    rng=random.Random(20261227)
    uid=lambda: str(uuid.UUID(int=rng.getrandbits(128),version=4))
    end=int(time.time()*1000)-3*3600000
    start=end-n//2*5000
    for src in ['microphone','system']:
        sid=uid()
        db.execute("INSERT INTO recording_sessions VALUES(?,?,?,?,?,'closed')",(sid,src,start,end,end))
        for i in range(n//2):
            bid=uid()
            t=start+i*5000
            db.execute("""INSERT INTO audio_blocks (id,session_id,source,started_ms,ended_ms,sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active)
             VALUES(?,?,?,?,?,?,240000,30000,?,'retain_speech_v2','complete',1)""",(bid,sid,src,t,t+5000,i*240000,f'media/{src}/{bid}.opus'))
            if i%4==3:
                jid=uid()
                db.execute("""INSERT INTO coarse_jobs(id,block_id,session_id,source,start_sample,end_sample,started_ms,ended_ms,state)
                    VALUES(?,?,?,?,?,?,?,?,'complete')""",(jid,bid,sid,src,(i-3)*80000,(i+1)*80000,t-15000,t+5000))
                db.execute("INSERT INTO coarse_segments VALUES(?,?,?,?,?,?,'fixture','fixture')",(jid,bid,sid,src,t-15000,t+5000))
    for t in range(start,end,900000):
        db.execute("INSERT INTO candidate_windows(id,started_ms,ended_ms,input_hash,state) VALUES(?,?,?,'v','complete')",(uid(),t,min(t+900000,end)))
    db.execute("UPDATE candidate_scan_state SET from_ms=?",(end,))
    db.execute("UPDATE capture_guard SET audio_limit_bytes=?,audio_quota_reached=1,recycle_audio=1",(30000*n,))
    db.commit()

def opus():
    # Pad the comment in an encoded stream. File size and accounted size must match.
    length=200
    for _ in range(8):
        blob=subprocess.check_output(['ffmpeg','-loglevel','error','-f','lavfi','-i',
            'sine=frequency=720:duration=5:sample_rate=48000','-ac','1',
            '-c:a','libopus','-b:a','44000','-vbr','off','-metadata','comment='+'a'*length,'-f','opus','pipe:1'])
        if len(blob)==30000:
            return blob
        length+=30000-len(blob)
    raise ValueError('cannot prepare fixed-size test file')

def verify(n, files):
    assert n >= 2520 and n % 8 == 0
    with tempfile.TemporaryDirectory(prefix='loppi-recycle-',dir='/tmp') as path:
        d=Path(path)
        init(d)
        with contextlib.closing(sqlite3.connect(d/'loppi.sqlite')) as db:
            seed_audio(db,n)
            expected=1+max(4*1024**2,min(n*300,128*1024**2))//30000
            oldest=[p for p, in db.execute('SELECT media_path FROM audio_blocks ORDER BY started_ms,id LIMIT ?', (expected+1,))]
            if files:
                blob=opus()
                for src in ('microphone','system'):
                    (d/'media'/src).mkdir(parents=True,exist_ok=True)
                for p, in db.execute('SELECT media_path FROM audio_blocks'):
                    (d/p).write_bytes(blob)
        def cpu():
            r=resource.getrusage(resource.RUSAGE_CHILDREN)
            return r.ru_utime+r.ru_stime
        t0=time.monotonic()
        start=cpu()
        first=cleared=None
        timings=[]
        with instance(d,True):
            while time.monotonic()-t0 < 60:
                tick=time.monotonic()
                status=rpc(d,ver,{'type':'status'})['state']
                t=time.monotonic()
                timings.append(round((t-tick)*1000,3))
                assert not status['enabled_intent']
                if first is None and status['storage'].get('last_released_ms') is not None:
                    first=t-t0
                if cleared is None and not status['storage']['audio_quota_reached']:
                    cleared=t-t0
                time.sleep(.25)
        wall=time.monotonic()-t0
        pct=100*(cpu()-start)/wall
        with contextlib.closing(sqlite3.connect(d/'loppi.sqlite')) as db:
            receipts,total=db.execute("SELECT count(*),sum(recycle_bytes) FROM media_deletion_jobs WHERE recycle_bytes>0 AND completed_ms IS NOT NULL").fetchone()
            removed=set(p for p, in db.execute("SELECT media_path FROM media_deletion_jobs WHERE recycle_bytes>0"))
            assert db.execute('SELECT count(*) FROM coarse_segments').fetchone()[0]==n//4
            assert not db.execute("SELECT count(*) FROM media_deletion_jobs WHERE completed_ms IS NULL").fetchone()[0]
        # Keep the launch interval in CPU, first receipt and recovery timing.
        # Report ordinary Status latency separately after five warmup calls.
        warmup,timings=timings[:5],timings[5:]
        ordered=sorted(timings)
        p50,p95,p99=(ordered[math.ceil(p*len(ordered))-1] for p in (.50,.95,.99))
        print(json.dumps(dict(n=n,files=files,receipts=receipts,bytes=total,first_s=first,cleared_s=cleared,cpu_pct=pct,
            warmup_ms=warmup,status_n=len(timings),status_p50_ms=p50,status_p95_ms=p95,
            status_p99_ms=p99,status_max_ms=ordered[-1],errors=0,final=status['storage'],status_ms=timings)),flush=True)
        assert first is not None and first<=10 and cleared is not None and cleared<=60
        assert receipts==expected and total==expected*30000 and removed==set(oldest[:-1])
        assert status['audio_used_bytes']==(n-expected)*30000 and not status['storage_paused']
        if files: assert all(not (d/p).exists() for p in removed) and (d/oldest[-1]).is_file()
        assert len(timings)>=200 and p95<=200 and (n!=36000 or pct<10)
for _ in range(args.rounds):
    verify(args.rows,args.files)
