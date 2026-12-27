"""Isolated 0.1.30 to 0.1.31 Store upgrade, without capture or cloud."""
import argparse
import contextlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import time

from test_upgrade_lifecycle import wait_status, rpc


def start(binary, root):
    env = {k: v for k, v in os.environ.items() if not k.startswith('LOPPI_')}
    env.update(LOPPI_DATA_DIR=str(root), LOPPI_TEST_PARENT_PID=str(os.getpid()))
    return subprocess.Popen([binary,'serve','--on-demand'],env=env,stdout=subprocess.DEVNULL,
                            stderr=subprocess.PIPE,stdin=subprocess.DEVNULL)


def run(binary, root, protocol):
    t = time.monotonic()
    proc = start(binary, root)
    try:
        reply = wait_status(root,protocol)
        elapsed = (time.monotonic()-t)*1000
        assert not rpc(root,protocol,dict(type='lifecycle',action='inspect'))['allow_capture']
        # Status / Lifecycle stay available to the other release during handoff.
        other = 29 if protocol==30 else 30
        assert rpc(root,other,dict(type='status'))['type']=='status'
        assert rpc(root,other,dict(type='lifecycle',action='inspect'))['build']['protocol_version']==protocol
        wal = root/'loppi.sqlite-wal'
        result = dict(first_status_ms=round(elapsed,3),wal_bytes=wal.stat().st_size if wal.exists() else 0)
        rpc(root,protocol,dict(type='quit'))
        assert proc.wait(timeout=12)==0
        return reply['state'],result
    finally:
        if proc.poll() is None:
            proc.terminate()
            proc.wait(timeout=5)
        proc.stderr.close()


def exercise(old, new, interrupt):
    with tempfile.TemporaryDirectory(prefix='loppi-version-',dir='/tmp') as tmp:
        d=Path(tmp)
        database=d/'loppi.sqlite'
        run(old,d,29)
        with contextlib.closing(sqlite3.connect(database)) as db:
            db.executescript("""
                UPDATE service_state SET paused_intent=1,enabled_intent=0;
                UPDATE recording_schedule SET enabled=1,start_minute=550,stop_minute=1099;
                UPDATE recording_schedule_days SET weekday_mask=31;
                UPDATE capture_guard SET recycle_audio=0;
                UPDATE cloud_queues SET paused=1;
                INSERT INTO people VALUES('p','fixture',1,1);
                INSERT INTO cloud_tasks(id,provider,target_kind,target_id,target_version,model_id,
                  processor_version,started_ms,ended_ms,state,created_ms,updated_ms)
                  VALUES('held','llm','candidate','w','v','m','p',0,5000,'processing',0,0);
                INSERT INTO candidate_windows(id,started_ms,ended_ms,input_hash,state)
                  VALUES('w',0,5000,'v','processing');
            """)
            if interrupt:
                db.executescript("""CREATE TRIGGER stop_migration BEFORE INSERT ON core_migrations
                    WHEN NEW.name='queue_admission_v1'
                    BEGIN SELECT RAISE(ABORT,'test_store_rejection'); END;""")
        initial=database.stat().st_size
        if interrupt:
            proc=start(new,d)
            try:
                _,err=proc.communicate(timeout=15)
                assert proc.returncode and b'test_store_rejection' in err
            finally:
                if proc.poll() is None:
                    proc.terminate()
                    proc.wait(timeout=5)
            with contextlib.closing(sqlite3.connect(database)) as db:
                assert 'possible_charges' not in {r[1] for r in db.execute('PRAGMA table_info(cloud_tasks)')}
                assert 'intent_revision' not in {r[1] for r in db.execute('PRAGMA table_info(cloud_queues)')}
                db.execute('DROP TRIGGER stop_migration')
                db.commit()
        runs=[]
        for _ in range(2):
            state,stats=run(new,d,30)
            assert state['paused_intent'] and not state['enabled_intent']
            assert not state['storage']['recycle_audio']
            with contextlib.closing(sqlite3.connect(database)) as db:
                assert db.execute("SELECT count(*) FROM people WHERE id='p'").fetchone()==(1,)
                assert db.execute("SELECT count(*) FROM cloud_queues WHERE paused=1").fetchone()==(2,)
                assert db.execute("SELECT enabled,start_minute,stop_minute FROM recording_schedule").fetchone()==(1,550,1099)
                assert db.execute("SELECT weekday_mask FROM recording_schedule_days").fetchone()==(31,)
                assert db.execute("SELECT possible_charges FROM cloud_tasks WHERE id='held'").fetchone()==(1,)
                assert db.execute("PRAGMA integrity_check").fetchone()==('ok',)
            runs.append(stats)
        print(json.dumps(dict(interrupt=interrupt,growth_bytes=database.stat().st_size-initial,runs=runs)),flush=True)


if __name__=='__main__':
    parser=argparse.ArgumentParser()
    parser.add_argument('baseline',type=Path)
    parser.add_argument('candidate',type=Path)
    opts=parser.parse_args()
    for binary,version in ((opts.baseline,'0.1.30'),(opts.candidate,'0.1.31')):
        info=json.loads(subprocess.check_output([binary,'--build-info']))
        assert info['component']=='core' and info['version']==version
        print(json.dumps(info),flush=True)
    for interrupt in (False, True):
        for _ in range(3):
            exercise(opts.baseline,opts.candidate,interrupt)
