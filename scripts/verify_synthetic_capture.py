#!/usr/bin/env python3
"""S3 isolated audio integration lab on macOS. No device, notifications or cloud.

Builds a private copy in build/ using cached cargo dependencies. Run only from
the repository root after a debug build and an Apple Silicon developer build.
The producer replaces Device::open, leaving capture buffers, clock conversion,
Opus writer, journal, ingestion, VAD, recognition and search IPC intact. This is
supplemental integration evidence, not a measurement of an installed GUI.

Prerequisites: cargo build -p loppi-core, a local Apple Silicon dev package,
macOS Meijia voice and ffmpeg. All PCM and test databases are ephemeral.

Run python3 scripts/verify_synthetic_capture.py with one mode at a time.
  callbacks     Use the production ring and real wall-clock pauses. Emits CSV.
  replay        Use the unmodified packaged Core with no capture intent.
  build         Build the isolated, device-free test executable for the next modes.
  voice         Run 5 warm-up and 200 measured phrases per source by default.
  warning       Same, with memory pressure raised to at least warning level.
  resident      Retry a load while real speech recognition continues.
  pressure      Hold Critical for 40 seconds, then observe recovery and rechecks.
  episode       Block one source for ten minutes. The other supplies valid silence.
  heal          Explicitly retry the source at 106 seconds, before notification.
  build-faults  Add per-source test gates for the next two modes only.
  cycles        Run 30 independent interruptions of one active synthetic source.
  delays        Exercise permission, sealing, indexing and model failures.

Executable builds are private to build/integration031/capture. Run each build
after changing product code. Redirect JSONL or CSV to a distinct output file.
"""
import argparse
import array
import concurrent.futures
import contextlib
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile
import time
import uuid
from test_upgrade_lifecycle import rpc, wait_status

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / 'build/integration031/capture'
HELPER = ROOT / 'target/aarch64-apple-darwin/release/bundle/macos/loppi.app/Contents/Library/LoginItems/LoppiCore.app/Contents'
CORE = OUT / 'synthetic-core'
FAULT_CORE = OUT / 'fault-core'
SOURCES = ('microphone', 'system')
PHRASES = dict(microphone='今天下午开会', system='明天早上出发')


def callbacks():
    target = ROOT / 'target/debug/deps'
    source = ROOT / 'scripts/verify_synthetic_capture_callbacks.rs'
    executable = OUT / 'check-callbacks'
    OUT.mkdir(parents=True, exist_ok=True)
    command = ['rustc', '--edition=2024', '-O', '-L', 'dependency=' + str(target)]
    for dep in ('rtrb', 'serde'):
        library = max(target.glob(f'lib{dep}-*.rlib'), key=lambda path: path.stat().st_mtime)
        command.extend(['--extern', dep + '=' + str(library)])
    subprocess.run([*command, source, '-o', executable], check=True)
    subprocess.run([executable], check=True)


def build(faults=False, optimized_sha=False):
    OUT.mkdir(parents=True, exist_ok=True)
    if optimized_sha:
        optimized = OUT / 'model-deps'
        subprocess.run(
            ['cargo', 'build', '-p', 'sha2@0.10.9', '--locked', '--offline',
             '--profile', 'dev', '--jobs', '2'],
            check=True,
            env=os.environ | {'CARGO_TARGET_DIR': str(optimized), 'CARGO_PROFILE_DEV_OPT_LEVEL': '3'},
        )
    # Mirror only source and immutable manifests, never the project data directory.
    mirror = OUT / ('mirror-fault' if faults else 'mirror-synthetic')
    src = mirror / 'crates/loppi-core/src'
    shutil.copytree(ROOT / 'crates/loppi-core/src', src, dirs_exist_ok=True)
    (mirror / 'config').mkdir(exist_ok=True)
    shutil.copy2(ROOT / 'config/models.lock.json', mirror / 'config')
    path = src / 'record.rs'
    code = path.read_text()
    start = code.index('    fn open(source: AudioSource)')
    end = code.index('    fn receiver(', start)
    producer = r"""
    fn open(source: AudioSource) -> Result<Self, String> {
        let dir = std::path::PathBuf::from(std::env::var_os("LOPPI_DATA_DIR").unwrap());
        let kind = crate::source_name(source);
        if dir.join(format!("deny-{kind}")).exists() {
            return Err("microphone permission unavailable (status 2)".into());
        }
        let bytes = std::fs::read(dir.join(format!("{kind}.pcm"))).unwrap();
        let channels = if source == AudioSource::Microphone {1} else {2};
        let pcm: Vec<f32> = bytes.chunks_exact(4).map(|t| f32::from_le_bytes(t.try_into().unwrap())).collect();
        assert_eq!(pcm.len(), 240000);
        let (mut sender, receiver) = capture::channel(48000, channels)?;
        let stall = dir.join(format!("stall-{kind}")).exists();
        let (start, when) = (ClockAnchor::now()?, Instant::now());
        std::fs::write(dir.join(format!("{kind}.start")), start.wall_ms.to_string()).unwrap();
        std::thread::spawn(move || {
            if stall { loop {std::thread::sleep(Duration::from_secs(1));} }
            let mut frame = 0u64;
            let mut packet = [0.0f32; 2048];
            let mut sizes = [64usize,128,256,480,1024].into_iter().cycle();
            loop {
                let count = sizes.next().unwrap();
                for i in 0..count {
                    let value = pcm[(frame as usize+i)%pcm.len()];
                    for ch in 0..channels { packet[i*channels+ch] = value; }
                }
                let nanos = frame * 1000000000 / 48000;
                frame += count as u64;
                let at = when + Duration::from_nanos(frame * 1000000000 / 48000);
                std::thread::sleep(at.saturating_duration_since(Instant::now()));
                if !sender.enqueue(&packet[..count*channels], 48000, channels,
                    Some(start.monotonic_ns+nanos as i64), |v| v) {break;}
            }
        });
        Ok(Self::Synthetic(receiver))
    }

"""
    code = code[:start] + producer + code[end:]
    if faults:
        code = code.replace('let count = sizes.next().unwrap();', """
                if dir.join(format!("stall-{kind}")).exists() {
                    loop {std::thread::sleep(Duration::from_secs(1));}
                }
                let count = sizes.next().unwrap();""")
        code = code.replace('persist_input(directory, &mut persist, input)?;', """
                let dir = std::path::PathBuf::from(std::env::var_os("LOPPI_DATA_DIR").unwrap());
                let gate = dir.join(format!("seal-{}",crate::source_name(source)));
                while block && gate.exists() {
                    std::thread::sleep(Duration::from_millis(20));
                }
                persist_input(directory, &mut persist, input)?;""")
    # Enable the existing Synthetic enum variant and its match arms only.
    prefix, tests = code.split('#[cfg(test)]\nmod tests', 1)
    assert prefix.count('#[cfg(test)]') == 4
    path.write_text(prefix.replace('#[cfg(test)]', '') + '#[cfg(test)]\nmod tests' + tests)
    path = src / 'main.rs'
    code = path.read_text()
    safety = r'''
    assert!(std::env::var_os("LOPPI_TEST_PARENT_PID").is_some());
    let dir = std::env::var("LOPPI_DATA_DIR").unwrap();
    assert!(dir.starts_with("/tmp/loppi-s3-") && std::path::Path::new(&dir).join("fixture").is_file());
    assert!(matches!(std::env::args().nth(1).as_deref(),Some("serve"|"capture-source")));
'''
    code = code.replace('fn main() {', 'fn main() {' + safety, 1)
    code = code.replace('    assets.verify(false)?;', """
    // The timestamp brackets the cost of verifying the immutable model.
    if let Some(dir) = std::env::var_os("LOPPI_DATA_DIR") {
        std::fs::write(std::path::PathBuf::from(dir).join("speech-admitted"), now_ms()?.to_string()).unwrap();
    }
    assets.verify(false)?;""", 1)
    if faults:
        code = code.replace('    let paths = match ingestion::pending(directory, session, closed) {', """
    if directory.join(format!("ingest-{session}")).is_file() { return Ok(()); }
    let paths = match ingestion::pending(directory, session, closed) {""")
    assert safety in code
    check = code[code.index('fn check_speech_load('):]
    # Never intercept try_admit or try_speech_check. Time only granted probes.
    assert (check.index('resources.try_speech_check()') < check.index('speech-admitted')
            < check.index('assets.verify(false)?;'))
    path.write_text(code)
    path = src / 'notices.rs'
    code = path.read_text()
    path.write_text(code[:code.index('fn deliver(notice:')] +
                    'fn deliver(_: &AttentionNotice) -> bool { false }\n\n' +
                    code[code.index('pub fn navigation()'):])
    path = src / 'resources.rs'
    code = path.read_text().replace('unsafe { loppi_resource_snapshot(&mut out) };', '''
    unsafe { loppi_resource_snapshot(&mut out) };
    let dir=crate::data_dir().unwrap();
    if dir.join("warning").exists() {out.memory_pressure = out.memory_pressure.max(1);}
    if dir.join("pressure").exists() {out.memory_pressure = 2;}''')
    code = code.replace('let s = self.state.lock().unwrap();\n        let voice_deferred', '''
        let mut actual = Native::default();
        unsafe { loppi_resource_snapshot(&mut actual) };
        let s = self.state.lock().unwrap();
        let voice_deferred''')
    code = code.replace('"os":s.os,', '"os":s.os,"actual_os":actual,')
    # Inject only the observed OS level. The governor owns its initial mode.
    path.write_text(code)
    assert 'actual_os' in code and 'let mut actual = Native::default()' in code
    target = ROOT / 'target/debug'
    latest = lambda paths: max(paths, key=lambda p: p.stat().st_mtime)
    meta = latest(p for p in target.glob('.fingerprint/loppi-core-*/bin-loppi-core.json')
                  if list((target / 'deps').glob('loppi_core-' + p.parent.name.split('-')[-1])))
    args = ['rustc', '--edition=2024', '--crate-name', 'fixture_core', '-Awarnings', '-C', 'debuginfo=0',
            '-L', 'dependency=' + str(target / 'deps'), '-o', str(FAULT_CORE if faults else CORE), str(src / 'main.rs')]
    identity = json.loads(meta.read_bytes())
    deps = {name: h for _, name, _, h in identity['deps']}
    for name, h in deps.items():
        if name == 'build_script_build':
            continue
        candidates = list(target.glob('.fingerprint/*/lib-' + name))
        fingerprint = next((p for p in candidates if bytes.fromhex(p.read_text()) == h.to_bytes(8, 'little')), None)
        # A concurrent cargo test can refresh the workspace protocol crate.
        if fingerprint is None and name == 'loppi_protocol':
            def compatible(file):
                crate = json.loads(file.with_suffix('.json').read_text())
                return (crate['rustc'] == identity['rustc'] and crate['profile'] == identity['profile']
                        and all(deps.get(key, digest) == digest for _, key, _, digest in crate['deps'] if key != 'build_script_build'))
            fingerprint = latest(p for p in candidates if compatible(p))
        assert fingerprint, f'Debug dependency {name} is stale. Build loppi-core first.'
        suffix = fingerprint.parent.name.split('-')[-1]
        lib = target / 'deps' / ('lib' + name + '-' + suffix + '.rlib')
        if name == 'sha2' and optimized_sha:
            [lib] = (optimized / 'debug/deps').glob('libsha2-*.rlib')
            original = json.loads(fingerprint.with_suffix('.json').read_text())
            [candidate] = (optimized / 'debug/.fingerprint').glob('sha2-*/lib-sha2.json')
            current = json.loads(candidate.read_text())
            assert all(original[k] == current[k] for k in ('features', 'rustc', 'path', 'target'))
            args.extend(['-L', 'dependency=' + str(lib.parent)])
        assert lib.is_file(), name
        args.extend(['--extern', name + '=' + str(lib)])
    for output in target.glob('build/*/output'):
        for entry in output.read_text().splitlines():
            if entry.startswith('cargo:rustc-link-search=native='):
                link = entry.split('=', 1)[1]
                if Path(link[7:]).is_dir():
                    args.extend(['-L', link])
    for entry in latest(target.glob('build/loppi-core-*/output')).read_text().splitlines():
        if entry.startswith('cargo:rustc-link-lib='):
            args.extend(['-l', entry.split('=', 1)[1]])
    worker = OUT / 'loppi-worker'
    if not worker.exists():
        worker.symlink_to(HELPER / 'MacOS/loppi-worker')
    subprocess.run(args, check=True, env=os.environ | {'MACOSX_DEPLOYMENT_TARGET': '13.0'})


def emit(**metrics):
    print(json.dumps(metrics, separators=(',', ':')), flush=True)


@contextlib.contextmanager
def running(data, capture=True, core=CORE, models=None):
    assert str(data).startswith('/tmp/loppi-s3-') and (data / 'fixture').is_file()
    if capture:
        assert core in (CORE, FAULT_CORE) and not core.is_symlink()
        assert all((data / (source + '.pcm')).is_file() for source in SOURCES)
    env = {k: v for k, v in os.environ.items() if not k.startswith('LOPPI_')}
    env.update(LOPPI_DATA_DIR=str(data), LOPPI_TEST_PARENT_PID=str(os.getpid()),
               LOPPI_MODEL_ROOT=str(models or HELPER / 'Resources/models'))
    args = ['serve', '--handoff', 'capture' if capture else 'normal']
    process = subprocess.Popen([core, *args], env=env, stdin=subprocess.DEVNULL,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        state = wait_status(data, 30)
        assert state['type'] == 'status'
        yield lambda op, **kwargs: rpc(data, 30, dict(type=op, **kwargs))
    finally:
        if process.poll() is None:
            with contextlib.suppress(OSError, ValueError):
                rpc(data, 30, dict(type='quit'))
            try:
                process.wait(timeout=12)
            except subprocess.TimeoutExpired:
                process.terminate()
                process.wait(timeout=4)


def read_only(data):
    database = (data / 'loppi.sqlite').as_uri()
    return contextlib.closing(sqlite3.connect(database + '?mode=ro', uri=True))


def seed(data, core=CORE):
    (data / 'fixture').touch()
    with running(data, False, core) as call:
        assert not call('status')['state']['enabled_intent']
    with contextlib.closing(sqlite3.connect(data / 'loppi.sqlite')) as db:
        db.execute("UPDATE service_state SET enabled_intent=1")
        db.execute("UPDATE cloud_queues SET configured=1,paused=1")
        db.execute("INSERT INTO cloud_credential_refs(provider,account) SELECT provider,'fixture:'||provider FROM cloud_queues")
        db.commit()


def prepare(data, speech=True):
    ending = {}
    for source, phrase in PHRASES.items():
        output = data / (source + '.pcm')
        if speech:
            sound = data / 'speech.aiff'
            subprocess.run(['say', '-v', 'Meijia', '-r', '165', '-o', sound, phrase], check=True)
            raw = subprocess.check_output(['ffmpeg', '-v', 'error', '-i', sound, '-ac', '1', '-ar', '48000', '-f', 'f32le', '-'])
            sound.unlink()
            raw = bytes(48000) + raw
            samples = array.array('f', raw)
            last = max(i for i, v in enumerate(samples) if abs(v) > .006)
            ending[source] = last / 48
            assert len(raw) < 240000 * 4
        else:
            raw = b''
        output.write_bytes(raw.ljust(240000 * 4, b'\x00'))
    return ending


def stats(data):
    a = sorted(data)
    return dict(n=len(a), p50=a[math.ceil(.50 * len(a)) - 1], p95=a[math.ceil(.95 * len(a)) - 1],
                p99=a[math.ceil(.99 * len(a)) - 1], maximum=a[-1])


def now_ms():
    return int(time.time() * 1000)


def voice(n, warmup, warning=False):
    with tempfile.TemporaryDirectory(dir='/tmp', prefix='loppi-s3-') as temp:
        d = Path(temp)
        ending = prepare(d)
        seed(d)
        if warning:
            (d / 'warning').touch()
            (d / 'test-core-version').write_text(hashlib.sha256(CORE.read_bytes()).hexdigest())
            emit(injection='memory_pressure=max(native,1)', thermal='native', warmup=warmup, n=n,
                 fixture_sha256=(d / 'test-core-version').read_text())
        with running(d) as call, read_only(d) as db:
            started = now_ms()
            anchors = {}
            states = None
            first = {}
            mismatch = 0
            latest_summary = -1
            latest_resources = -1
            losses = 0
            timings = {s: [] for s in SOURCES}
            while now_ms() - started < (n + warmup) * 5000 + 210000:
                state = call('status')['state']
                t = now_ms()
                snap = [state[s + '_progress']['stage'] for s in SOURCES]
                if states != snap:
                    emit(elapsed=t - started, stages=snap)
                    states = snap
                for s in SOURCES:
                    anchor = d / (s + '.start')
                    if s not in anchors and anchor.is_file() and anchor.stat().st_size:
                        anchors[s] = int(anchor.read_text())
                if t - started >= (latest_resources + 1) * 1000 and (d / 'diagnostics.json').is_file():
                    latest_resources = (t - started) // 1000
                    resource = json.loads((d / 'diagnostics.json').read_text())['resources']
                    backlog = resource['backlog_lower_bound']
                    for capture in resource['capture']:
                        counters = (capture or {}).get('metrics') or {}
                        losses = max(losses, counters.get('dropped_frames', 0))
                        assert counters.get('first_lost_frame') is None
                    emit(resource_s=latest_resources, mode=resource['mode'], os=resource['os'],
                         actual_os=resource.get('actual_os'), resident=[bool(v) for v in resource['model_pids']],
                         capture_lag_ms=resource['capture_lag_ms'], max_ms=resource['request_max_ms'],
                         vad_ms=backlog['oldest_vad_ms'], coarse_ms=backlog['oldest_coarse_ms'],
                         seconds=backlog['coarse_seconds'], footprint=resource['footprint_bytes'],
                         progress=[None if not p or not p.get('metrics') else
                                    [p['metrics'][k] for k in ('callback_frames', 'accepted_frames', 'dropped_frames', 'first_lost_frame')]
                                    for p in resource['capture']])
                if len(anchors) == 2:
                    result = call('search', query=None, from_ms=max(started - 2000, t - 270000), to_ms=t + 5000, offset=0, limit=150)
                    assert 'hits' in result, result.get('code')
                    t = now_ms()
                    for h in result['hits']:
                        if h['kind'] != 'coarse' or not h['text'].strip():
                            continue
                        s = h['source']
                        k = round((h['started_ms'] - anchors[s]) / 5000)
                        if (s, k) in first or not (0 <= k < n + warmup):
                            continue
                        delta = round(t - anchors[s] - k * 5000 - ending[s])
                        first[s, k] = delta
                        if k >= warmup:
                            timings[s].append(delta)
                        markers = ('今天', '下午', '开会') if s == 'microphone' else ('明天', '早上', '出发')
                        if not any(marker in h['text'] for marker in markers):
                            mismatch += 1
                        emit(source=s, index=k, warmup=k < warmup, latency_ms=delta,
                             length=len(h['text']), match=any(marker in h['text'] for marker in markers))
                if t - started >= (latest_summary + 1) * 15000:
                    latest_summary += 1
                    emit(elapsed=t - started, model=call('models')['state']['phase'],
                         sessions=db.execute("select source,state,count(*) from recording_sessions group by 1,2").fetchall(),
                         blocks=db.execute("select source,analysis_state,count(*) from audio_blocks group by 1,2").fetchall(),
                         gaps=db.execute("select source,reason,count(*) from media_gaps group by 1,2").fetchall(),
                         jobs=db.execute("select source,state,count(*) from coarse_jobs group by 1,2").fetchall(),
                         sounds=len(first))
                if len(first) == 2 * (n + warmup):
                    break
                time.sleep(.15)
            counts = db.execute(
                "SELECT source,count(*),sum(frames),sum(analysis_state='complete') "
                "FROM audio_blocks GROUP BY source"
            ).fetchall()
            gaps = db.execute("select source,reason,count(*),max(ended_ms-started_ms) from media_gaps group by 1,2").fetchall()
            recognized = db.execute(
                'SELECT source, count(*), count(DISTINCT block_id), '
                'sum(text=CASE WHEN source=? THEN ? ELSE ? END) '
                'FROM coarse_segments GROUP BY source',
                ('microphone', PHRASES['microphone'], PHRASES['system'])
            ).fetchall()
            emit(summary=True, marks_mismatch=mismatch, blocks=counts, gaps=gaps,
                 dropped_frames=losses, recognized=recognized)
            for source, values in timings.items():
                if values:
                    emit(source=source, stats=stats(values))
            assert len(first) == 2 * (n + warmup)
            assert not losses and not mismatch and all(r[1] == 'source_start_gap' for r in gaps)
            assert all(stats(v)['p95'] <= 60000 for v in timings.values())


def episode(duration=600, pressure=True, retry=False):
    """Microphone stops publishing callbacks. System keeps valid zero frames."""
    with tempfile.TemporaryDirectory(dir='/tmp', prefix='loppi-s3-') as temp:
        d = Path(temp)
        prepare(d, False)
        seed(d)
        (d / 'stall-microphone').touch()
        if pressure:
            (d / 'pressure').touch()
        base = time.monotonic()
        fault = notice = released = recovered = failure = None
        pressure_end = None
        ids = set()
        previous = None
        with running(d) as call, read_only(d) as db:
            while True:
                now = time.monotonic()
                t = now - base
                if pressure and pressure_end is None and t >= 40:
                    (d / 'pressure').unlink()
                    pressure_end = now
                    emit(pressure_end_s=round(t, 3))
                model = call('models')['state']
                state = call('status')['state']
                stages = [state[s + '_progress']['stage'] for s in SOURCES]
                if model['phase'] == 'ready' and fault is None and stages[0] != 'idle':
                    fault = now
                if fault is not None and failure is None and stages[0] == 'no_samples':
                    failure = now - fault
                rows = db.execute('SELECT kind,id FROM attention_notices').fetchall()
                ids.update(uid for kind, uid in rows if kind == 4)
                if len(ids) > 0 and notice is None and fault is not None:
                    notice = now - fault
                current = (model['phase'], model['speaker_phase'], stages, [r[0] for r in rows], int(t / 15))
                if previous != current:
                    emit(t_s=round(t, 3), model=current[0], speaker=current[1], stages=stages,
                         without_ms=state['microphone_progress']['active_without_progress_ms'],
                         notices=current[3], health=state['system_recording'],
                         blocks=db.execute("select source,count(*) from audio_blocks group by source").fetchall())
                    previous = current
                if fault and not released and now - fault >= duration:
                    (d / 'stall-microphone').unlink()
                    released = time.monotonic()
                    if retry:
                        emit(explicit_retry=call('retry_audio_source', source='microphone')['type'])
                if released and stages[0] in ('saved', 'indexing'):
                    if recovered is None:
                        recovered = now - released
                    if not rows and stages[0] == 'saved':
                        break
                if t > duration + 235:
                    break
                time.sleep(.2)
            healthy_gaps = db.execute(
                "SELECT reason,count(*),max(ended_ms-started_ms) "
                "FROM media_gaps WHERE source='system' GROUP BY reason"
            ).fetchall()
            metrics = db.execute(
                "SELECT count(*),sum(frames),min(started_ms),max(ended_ms),sum(media_path IS NOT NULL) "
                "FROM audio_blocks WHERE source='system'"
            ).fetchone()
            emit(summary=True, fault_s=round(fault - base, 3) if fault else None, failure_s=failure,
                 notice_s=notice, notice_count=len(ids), recovery_s=recovered, healthy_gaps=healthy_gaps,
                 frame_blocks=metrics[0], frames=metrics[1], elapsed_ms=metrics[3] - metrics[2] if metrics[2] else None,
                 media_files=metrics[4], notices_after=[r[0] for r in rows])
            assert failure and failure <= 15
            assert ((notice and 119.5 <= notice <= 130 and len(ids) == 1) if duration >= 130 else not ids)
            assert recovered and recovered <= (15 if retry else 45)
            assert not rows
            assert all(reason == 'source_start_gap' for reason, _, _ in healthy_gaps)
            assert metrics[4] == 0 and metrics[0] * 240000 == metrics[1]


def replay(rounds=3, helper=HELPER, first=0):
    """Replay pre-committed fixture journals through an unmodified packaged Core."""
    core = helper / 'MacOS/loppi-core'
    emit(unmodified_build=json.loads(subprocess.check_output([core, '--build-info'])))
    for run in range(first, first + rounds):
        with tempfile.TemporaryDirectory(dir='/tmp', prefix='loppi-s3-') as temp:
            d = Path(temp)
            prepare(d)
            (d / 'fixture').touch()
            with running(d, False, core) as call:
                assert not call('status')['state']['enabled_intent']
            start = now_ms() - 60000
            with contextlib.closing(sqlite3.connect(d / 'loppi.sqlite')) as db:
                for i, s in enumerate(SOURCES):
                    ids = [str(uuid.UUID(int=(run + 1) * 1000 + 100 * i + j)) for j in range(1, 5)]
                    sid, rid = ids[:2]
                    session = dict(id=sid, run_id=rid, source=s, wall_anchor_ms=start, monotonic_anchor_ns=100000000, generation=0)
                    db.execute("INSERT INTO recording_sessions (id,source,started_ms,last_confirmed_ms,ended_ms,state) VALUES(?,?,?,?,?,'closed')",
                               (sid, s, start, start, start + 10000))
                    db.execute("INSERT INTO session_clock (session_id,run_id,wall_anchor_ms,monotonic_anchor_ns) VALUES(?,?,?,?)",
                               (sid, rid, start, 100000000))
                    db.execute("INSERT INTO session_generation VALUES(?,0)", (sid,))
                    db.execute("INSERT INTO ingestion_pending_sessions VALUES(?)", (sid,))
                    root = d / 'ingestion' / sid
                    root.mkdir(parents=True, exist_ok=True)
                    media = d / 'media' / s
                    media.mkdir(parents=True, exist_ok=True)
                    audio = media / (ids[2] + '.opus')
                    subprocess.run(['ffmpeg', '-v', 'error', '-ar', '48000', '-ac', '1', '-f', 'f32le', '-i',
                                    d / (s + '.pcm'), '-c:a', 'libopus', '-b:a', '44000', audio], check=True)
                    for k, bid in reversed(list(enumerate(ids[2:]))):
                        prepared = k == 0 and run % 3 == 1
                        kind = dict(kind='block', sample_start=240000 * k, frames=240000, digital_silence=k == 1,
                                  bytes=None if k or prepared else audio.stat().st_size,
                                  sha256=None if k or prepared else hashlib.sha256(audio.read_bytes()).hexdigest())
                        entry = dict(version=1, id=bid, session=session, started_ms=start + k * 5000,
                                   ended_ms=start + (k + 1) * 5000, kind=kind)
                        (root / (bid + ('.prepared' if prepared else '.ready'))).write_text(json.dumps(entry))
                db.commit()
            began = now_ms()
            first_seen = {}
            with running(d, False, core) as call, read_only(d) as db:
                assert not call('status')['state']['enabled_intent']
                assert not call('lifecycle', action='inspect')['allow_capture']
                last = -1
                while now_ms() - began < 165000:
                    if (now_ms() - began) // 10000 > last:
                        last = (now_ms() - began) // 10000
                        diag = d / 'diagnostics.json'
                        r = json.loads(diag.read_text())['resources'] if diag.is_file() else {}
                        emit(t=last * 10, run=run, model=call('models')['state']['phase'], governor=r.get('mode'),
                             thermal=r.get('os', {}).get('thermal'), blocks=db.execute("SELECT source,analysis_state,count(*) FROM audio_blocks GROUP BY 1,2").fetchall(),
                             jobs=db.execute("SELECT source,state,count(*) FROM coarse_jobs GROUP BY 1,2").fetchall())
                    hits = call('search', query=None, from_ms=start - 1, to_ms=now_ms(), offset=0, limit=50).get('hits', [])
                    for hit in hits:
                        if hit['kind'] != 'coarse':
                            continue
                        source = hit['source']
                        markers = ('今天', '下午', '开会') if source == 'microphone' else ('明天', '早上', '出发')
                        if any(marker in hit['text'] for marker in markers):
                            first_seen.setdefault(source, now_ms() - began)
                    if len(first_seen) == 2:
                        break
                    time.sleep(.2)
                blocks = db.execute(
                    "SELECT source,count(*),sum(frames),sum(media_path IS NOT NULL) "
                    "FROM audio_blocks GROUP BY source ORDER BY source"
                ).fetchall()
                gaps = db.execute("select count(*) from media_gaps").fetchone()[0]
                pending = db.execute("select count(*) from ingestion_pending_sessions").fetchone()[0]
                cloud = db.execute("select count(*) from cloud_tasks").fetchone()[0]
                integrity = db.execute("PRAGMA integrity_check").fetchone()[0]
                emit(run=run, prepared=run % 3 == 1, first_seen_ms=first_seen, blocks=blocks, gaps=gaps,
                     pending=pending, cloud_tasks=cloud, integrity=integrity)
                assert blocks == [(source, 2, 480000, 1) for source in SOURCES]
                assert len(first_seen) == 2 and gaps == pending == cloud == 0 and integrity == 'ok'
            with running(d, False, core) as call:
                hits = call('search', query=None, from_ms=start - 1, to_ms=now_ms(), offset=0, limit=50)['hits']
                assert len([h for h in hits if h['kind'] == 'coarse']) == 2
                emit(run=run, restart_without_duplicates=True)


def pressure(core=CORE):
    """Force the first 40 seconds Critical, then use the real macOS governor."""
    with tempfile.TemporaryDirectory(dir='/tmp', prefix='loppi-s3-') as temp:
        data = Path(temp)
        (data / 'fixture').touch()
        (data / 'pressure').touch()
        marker = data / 'speech-admitted'
        previous = released = admitted = recovered = loading = ready = None
        reads = {'status': [], 'models': [], 'prepare_models': []}
        latest = -1
        emit(fixture_sha256=hashlib.sha256(core.read_bytes()).hexdigest(),
             injection='native.memory_pressure=2 for 40s; no initial governor override')
        at = now_ms()
        with running(data, False, core) as call:
            def timed(method):
                began = time.monotonic_ns()
                result = call(method)
                reads[method].append(round((time.monotonic_ns() - began) / 1e6, 3))
                return result

            while now_ms() - at < 155000:
                t = now_ms()
                if not released and t - at >= 40000:
                    (data / 'pressure').unlink()
                    released = now_ms()
                    emit(pressure_end_ms=released - at)
                model = timed('models')['state']
                state = timed('status')['state']
                assert not state['enabled_intent'] and not any(state[s + '_recording'] for s in SOURCES)
                diag = data / 'diagnostics.json'
                resources = json.loads(diag.read_text())['resources'] if diag.is_file() else {}
                current = (model['phase'], model['speaker_phase'], resources.get('mode'))
                if resources and (t - at) // 1000 > latest:
                    latest = (t - at) // 1000
                    emit(resource_s=latest, mode=current[2], os=resources['os'],
                         actual_os=resources.get('actual_os'),
                         footprint=resources['footprint_bytes'],
                         request_max_ms=resources['request_max_ms'],
                         status_ms=reads['status'][-1], models_ms=reads['models'][-1])
                if not loading and current[0] == 'loading':
                    loading = t
                if current != previous:
                    emit(t_ms=t - at, phase=current[0], speaker=current[1], governor=current[2])
                    previous = current
                if released and not recovered and current[2] in ('Normal', 'Constrained'):
                    recovered = t
                if not admitted and marker.is_file() and marker.stat().st_size:
                    admitted = int(marker.read_text())
                    if not released:
                        emit(unexpected_initial_permit_ms=admitted - at)
                    assert released
                    with concurrent.futures.ThreadPoolExecutor(8) as ex:
                        replies = list(ex.map(lambda _: timed('prepare_models')['type'], range(8)))
                    emit(admitted_ms=admitted - at, concurrent_rechecks=len(replies))
                    assert replies == ['models'] * 8
                if current[0] == 'ready':
                    ready = t
                    break
                time.sleep(.1)
            time.sleep(.4)
            events = [json.loads(line) for line in (data / 'logs/loppi.jsonl').read_text().splitlines()]
            names = [evt['event'] for evt in events if evt.get('component') == 'models']
            emit(summary=True, events=names, checks=names.count('checked'), manual_starts_capture=False,
                 ipc_status_ms=stats(reads['status']), ipc_models_ms=stats(reads['models']),
                 manual_ipc_ms=reads['prepare_models'],
                 verification_ms=loading - admitted if loading and admitted else None,
                 worker_load_ms=ready - loading if ready and loading else None,
                 readmission_after_release=admitted - released if admitted else None,
                 readmission_after_governor=admitted - recovered if admitted and recovered else None,
                 ready_after_release=ready - released if ready else None,
                 ready_after_governor=ready - recovered if ready and recovered else None)
            assert recovered and admitted and ready and loading
            assert reads['status'] and stats(reads['status'])['p95'] <= 200
            assert 0 <= admitted - recovered <= 30000 and 0 < ready - recovered <= 90000
            assert names.count('checked') == 2 and 1 <= names.count('check_deferred') <= 6


def cycles(rounds=30):
    """Hold only one synthetic source. Check the same retry API used by the UI."""
    with tempfile.TemporaryDirectory(dir='/tmp', prefix='loppi-s3-') as temp:
        d = Path(temp)
        prepare(d, False)
        seed(d, FAULT_CORE)
        gate = d / 'stall-microphone'
        with running(d, True, FAULT_CORE) as call, read_only(d) as db:
            start = now_ms()
            while now_ms() - start < 180000:
                state = call('status')['state']
                if all(state[s + '_progress']['stage'] == 'saved' for s in SOURCES):
                    break
                time.sleep(.2)
            else:
                raise AssertionError('initial recording unavailable')
            emit(first_saved_ms=now_ms() - start)
            durations = []
            for k in range(rounds):
                before = now_ms()
                gate.touch()
                while now_ms() - before < 18000:
                    state = call('status')['state']
                    if state['microphone_phase'] == 'unavailable':
                        break
                    time.sleep(.1)
                else:
                    raise AssertionError('fault undetected')
                release = now_ms()
                gate.unlink()
                reply = call('retry_audio_source', source='microphone')
                assert reply['type'] == 'accepted', reply['type']
                while now_ms() - release < 18000:
                    state = call('status')['state']
                    progress = state['microphone_progress']
                    if progress['stage'] in ('saved', 'indexing') and (progress['saved_until_ms'] or 0) > release:
                        break
                    time.sleep(.1)
                else:
                    raise AssertionError('retry did not save a fresh block')
                durations.append(now_ms() - release)
                emit(cycle=k + 1, degraded_ms=release - before, recovered_ms=durations[-1])
                assert release - before <= 15000
                time.sleep(.4)
            gaps = db.execute("SELECT reason,count(*) FROM media_gaps WHERE source='system' group by reason").fetchall()
            missing = db.execute("SELECT count(*) FROM media_gaps WHERE source='microphone' AND reason!='source_start_gap'").fetchone()[0]
            notices = db.execute('SELECT count(*) FROM attention_notices').fetchone()[0]
            emit(summary=True, recovery=stats(durations), healthy_gaps=gaps, microphone_gaps=missing, notices=notices)
            assert stats(durations)['p95'] <= 15000
            assert all(reason == 'source_start_gap' for reason, _ in gaps) and not notices


def delays():
    """Keep the healthy route recording while the other experiences three faults."""
    with tempfile.TemporaryDirectory(dir='/tmp', prefix='loppi-s3-') as temp:
        d = Path(temp)
        prepare(d, False)
        seed(d, FAULT_CORE)
        deny = d / 'deny-microphone'
        deny.touch()
        root = shutil.copytree(HELPER / 'Resources/models', d / 'models')
        manifest = json.loads((root / 'models.lock.json').read_text())
        (root / manifest['speaker_file']).unlink()
        with running(d, True, FAULT_CORE, root) as call, read_only(d) as db:
            at = now_ms()
            previous = None
            denied = notice = retry = restored = held = stalled = unblocked = catchup = None
            while now_ms() - at < 200000:
                t = now_ms()
                state = call('status')['state']
                model = call('models')['state']
                mic = state['microphone_progress']
                stage = mic['stage']
                notices = [row[0] for row in db.execute('SELECT kind FROM attention_notices')]
                current = (stage, model['phase'], model['speaker_phase'], notices, (t - at) // 5000)
                if current != previous:
                    emit(t_ms=t - at, mic=stage, system=state['system_progress']['stage'], phase=model['phase'],
                         speaker=model['speaker_phase'], speaker_error=model.get('speaker_error'), notices=notices,
                         saved=(mic.get('saved_until_ms') or at) - at, confirmed=(mic.get('confirmed_until_ms') or at) - at)
                    previous = current
                if stage == 'permission_denied' and not denied:
                    denied = t
                if denied and not notice and 4 in notices:
                    notice = t
                if denied and not retry and t - denied >= 5500:
                    deny.unlink()
                    retry = now_ms()
                    emit(retry=call('retry_audio_source', source='microphone')['type'])
                if retry and not restored and stage == 'saved' and not notices:
                    restored = t
                    (d / 'seal-microphone').touch()
                    held = now_ms()
                    sid = db.execute("SELECT id FROM recording_sessions WHERE source='microphone' AND state='open'").fetchone()[0]
                if held and not stalled and stage == 'save_stalled':
                    stalled = t
                if held and not unblocked and t - held >= 11800:
                    (d / ('ingest-' + sid)).touch()
                    (d / 'seal-microphone').unlink()
                    unblocked = now_ms()
                if unblocked and not catchup and t - unblocked >= 20000:
                    emit(held_state=stage, durable_lead_ms=(mic['saved_until_ms'] or 0) - (mic['confirmed_until_ms'] or 0),
                         ready_files=len(list((d / 'ingestion' / sid).glob('*.ready'))))
                    assert stage == 'indexing' and mic['saved_until_ms'] - mic['confirmed_until_ms'] >= 25000
                    (d / ('ingest-' + sid)).unlink()
                    catchup = now_ms()
                if catchup and stage == 'saved' and mic['confirmed_until_ms'] >= mic['saved_until_ms']:
                    break
                time.sleep(.1)
            gaps = db.execute("SELECT source,reason,count(*) FROM media_gaps GROUP BY 1,2").fetchall()
            blocks = db.execute("SELECT source,count(*),sum(frames) FROM audio_blocks GROUP BY 1").fetchall()
            failed = [json.loads(line).get('error_code') for line in (d / 'logs/loppi.jsonl').read_text().splitlines()
                    if json.loads(line).get('event') == 'check_failed']
            emit(summary=True, permission_notice_ms=notice - denied if notice else None,
                 retry_ms=restored - retry if restored else None, save_stalled_ms=stalled - held if stalled else None,
                 catchup_ms=t - catchup if catchup else None, notices=notices, gaps=gaps, blocks=blocks, model_faults=failed)
            assert notice and notice - denied <= 5000 and not notices
            assert restored and restored - retry <= 15000
            assert stalled and stalled - held <= 15000
            assert catchup and stage == 'saved' and t - catchup < 5000
            assert all(source != 'system' or reason == 'source_start_gap' for source, reason, _ in gaps)
            assert failed == ['model_bundle_missing'] and model['phase'] == 'ready'

        # Changing a byte in an isolated asset of the same length must stop retries.
        speech = next(f for f in manifest['files'] if f['kind'] == 'speech')
        testfile = root / speech['path']
        raw = testfile.read_bytes()
        testfile.write_bytes(bytes([raw[0]^1]) + raw[1:])
        before = sum(1 for _ in (d / 'logs/loppi.jsonl').open())
        with running(d, True, FAULT_CORE, root) as call:
            time.sleep(15)
            model = call('models')['state']
            state = call('status')['state']
            events = [json.loads(line) for line in (d / 'logs/loppi.jsonl').read_text().splitlines()[before:]]
            failures = [e.get('error_code') for e in events if e.get('event') == 'check_failed']
            emit(speech=model['phase'], error=model.get('error'), failures=failures,
                 recording=[state[s + '_recording'] for s in SOURCES], observed_ms=15000)
            assert model['phase'] == 'failed' and model['error'] == 'model_checksum'
            assert sorted(failures) == ['model_bundle_missing', 'model_checksum']
            assert not any(state[s + '_recording'] for s in SOURCES)


def resident():
    """Verify a manual load check cannot evict or replace a live recognizer."""
    with tempfile.TemporaryDirectory(dir='/tmp', prefix='loppi-s3-') as temp:
        data = Path(temp)
        prepare(data)
        seed(data)
        (data / 'warning').touch()
        marker = data / 'speech-admitted'
        logs = data / 'logs/loppi.jsonl'
        before = now_ms()
        with running(data) as call, read_only(data) as db:
            def diagnostics():
                return json.loads((data / 'diagnostics.json').read_text())['resources']

            def count_complete():
                return dict(db.execute(
                    "SELECT source, count(*) FROM coarse_jobs WHERE state='complete' GROUP BY source"
                ).fetchall())

            while now_ms() - before < 180000:
                completed = count_complete()
                if len(completed) == 2 and diagnostics()['model_pids'][0]:
                    break
                time.sleep(.15)
            else:
                raise AssertionError('No resident recognizer observed')
            assert call('models')['state']['phase'] == 'ready'
            first_permit = marker.read_text()
            original_worker = diagnostics()['model_pids'][0]
            begin = now_ms()
            with concurrent.futures.ThreadPoolExecutor(8) as ex:
                attempts = list(ex.map(lambda _: call('prepare_models'), range(8)))
            assert all(r['type'] == 'models' and r['state']['phase'] == 'ready' for r in attempts)
            emit(requests=len(attempts), first_read_ms=begin - before, start_counts=completed)
            while now_ms() - begin < 35000:
                assert marker.read_text() == first_permit, 'cold load was admitted'
                assert diagnostics()['model_pids'][0] == original_worker, 'worker changed'
                state = call('status')['state']
                assert call('models')['state']['phase'] == 'ready'
                assert all(state[s + '_recording'] for s in SOURCES)
                time.sleep(.2)
            events = [json.loads(line) for line in logs.read_text().splitlines()]
            checks = [e for e in events if e['component'] == 'models' and e['timestamp_ms'] >= begin]
            deferred = [e for e in checks if e['event'] == 'check_deferred']
            gaps = db.execute(
                'SELECT source,reason,count(*) FROM media_gaps GROUP BY 1,2'
            ).fetchall()
            after = count_complete()
            emit(summary=True, masked_warning=True, worker_unchanged=True,
                 observed_ms=now_ms() - begin, load_attempts_since_recheck=0,
                 deferred=len(deferred), final_counts=after, gaps=gaps)
            assert all(after[s] > completed[s] for s in SOURCES)
            assert deferred and all(e.get('error_code') == 'model_resources_busy' for e in deferred)
            assert not any(e['event'] == 'check_failed' for e in checks)
            assert all(reason == 'source_start_gap' for _, reason, _ in gaps)


def main():
    if not __debug__:
        raise RuntimeError('Safety checks require a Python interpreter without -O')
    modes = {
        'callbacks': callbacks,
        'replay': replay,
        'build': build,
        'build-faults': lambda: build(True),
        'pressure': pressure,
        'resident': resident,
        'episode': episode,
        'heal': lambda: episode(106, False, True),
        'cycles': cycles,
        'delays': delays,
    }
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument('mode', choices=[*modes, 'voice', 'warning'])
    parser.add_argument('--n', type=int, default=200)
    parser.add_argument('--warmup', type=int, default=5)
    parser.add_argument('--optimized-hash', action='store_true',
                        help='For build only, compile locked sha2 and dependencies offline at opt-level 3.')
    args = parser.parse_args()
    if args.optimized_hash:
        if args.mode != 'build':
            parser.error('--optimized-hash is for build only')
        build(optimized_sha=True)
    elif args.mode in ('voice', 'warning'):
        if args.n <= 0 or args.warmup < 0:
            parser.error('n must be positive and warmup cannot be negative')
        voice(args.n, args.warmup, args.mode == 'warning')
    else:
        modes[args.mode]()


if __name__ == '__main__':
    main()
