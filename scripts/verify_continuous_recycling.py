#!/usr/bin/env python3
"""S2. Synthetic Opus publishers -> recovery Journal -> Core + quota worker.

Run from the repository root on macOS with ffmpeg on PATH:
    python3 scripts/verify_continuous_recycling.py target/release/loppi-core
    python3 scripts/verify_continuous_recycling.py target/release/loppi-core --seconds 20

The default is the full 30-minute run. Shorter runs only check this harness.
Capture is disabled. Synthetic Opus and manifests are published to two
pre-registered late sessions. Only Core modifies SQLite after launch. This
exercises Journal import and storage maintenance, not the audio devices.
JSONL contains no media or absolute paths.
"""
import argparse
import contextlib
import fcntl
import hashlib
import json
import math
import os
from pathlib import Path
import random
import shutil
import sqlite3
import subprocess
import tempfile
import time
import uuid

from test_upgrade_lifecycle import rpc, wait_status

SOURCES = ('microphone', 'system')
SIZE = 30000
FRAMES = 240000
N = 4000
WATERMARK = N * SIZE
QUOTA = WATERMARK + 4 * 1024**2


def emit(**values):
    print(json.dumps(values, separators=(',', ':')), flush=True)


def opus(hz):
    # Vary only the comment so the decoded audio still has 240,000 frames.
    length = 200
    for _ in range(8):
        data = subprocess.check_output([
            'ffmpeg', '-loglevel', 'error', '-f', 'lavfi', '-i',
            f'sine=frequency={hz}:duration=5:sample_rate=48000', '-ac', '1',
            '-c:a', 'libopus', '-b:a', '44000', '-vbr', 'off', '-metadata',
            'comment='+'a'*length, '-f', 'opus', 'pipe:1'])
        if len(data) == SIZE:
            return data
        length += SIZE-len(data)
    raise ValueError('fixed size fixture unavailable')


@contextlib.contextmanager
def instance(core, d, version, normal=False):
    env = {k: v for k, v in os.environ.items() if not k.startswith('LOPPI_')}
    env.update(LOPPI_DATA_DIR=str(d), LOPPI_TEST_PARENT_PID=str(os.getpid()))
    mode = ['--handoff', 'normal'] if normal else ['--on-demand']
    p = subprocess.Popen([core, 'serve', *mode], env=env, stdout=subprocess.DEVNULL)
    try:
        state = wait_status(d, version)['state']
        assert not state['enabled_intent']
        assert not rpc(d, version, dict(type='lifecycle', action='inspect'))['allow_capture']
        yield
    finally:
        try:
            if p.poll() is None:
                rpc(d, version, dict(type='quit'))
                p.wait(timeout=15)
        finally:
            if p.poll() is None:
                p.terminate()
                p.wait(timeout=5)


def seed(d, db, uid, blobs):
    end = int(time.time()*1000)-4*3600000
    start = end-N//2*5000
    for src in SOURCES:
        media = d/'media'/src
        media.mkdir(parents=True, exist_ok=True)
        session = uid()
        db.execute("INSERT INTO recording_sessions VALUES(?,?,?,?,?,'closed')",
                   (session, src, start, end, end))
        for i in range(N//2):
            bid = uid()
            ts = start + i*5000
            path = f'media/{src}/{bid}.opus'
            (d/path).write_bytes(blobs[src])
            db.execute("""INSERT INTO audio_blocks
               (id,session_id,source,started_ms,ended_ms,sample_start,frames,bytes,
                media_path,retention_decision,analysis_state,speech_active)
               VALUES(?,?,?,?,?,?,240000,30000,?,'retain_speech_v2','complete',1)""",
               (bid, session, src, ts, ts+5000, i*FRAMES, path))
            if i%4 == 3:
                jid = uid()
                db.execute("""INSERT INTO coarse_jobs(id,block_id,session_id,source,
                   start_sample,end_sample,started_ms,ended_ms,state)
                   VALUES(?,?,?,?,?,?,?,?,'complete')""",
                   (jid, bid, session, src, (i-3)*80000, (i+1)*80000, ts-15000, ts+5000))
                db.execute("INSERT INTO coarse_segments VALUES(?,?,?,?,?,?,'fixture','fixture')",
                           (jid, bid, session, src, ts-15000, ts+5000))
    for t in range(start, end, 900000):
        db.execute("""INSERT INTO candidate_windows(id,started_ms,ended_ms,input_hash,state)
                    VALUES(?,?,?,'v','complete')""", (uid(), t, min(end, t+900000)))
    db.execute("UPDATE candidate_scan_state SET from_ms=?", (end,))
    db.execute("UPDATE capture_guard SET audio_limit_bytes=?,audio_quota_reached=0,recycle_audio=1", (QUOTA,))
    old = [x[0] for x in db.execute("SELECT media_path FROM audio_blocks ORDER BY started_ms,id")]
    anchor = int(time.time()*1000) - 2*3600000
    run = uid()
    sessions = []
    for src in SOURCES:
        sid = uid()
        sessions.append(dict(id=sid, run_id=run, source=src, wall_anchor_ms=anchor,
                             monotonic_anchor_ns=0, generation=0))
        db.execute("INSERT INTO recording_sessions VALUES(?,?,?,?,?,'closed')",
                   (sid, src, anchor, anchor, anchor+1800000))
        db.execute("INSERT INTO session_clock VALUES(?,?,?,0)", (sid, run, anchor))
        db.execute("INSERT INTO session_generation VALUES(?,0)", (sid,))
        db.execute("INSERT INTO ingestion_pending_sessions VALUES(?)", (sid,))
        root = d/'ingestion'/sid
        root.mkdir(parents=True)
        # Keep the closed session registered while its late publisher has work.
        (root/'publisher.active').touch()
    db.commit()
    return sessions, old


def publish(d, session, tick, blob, bid):
    root = d/'ingestion'/session['id']
    media = d/'media'/session['source']/(bid+'.opus')
    with media.with_suffix('.pending').open('xb') as f:
        f.write(blob)
        f.flush()
        os.fsync(f.fileno())
    media.with_suffix('.pending').rename(media)
    t = session['wall_anchor_ms'] + tick*5000
    entry = dict(version=1, id=bid, session=session, started_ms=t, ended_ms=t+5000,
                 kind=dict(kind='block', sample_start=tick*FRAMES, frames=FRAMES,
                           digital_silence=False, bytes=len(blob), sha256=hashlib.sha256(blob).hexdigest()))
    fd = os.open(root, os.O_RDONLY)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        tmp = root/(bid+'.writing')
        with tmp.open('x') as f:
            json.dump(entry, f)
            f.flush()
            os.fsync(f.fileno())
        tmp.rename(root/(bid+'.ready'))
        os.fsync(fd)
    finally:
        os.close(fd)


def stats(data):
    a = sorted(data)
    return dict(n=len(a), p50=a[math.ceil(.50*len(a))-1], p95=a[math.ceil(.95*len(a))-1],
                p99=a[math.ceil(.99*len(a))-1], maximum=a[-1])


def run(core, seconds):
    if not __debug__:
        raise RuntimeError('verification requires Python assertions')
    if shutil.disk_usage('/tmp').free < 3 * 1024**3:
        raise RuntimeError('insufficient free space for the isolated fixture')
    build = json.loads(subprocess.check_output([core, '--build-info']))
    version = build['protocol_version']
    assert version == 30 and build['component'] == 'core'
    rng = random.Random(20261227)

    def uid():
        return str(uuid.UUID(int=rng.getrandbits(128), version=4))

    blobs = {s: opus(hz) for s, hz in zip(SOURCES, (720, 960))}
    emit(build=build, core_digest=hashlib.sha256(core.read_bytes()).hexdigest(),
         seconds=seconds, old=N, quota=QUOTA, watermark=WATERMARK, seed=20261227)
    with tempfile.TemporaryDirectory(dir='/tmp', prefix='loppi-s2-') as tmp:
        d = Path(tmp)
        path = d/'loppi.sqlite'
        with instance(core, d, version):
            pass
        with contextlib.closing(sqlite3.connect(path)) as db:
            sessions, old = seed(d, db, uid, blobs)
            transcripts = set(db.execute('SELECT * FROM coarse_segments'))
        start = time.monotonic()
        emit(start_epoch=round(time.time(), 3))
        total = seconds//5
        tick = 0
        times = []
        lags = []
        current = {}
        ids = set()
        # Time starts with publication and includes ingestion and up to one
        # polling interval. The fixed idle gap between bursts is excluded.
        episodes = []
        busy = start
        releases = 0
        below = None
        deadline = start + seconds
        with instance(core, d, version, True), contextlib.closing(
            sqlite3.connect(path.as_uri()+'?mode=ro', uri=True, isolation_level=None)) as db:
            while time.monotonic() < deadline:
                now = time.monotonic()
                if tick < total and now >= start+5*tick:
                    if busy is None:
                        busy = now
                    for s in sessions:
                        bid = uid()
                        ids.add(bid)
                        publish(d, s, tick, blobs[s['source']], bid)
                        current[bid] = time.monotonic()
                    emit(tick=tick, published_s=round(time.monotonic()-start,3))
                    tick += 1
                t0 = time.monotonic()
                state = rpc(d, version, dict(type='status'))['state']
                t = time.monotonic()
                times.append(round((t-t0)*1000,3))
                assert not state['enabled_intent']
                assert not state['storage_paused'] and not state['storage']['audio_quota_reached']
                for bid in list(current):
                    if db.execute("SELECT 1 FROM audio_blocks WHERE id=?", (bid,)).fetchone():
                        lags.append(round(1000*(time.monotonic()-current.pop(bid)),3))
                n = db.execute("""SELECT count(*) FROM media_deletion_jobs
                          WHERE completed_ms IS NOT NULL AND recycle_bytes>0""").fetchone()[0]
                used = state['audio_used_bytes']
                if busy is not None and not current and used < WATERMARK and n>=tick*2+1:
                    below = below or t-start
                    episodes.append((n-releases, t-busy))
                    emit(release_count=n, elapsed_s=round(t-start,3), busy_s=round(t-busy,3), used=used)
                    busy = None
                    releases = n
                if len(times)%20 == 0:
                    emit(elapsed_s=round(t-start,3), imported=tick*2-len(current), receipts=n, used=used,
                         phase=state['storage'].get('recycling_phase'), gaps=db.execute(
                         'SELECT count(*) FROM media_gaps').fetchone()[0])
                time.sleep(max(0,min(.25,deadline-time.monotonic(),start+5*tick-time.monotonic())))
            elapsed = time.monotonic()-start
            for s in sessions:
                (d/'ingestion'/s['id']/'publisher.active').unlink()
        with contextlib.closing(sqlite3.connect(path.as_uri()+'?mode=ro', uri=True)) as db:
            count, size = db.execute("""SELECT count(*),sum(recycle_bytes) FROM media_deletion_jobs
                      WHERE completed_ms IS NOT NULL AND recycle_bytes>0""").fetchone()
            removed = [r[0] for r in db.execute(
                'SELECT media_path FROM media_deletion_jobs WHERE recycle_bytes>0 ORDER BY rowid')]
            imported = {r[0] for r in db.execute('SELECT id FROM audio_blocks WHERE session_id IN (?,?)',
                         tuple(s['id'] for s in sessions))}
            assert len(transcripts) == N//4 and transcripts.issubset(db.execute('SELECT * FROM coarse_segments'))
            assert not db.execute('SELECT count(*) FROM media_gaps').fetchone()[0]
            assert not db.execute('SELECT count(*) FROM media_deletion_jobs WHERE completed_ms IS NULL').fetchone()[0]
            assert db.execute('PRAGMA quick_check').fetchone() == ('ok',)
        rate = sum(n for n,_ in episodes)*SIZE/sum(x for _,x in episodes) if episodes else 0
        emit(elapsed_s=round(elapsed,3), tick_count=tick, imported=len(imported), receipts=count, released=size,
             first_below_s=below, throughput_bps=rate, status_ms=stats(times[5:]), import_ms=stats(lags) if lags else None,
             longest_episode_s=max((x for _,x in episodes), default=None), expected_ids=ids==imported,
             oldest_first=removed == old[:count])
        emit(raw_status_ms=times, raw_import_lag_ms=lags)
        assert tick == total and ids==imported and count==1+total*2 and not current and busy is None
        assert size == count*SIZE and removed == old[:count]
        assert all(not (d/p).exists() for p in removed)
        assert all((d/p).is_file() for p in old[count:])
        assert rate > 12000 and below <= 60 and stats(times[5:])['p95'] <= 200
        assert all((d/'media'/s['source']).is_dir() for s in sessions)
        emit(passed=True, formal_duration=seconds==1800)


if __name__=='__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('core', type=Path)
    p.add_argument('--seconds', type=int, default=1800)
    args = p.parse_args()
    if not 5 <= args.seconds <= 1800 or args.seconds % 5 != 0:
        p.error('--seconds must be a multiple of 5 from 5 to 1800')
    run(args.core.resolve(), args.seconds)
