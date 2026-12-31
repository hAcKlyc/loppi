//! Opt-in R07 integration broker for scripts/verify_queue_integration.py.
//! The parent owns a WKWebView and sends only typed commands. No keychain,
//! capture, production workers, login registration or user directories.
use super::{LLM, STEP, seed};
use crate::usage::{Meter, Recorder};
use crate::{CoreState, Store, events, now_ms};
use loppi_protocol::{CloudProvider, Envelope, Request};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    os::unix::net::UnixStream,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const ASR: CloudProvider = CloudProvider::Asr;
const MODEL: &str = "deepseek-flash";
const RESOURCE: &str = "volc.seedasr.auc";

fn isolated_core(path: &Path) -> Arc<CoreState> {
    let directory = path.to_owned();
    let run_id = Uuid::new_v4();
    let file = directory.join("loppi.sqlite");
    let mut store = Store::new(Connection::open(&file).unwrap()).unwrap();
    events::recover_tasks(&mut store.db, now_ms().unwrap()).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    Arc::new(CoreState {
        jobs: crate::task_runtime::Runtime::new(stop.clone()),
        readers: crate::reads::Pool::open(&file).unwrap(),
        store: Mutex::new(store),
        llm_outbound: Mutex::new(()),
        workflow_output: events::workflow::LiveOutput::default(),
        asr_outbound: Mutex::new(()),
        voice_outbound: Mutex::new(()),
        cleanup_gate: Mutex::new(()),
        recycling: Mutex::default(),
        logs: crate::LogWorker::start(directory.clone(), run_id),
        launch_mode: crate::LaunchMode::OnDemand,
        run_id,
        directory,
        model_assets: crate::model_pack::Assets::discover().unwrap(),
        model_checks: Mutex::default(),
        model_stop: stop,
        models: Arc::new(Mutex::new(crate::ModelState {
            phase: crate::ModelPhase::Checking,
            progress_percent: 0,
            error: None,
            speaker_error: None,
            speaker_phase: crate::ModelPhase::Checking,
        })),
        microphone_busy: AtomicBool::new(false),
        system_busy: AtomicBool::new(false),
        notice_waker: std::sync::OnceLock::new(),
        capture: Mutex::new(crate::CaptureRuntime::default()),
        allow_capture: AtomicBool::new(false),
        normal_run: AtomicBool::new(false),
        resources: crate::resources::Governor::new(),
    })
}

fn prepare(shared: &CoreState) {
    let mut s = shared.store.lock().unwrap();
    events::set_configured(&s.db, LLM, MODEL).unwrap();
    events::set_configured(&s.db, ASR, "bigmodel").unwrap();
    s.db.execute("INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active)
            VALUES('voice','session','microphone',1000,6000,0,240000,100,'media/microphone/voice.opus','retain','complete',1)",[]).unwrap();
    events::create_event(
        &mut s.db,
        1000,
        6000,
        "fixture",
        loppi_protocol::EventSources::Microphone,
        6001,
    )
    .unwrap();
    seed(&s.db, 2 * STEP, 1);
}

fn claim(shared: &CoreState, p: CloudProvider) -> events::CloudTask {
    events::take_task(&mut shared.store.lock().unwrap().db, p, now_ms().unwrap())
        .unwrap()
        .unwrap()
}

// Use the production IPC decoder, transaction, receipt and status projection.
// Restrict the test broker to the three message kinds used by QueueView.
fn rpc(shared: &Arc<CoreState>, payload: Value) -> Value {
    let envelope: Envelope = serde_json::from_value(payload).unwrap();
    assert!(matches!(
        envelope.request,
        Request::CloudStatus | Request::SetCloudPaused { .. } | Request::UsageStatistics { .. }
    ));
    let (mut client, mut server) = UnixStream::pair().unwrap();
    client
        .write_all(&serde_json::to_vec(&envelope).unwrap())
        .unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    let reply: Value = thread::scope(|scope| {
        let read = scope.spawn(|| serde_json::from_reader(client).unwrap());
        assert!(!crate::serve_one(&mut server, shared).unwrap());
        drop(server);
        read.join().unwrap()
    });
    assert_eq!(reply["id"], envelope.id.to_string());
    reply
}

fn verify_pause(shared: &CoreState, p: CloudProvider, task: &events::CloudTask, revision: i64) {
    let reader = shared.readers.snapshot().unwrap();
    let observed: (bool, i64) = reader
        .query_row(
            "SELECT paused,intent_revision FROM cloud_queues WHERE provider=?1",
            [events::provider_name(p)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(observed, (true, revision));
    drop(reader);
    let meter = Recorder::task(shared, task).unwrap();
    if p == LLM {
        assert!(matches!(meter.admit(MODEL,None,None),Err(e) if e=="queue_deferred"));
    } else {
        for audio in [None, Some(5000)] {
            assert!(
                matches!(meter.admit(RESOURCE,Some(task.remote_id),audio),Err(e) if e=="queue_deferred")
            );
        }
    }
}

fn read_http(stream: &mut TcpStream) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(stream);
    let mut length = None;
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
    }
    let n = length.unwrap();
    assert!(n < 65536);
    reader.read_exact(&mut vec![0; n]).unwrap();
}

struct Attempt {
    worker: thread::JoinHandle<String>,
    server: Option<thread::JoinHandle<()>>,
    release: mpsc::Sender<()>,
    started: Instant,
}

impl Attempt {
    fn finish(self) -> String {
        let _ = self.release.send(());
        let result = self.worker.join().unwrap();
        if let Some(server) = self.server {
            server.join().unwrap();
        }
        result
    }
}

// ASR's wire client has a fixed supplier URL, and offline tests categorically
// refuse it. Retain the real final permission / flight guard through a local
// query transport. No upload is used in this timing case.
fn local_asr(shared: &CoreState, task: &events::CloudTask, addr: std::net::SocketAddr) -> String {
    let meter = Recorder::task(shared, task).unwrap();
    let permit = meter.admit(RESOURCE, Some(task.remote_id), None).unwrap();
    let (id, _flight) = permit.start();
    assert!(id.is_empty());
    let Ok(mut stream) = TcpStream::connect(addr) else {
        return "provider_transport".into();
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(150)))
        .unwrap();
    stream
        .write_all(b"POST /query HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}")
        .unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    match reply.split_whitespace().nth(1) {
        Some("200") => "ok".into(),
        Some(code) => format!("provider_http_{code}"),
        None => "provider_transport".into(),
    }
}

fn attempt(shared: &Arc<CoreState>, task: &events::CloudTask, mode: &str) -> Attempt {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (seen, wait) = mpsc::channel();
    let (release, done) = mpsc::channel();
    let started = Instant::now();
    let armed = matches!(mode, "stream" | "silent");
    let server = if mode == "refused" {
        drop(listener);
        None
    } else {
        let mode = mode.to_owned();
        let worker = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            read_http(&mut socket);
            let first = ": waiting\n\n";
            let last = "data: {\"choices\":[{\"delta\":{\"content\":\"{\\\"ok\\\":true}\"},\"finish_reason\":\"stop\"}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":2,\"completion_tokens\":1,\"prompt_cache_hit_tokens\":0}}\n\ndata: [DONE]\n\n";
            if mode == "stream" {
                write!(socket,"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: text/event-stream\r\n\r\n{first}").unwrap();
            }
            seen.send(()).unwrap();
            if armed {
                loop {
                    match done.recv_timeout(Duration::from_secs(3)) {
                        Err(mpsc::RecvTimeoutError::Timeout) if mode == "stream" => {
                            socket.write_all(first.as_bytes()).unwrap()
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        _ => break,
                    }
                }
                if mode == "stream" {
                    socket.write_all(last.as_bytes()).unwrap()
                }
            } else if mode != "drop" {
                write!(
                    socket,
                    "HTTP/1.1 {mode} blocked\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            }
        });
        Some(worker)
    };
    let worker = {
        let shared = shared.clone();
        let task = task.clone();
        thread::spawn(move || {
            if task.provider == ASR {
                let _lock = shared.asr_outbound.lock().unwrap();
                return local_asr(&shared, &task, addr);
            }
            let _lock = shared.llm_outbound.lock().unwrap();
            let meter = Recorder::task(&shared, &task).unwrap();
            match crate::cloud::chat_content(
                "test",
                MODEL,
                "test",
                Value::Null,
                Instant::now() + Duration::from_secs(150),
                &meter,
                "verification",
                &format!("http://{addr}/chat"),
            ) {
                Ok(v) => {
                    assert_eq!(v["ok"], true);
                    "ok".into()
                }
                Err(e) => e.code,
            }
        })
    };
    if server.is_some() {
        wait.recv_timeout(Duration::from_secs(8)).unwrap();
    }
    if armed {
        assert!(
            shared
                .jobs
                .gate(task.provider)
                .flight
                .load(Ordering::Acquire)
        );
    }
    Attempt {
        worker,
        server,
        release,
        started,
    }
}

fn record_failure(shared: &CoreState, task: &events::CloudTask, code: &str) {
    events::task_failed(
        &shared.store.lock().unwrap().db,
        task,
        code,
        now_ms().unwrap(),
    )
    .unwrap();
}

fn reply(v: Value) {
    println!("R07 {}", v);
    std::io::stdout().flush().unwrap();
}

#[test]
#[ignore = "local WKWebView integration, run scripts/verify_queue_integration.py"]
fn interactive_queue() {
    assert!(std::env::var_os("LOPPI_TEST_PARENT_PID").is_some());
    let mode = std::env::var("LOPPI_QUEUE_CASE").unwrap();
    let armed = matches!(mode.as_str(), "stream" | "silent");
    let account = matches!(mode.as_str(), "401" | "402");
    assert!(armed || account || matches!(mode.as_str(), "refused" | "429" | "503" | "drop"));
    // The crash fixture supplies a private TMPDIR owned by the parent.
    let tmp = tempfile::tempdir().unwrap();
    let shared = isolated_core(tmp.path());
    prepare(&shared);
    let mut jobs = [claim(&shared, LLM), claim(&shared, ASR)];
    let mut ongoing = vec![];
    let mut starts = 0;
    let mut received = 0;
    let dispatch = |jobs: &[events::CloudTask; 2],
                    ongoing: &mut Vec<Attempt>,
                    starts: &mut i64,
                    received: &mut i64| {
        for task in jobs {
            let op = attempt(&shared, task, &mode);
            *starts += 1;
            *received += i64::from(mode != "refused");
            if armed {
                ongoing.push(op)
            } else {
                let code = op.finish();
                let expected = if matches!(mode.as_str(), "refused" | "drop") {
                    "provider_transport".into()
                } else {
                    format!("provider_http_{mode}")
                };
                assert_eq!(code, expected);
                record_failure(&shared, task, &code);
            }
        }
    };
    dispatch(&jobs, &mut ongoing, &mut starts, &mut received);
    let mut checks = [0, 0];
    reply(json!({"ready":true,"mode":mode,"build":loppi_protocol::build_info("core")}));
    for line in std::io::stdin().lock().lines() {
        let cmd: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if cmd == "stop" {
            break;
        }
        if cmd == "repeat" {
            assert!(account);
            jobs = [claim(&shared, LLM), claim(&shared, ASR)];
            dispatch(&jobs, &mut ongoing, &mut starts, &mut received);
            reply(json!({"ready":true}));
            continue;
        }
        let result = rpc(&shared, cmd.clone());
        if cmd["request"]["type"] == "set_cloud_paused" && cmd["request"]["paused"] == true {
            let idx = usize::from(cmd["request"]["provider"] == "asr");
            let task = &jobs[idx];
            let q = result["queues"]
                .as_array()
                .unwrap()
                .iter()
                .find(|q| q["provider"] == events::provider_name(task.provider))
                .unwrap();
            assert_eq!(q["paused"], true);
            assert_eq!(q["progress"]["in_flight"], armed);
            verify_pause(
                &shared,
                task.provider,
                task,
                q["progress"]["revision"].as_i64().unwrap(),
            );
            checks[idx] += 1;
        }
        reply(result)
    }
    let mut held_ms = vec![];
    for (job, op) in jobs.iter().zip(ongoing) {
        let elapsed = op.started.elapsed();
        held_ms.push(elapsed.as_millis() as u64);
        let status = op.finish();
        if mode == "stream" {
            assert_eq!(status, "ok")
        } else {
            assert!(status.starts_with("provider_"));
            record_failure(&shared, job, &status);
        }
    }
    let mut rev = vec![];
    for task in &jobs {
        let (paused, revision): (bool, i64) = shared
            .store
            .lock()
            .unwrap()
            .db
            .query_row(
                "SELECT paused,intent_revision FROM cloud_queues WHERE provider=?1",
                [events::provider_name(task.provider)],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(paused);
        assert!(
            !shared
                .jobs
                .gate(task.provider)
                .flight
                .load(Ordering::Acquire)
        );
        verify_pause(&shared, task.provider, task, revision);
        rev.push(revision);
    }
    let (usage,rejected,accepted,unknown,charges):(i64,i64,i64,i64,i64)=shared.store.lock().unwrap().db.query_row(
        "SELECT count(*),sum(state='rejected'),sum(accepted),sum(state='unknown'),(SELECT sum(possible_charges) FROM cloud_tasks) FROM usage_requests",[],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).unwrap();
    assert_eq!(usage, starts / 2);
    assert_eq!(
        rejected,
        if account || matches!(mode.as_str(), "refused" | "429") {
            usage
        } else {
            0
        }
    );
    assert_eq!(charges, usage - rejected);
    assert_eq!(accepted, i64::from(mode == "stream"));
    assert_eq!(unknown, usage - rejected - accepted);
    drop(shared);
    let shared = isolated_core(tmp.path());
    for (task, revision) in jobs.iter().zip(&rev) {
        verify_pause(&shared, task.provider, task, *revision);
        assert!(
            events::take_task(
                &mut shared.store.lock().unwrap().db,
                task.provider,
                now_ms().unwrap() + 1_000_000
            )
            .unwrap()
            .is_none()
        );
    }
    reply(
        json!({"passed":true,"checks":checks,"starts":starts,"received":received,"held_ms":held_ms,"revision_after_reopen":rev,"usage":usage,"rejected":rejected,"accepted":accepted,"unknown":unknown,"charges":charges}),
    );
}

#[test]
#[ignore = "R06 paced 109s integration, disk WAL and real monotonic clock"]
fn paced_backlog() {
    let tmp = tempfile::tempdir().unwrap();
    let s = Store::new(Connection::open(tmp.path().join("queue.sqlite")).unwrap()).unwrap();
    events::set_configured(&s.db, LLM, MODEL).unwrap();
    let cutover = 100 * STEP;
    seed(&s.db, STEP, 94);
    s.db.execute(
        "UPDATE cloud_queues SET recovery_cutover_ms=?1 WHERE provider='llm'",
        [cutover],
    )
    .unwrap();
    let started = Instant::now();
    let mut old = 0;
    let mut recent = 0;
    let mut old_by_window = [0; 6];
    let mut samples = vec![];
    let store = Mutex::new(s);
    for second in 0..180 {
        if second < 60 && second % 4 == 0 {
            seed(&store.lock().unwrap().db, cutover + second * STEP, 1);
        }
        let wait = Instant::now();
        let mut lock = store.lock().unwrap();
        let held = Instant::now();
        let task =
            events::take_task_fair(&mut lock.db, LLM, now_ms().unwrap(), second as u64).unwrap();
        drop(lock);
        let us = held.elapsed().as_micros() as u64;
        let Some(task) = task else { break };
        // The deterministic service takes one second per response. Completion
        // is a local acknowledgement, not a cloud receipt or paid execution.
        thread::sleep(Duration::from_secs((second + 1) as u64).saturating_sub(started.elapsed()));
        {
            let mut s = store.lock().unwrap();
            let tx = s.db.transaction().unwrap();
            assert_eq!(
                tx.execute(
                    "UPDATE cloud_tasks SET state='complete' WHERE id=?1 AND state='processing'",
                    [task.id.to_string()]
                )
                .unwrap(),
                1
            );
            assert_eq!(
                tx.execute(
                    "UPDATE candidate_windows SET state='complete' WHERE id=?1",
                    [task.target_id]
                )
                .unwrap(),
                1
            );
            tx.commit().unwrap();
        }
        if task.start < cutover {
            old += 1;
            if second < 60 {
                old_by_window[(second / 10) as usize] += 1;
            }
            assert_eq!(task.start, old * STEP);
        } else {
            assert_eq!(second % 4, 0);
            recent += 1;
        }
        samples.push(json!({"turn":second,"old":old,"new":recent,"held_us":us,
            "lock_wait_us":held.duration_since(wait).as_micros() as u64,
            "finished_ms":started.elapsed().as_millis() as u64}));
    }
    let ms = started.elapsed().as_millis() as u64;
    assert!(old_by_window.iter().all(|v| *v > 0));
    assert_eq!((old, recent), (94, 15));
    assert!(ms < 180000);
    assert_eq!(
        events::backlog(&store.lock().unwrap().db, LLM, now_ms().unwrap())
            .unwrap()
            .0,
        0
    );
    println!(
        "R06 {}",
        json!({"old":old,"new":recent,"old_by_window":old_by_window,"total_ms":ms,"samples":samples})
    );
}

fn delayed_claim(shared: &CoreState) -> events::CloudTask {
    let next: i64 = shared
        .store
        .lock()
        .unwrap()
        .db
        .query_row(
            "SELECT next_attempt_ms FROM cloud_tasks WHERE provider='llm' AND state='pending'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let now = now_ms().unwrap();
    assert!(next >= now + 20_000);
    assert!(
        events::take_task(&mut shared.store.lock().unwrap().db, LLM, next - 1)
            .unwrap()
            .is_none()
    );
    thread::sleep(Duration::from_millis((next - now + 5) as u64));
    claim(shared, LLM)
}

fn successful_fit(shared: &CoreState, task: &events::CloudTask, input: &str, start: i64) -> Value {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/chat", listener.local_addr().unwrap());
    let receiver = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        read_http(&mut socket);
        let event = json!({"events":[{"start_ms":start,"end_ms":start+10_000,
            "title":"fixture","sources":"microphone","transcribe":false,"merge_with_event_id":null}]});
        let body = format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"fit","type":"function","function":{"name":"submit_event_fit","arguments":event.to_string()}}]},"finish_reason":"tool_calls"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":2,"completion_tokens":1,"prompt_cache_hit_tokens":0}})
        );
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
    });
    let meter = Recorder::task(shared, task).unwrap();
    let result = crate::cloud::chat_content(
        "test",
        MODEL,
        "test",
        Value::String(input.to_owned()),
        Instant::now() + Duration::from_secs(8),
        &meter,
        "candidate",
        &url,
    )
    .unwrap();
    receiver.join().unwrap();
    result
}

#[test]
#[ignore = "R05 real retry delay, reopened WAL, two rejected writes and late completion"]
fn lost_reply_then_persist_once() {
    assert!(std::env::var_os("LOPPI_TEST_PARENT_PID").is_some());
    for round in 0..3 {
        let tmp = tempfile::tempdir().unwrap();
        let shared = isolated_core(tmp.path());
        let now = now_ms().unwrap();
        let start = now - 120_000;
        {
            let mut s = shared.store.lock().unwrap();
            events::set_configured(&s.db, LLM, MODEL).unwrap();
            s.db.execute("INSERT INTO coarse_segments VALUES (?1,'block','session','microphone',?2,?3,'fixture','test')",rusqlite::params![Uuid::new_v4().to_string(),start,start+10_000]).unwrap();
            assert_eq!(events::refresh_candidates(&mut s.db, now, true).unwrap(), 1);
        }
        let first = claim(&shared, LLM);
        let op = attempt(&shared, &first, "drop");
        let error = op.finish();
        assert_eq!(error, "provider_transport");
        let start_retry = Instant::now();
        record_failure(&shared, &first, &error);
        drop(shared);
        let shared = isolated_core(tmp.path());
        let retry = delayed_claim(&shared);
        assert_eq!(first.id, retry.id);
        let elapsed = start_retry.elapsed().as_millis() as u64;
        assert!(elapsed >= 30_000);
        let input = events::llm_input(&shared.store.lock().unwrap().db, &retry).unwrap();
        let result = successful_fit(&shared, &retry, &input, start);
        shared.store.lock().unwrap().db.execute_batch("CREATE TRIGGER deny_fit BEFORE INSERT ON named_events BEGIN SELECT RAISE(ABORT,'write rejected'); END").unwrap();
        let started = Instant::now();
        let mut tries = 0;
        let published = crate::publish_cloud(&shared, &retry, true, |db| {
            tries += 1;
            if tries == 3 {
                db.execute_batch("DROP TRIGGER deny_fit").unwrap();
            }
            assert!(tries <= 3);
            events::publish_fit_with_input(db, &retry, &input, result.clone(), now_ms().unwrap())
        })
        .unwrap();
        assert_eq!((tries, published), (3, 1));
        let retry_save = started.elapsed().as_millis() as u64;
        assert!(retry_save < 60_000);
        assert_eq!(
            crate::publish_cloud::<usize>(&shared, &first, true, |_| panic!(
                "late attempt published"
            ))
            .unwrap(),
            0
        );
        record_failure(&shared, &first, "provider_transport");
        drop(shared);
        let shared = isolated_core(tmp.path());
        let mut s = shared.store.lock().unwrap();
        assert!(
            events::take_task(&mut s.db, LLM, now_ms().unwrap() + 1_000_000)
                .unwrap()
                .is_none()
        );
        let counts:(i64,i64,i64,i64,i64)=s.db.query_row(
            "SELECT count(*),sum(accepted),sum(state='unknown'),(SELECT count(*) FROM named_events),(SELECT count(*) FROM cloud_tasks WHERE provider='llm' AND state='complete') FROM usage_requests",[],
            |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).unwrap();
        assert_eq!(counts, (2, 1, 1, 1, 1));
        println!(
            "R05 {}",
            json!({"round":round,"delivery_count":2,"retry_ms":elapsed,"save_attempts":tries,"save_ms":retry_save,
            "accepted":counts.1,"unknown":counts.2,"events":counts.3,"complete":counts.4})
        );
    }
}

// Drive only the ASR transport boundary here. No key lookup, media file, or
// supplier request. Both scheduling deadlines and DB timestamps use real time.
fn asr_query(shared: &CoreState, task: &events::CloudTask, code: &str, body: &Value) {
    let _outbound = shared.asr_outbound.lock().unwrap();
    let meter = Recorder::task(shared, task).unwrap();
    let (id, _flight) = meter
        .admit(RESOURCE, Some(task.remote_id), None)
        .unwrap()
        .start();
    assert!(id.is_empty());
    meter.asr_response(task.remote_id, code, body).unwrap();
}

fn asr_submit(shared: &CoreState, task: &events::CloudTask) -> Result<String, String> {
    let _outbound = shared.asr_outbound.lock().unwrap();
    let meter = Recorder::task(shared, task)?;
    let (id, _flight) = meter
        .admit(RESOURCE, Some(task.remote_id), Some(5000))?
        .start();
    Ok(id)
}

fn due_asr(shared: &CoreState) -> events::CloudTask {
    let due: i64 = shared
        .store
        .lock()
        .unwrap()
        .db
        .query_row(
            "SELECT next_attempt_ms FROM cloud_tasks WHERE provider='asr' AND state='submitted'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        events::take_task(&mut shared.store.lock().unwrap().db, ASR, due - 1)
            .unwrap()
            .is_none()
    );
    let delay = (due - now_ms().unwrap()).max(0) as u64;
    thread::sleep(Duration::from_millis(delay + 10));
    claim(shared, ASR)
}

fn asr_missing_trial(mode: &str, round: i64) {
    let tmp = tempfile::tempdir().unwrap();
    let shared = isolated_core(tmp.path());
    prepare(&shared);
    let task = claim(&shared, ASR);
    asr_query(&shared, &task, "45000092", &Value::Null);
    let started = Instant::now();
    let id = asr_submit(&shared, &task).unwrap();
    drop(shared);
    let shared = isolated_core(tmp.path());
    let next = due_asr(&shared);
    let elapsed = started.elapsed().as_millis() as u64;
    assert!(elapsed >= 60000);
    assert_eq!((next.remote_id, next.submit_attempts), (task.remote_id, 1));
    let mut submissions = 1;
    let last = match mode {
        "recovered" => {
            asr_query(&shared, &next, "20000001", &Value::Null);
            events::asr_wait(&shared.store.lock().unwrap().db, &next, now_ms().unwrap()).unwrap();
            due_asr(&shared)
        }
        "missing" | "changed" => {
            asr_query(&shared, &next, "45000092", &Value::Null);
            events::set_paused(&shared.store.lock().unwrap().db, ASR, true).unwrap();
            assert_eq!(asr_submit(&shared, &next).unwrap_err(), "queue_deferred");
            events::set_paused(&shared.store.lock().unwrap().db, ASR, false).unwrap();
            if mode == "changed" {
                events::set_configured_with_credential(
                    &shared.store.lock().unwrap().db,
                    ASR,
                    "bigmodel",
                    "test:replacement",
                )
                .unwrap();
                assert_eq!(
                    asr_submit(&shared, &next).unwrap_err(),
                    "asr_submit_account_unverified"
                );
                let n:i64=shared.store.lock().unwrap().db.query_row(
                    "SELECT count(*) FROM usage_requests WHERE connection_id='test:replacement'",[],|r|r.get(0)).unwrap();
                assert_eq!(n, 0);
                println!(
                    "ASR {}",
                    json!({"round":round,"case":mode,"reopen_ms":elapsed,"new_account_submissions":n})
                );
                return;
            }
            assert_eq!(asr_submit(&shared, &next).unwrap(), id);
            submissions += 1;
            let third = due_asr(&shared);
            asr_query(&shared, &third, "45000092", &Value::Null);
            assert_eq!(
                asr_submit(&shared, &third).unwrap_err(),
                "provider_missing_submitted_task"
            );
            third
        }
        _ => unreachable!(),
    };
    assert_eq!(last.remote_id, task.remote_id);
    let body = json!({"audio_info":{"duration":5000},"result":{"utterances":[{"start_time":0,"end_time":1000,"text":"synthetic"}]}});
    asr_query(&shared, &last, "20000000", &body);
    Recorder::task(&shared, &last)
        .unwrap()
        .asr_response(last.remote_id, "20000000", &body)
        .unwrap();
    let text = crate::cloud::parse_asr_result(&body).unwrap();
    shared.store.lock().unwrap().db.execute_batch("CREATE TRIGGER deny_asr BEFORE INSERT ON precise_segments BEGIN SELECT RAISE(ABORT,'write rejected'); END").unwrap();
    let save = Instant::now();
    let mut tries = 0;
    let published = crate::publish_cloud(&shared, &last, false, |db| {
        tries += 1;
        if tries == 3 {
            db.execute_batch("DROP TRIGGER deny_asr").unwrap();
        }
        assert!(tries <= 3);
        events::publish_asr(db, &last, &text, now_ms().unwrap())
    })
    .unwrap();
    let saved = save.elapsed().as_millis() as u64;
    assert_eq!((tries, published), (3, 1));
    assert!(saved < 60000);
    assert_eq!(
        crate::publish_cloud::<usize>(&shared, &task, false, |_| panic!("late ASR published"))
            .unwrap(),
        0
    );
    drop(shared);
    let shared = isolated_core(tmp.path());
    let mut s = shared.store.lock().unwrap();
    assert!(
        events::take_task(&mut s.db, ASR, now_ms().unwrap() + 1_000_000)
            .unwrap()
            .is_none()
    );
    let counts:(i64,i64,i64,i64,i64)=s.db.query_row(
        "SELECT count(*),sum(submissions),sum(accepted),sum(audio_ms),(SELECT count(*) FROM precise_segments) FROM usage_requests",
        [],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).unwrap();
    assert_eq!(counts, (1, submissions, 1, 5000, 1));
    println!(
        "ASR {}",
        json!({"round":round,"case":mode,"reopen_ms":elapsed,"end_ms":started.elapsed().as_millis() as u64,"save_ms":saved,
        "submissions":counts.1,"accepted":counts.2,"audio_ms":counts.3,"segments":counts.4})
    );
}

#[test]
#[ignore = "R05 simulated ASR, two real 60s retry windows, no audio or external requests"]
fn asr_real_grace() {
    assert!(std::env::var_os("LOPPI_TEST_PARENT_PID").is_some());
    thread::scope(|scope| {
        for round in 0..3 {
            for mode in ["recovered", "missing", "changed"] {
                scope.spawn(move || asr_missing_trial(mode, round));
            }
        }
    });
}

// Use the real task gate, usage recorder and publisher for both the local
// fixture and the opt-in DeepSeek probe. Only synthetic values cross the wire.
fn queued_queries(key: &str, endpoint: Option<&str>, middle: &str, answer: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let shared = isolated_core(tmp.path());
    let id = Uuid::new_v4();
    {
        let mut s = shared.store.lock().unwrap();
        events::set_configured(&s.db, LLM, MODEL).unwrap();
        let tx = s.db.transaction().unwrap();
        crate::moments::save_capture(
            &tx,
            &crate::moments::CaptureResult {
                id,
                relative: Path::new("screenshots").join(format!("{id}.png")),
                triggered_ms: 1000,
                captured_ms: 1001,
                ocr_text: None,
                ocr_state: "failed",
            },
            1002,
        )
        .unwrap();
        tx.commit().unwrap();
    }
    let task = claim(&shared, LLM);
    let meter = Recorder::task(&shared, &task).unwrap();
    let result = crate::cloud::probe(key, endpoint, &meter, middle, answer);
    assert_eq!(result, json!({"summary":"ok","transcript":answer}));
    let active = {
        let s = shared.store.lock().unwrap();
        let (generation,charges,active):(i64,i64,String)=s.db.query_row(
            "SELECT submit_attempts,possible_charges,active_request FROM cloud_tasks WHERE id=?1",
            [task.id.to_string()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        assert_eq!((generation, charges), (task.submit_attempts + 1, 3));
        let counts:(i64,i64,i64,i64,i64)=s.db.query_row(
            "SELECT count(*),sum(input_tokens),sum(cached_tokens),sum(output_tokens),sum(cost_nano) FROM usage_requests WHERE task_id=?1 AND state='reported'",
            [task.id.to_string()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).unwrap();
        assert_eq!(counts.0, 3);
        eprintln!(
            "turns={} in={} hit={} out={} cost_nano={}",
            counts.0, counts.1, counts.2, counts.3, counts.4
        );
        active
    };
    assert!(matches!(meter.admit_llm(MODEL,None),Err(e) if e=="queue_deferred"));
    assert!(matches!(meter.admit_llm(MODEL,Some("stale")),Err(e) if e=="queue_deferred"));
    assert!(matches!(meter.admit_llm(MODEL,Some(&active)),Err(e) if e=="paid_retry_exhausted"));
    crate::publish_cloud(&shared, &task, false, |db| {
        crate::moments::publish_image(db, &task, result.clone(), now_ms()?)
    })
    .unwrap();
    crate::publish_cloud::<()>(&shared, &task, false, |_| panic!("second publication")).unwrap();
    let s = shared.store.lock().unwrap();
    let saved = crate::moments::list(&s.db, 0, 2000, 0, 20)
        .unwrap()
        .remove(0);
    assert_eq!(saved.image_transcript.as_deref(), Some(answer));
}

#[test]
fn queued_grain_queries_admit_each_turn_and_publish_once() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        for (name, args) in [
            ("first_lookup", json!({"key":"start"})),
            ("second_lookup", json!({"key":"middle"})),
            (
                "submit_screenshot",
                json!({"summary":"ok","transcript":"answer"}),
            ),
        ] {
            let (mut socket, _) = listener.accept().unwrap();
            read_http(&mut socket);
            let call = json!({"index":0,"id":name,"type":"function","function":{"name":name,"arguments":args.to_string()}});
            let data = json!({"choices":[{"delta":{"tool_calls":[call]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":20,"completion_tokens":4,"prompt_cache_hit_tokens":0}});
            let body = format!("data: {data}\n\ndata: [DONE]\n\n");
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        }
    });
    queued_queries("fixture", Some(&url), "middle", "answer");
    server.join().unwrap();
}

#[test]
#[ignore = "Paid synthetic DeepSeek probe. Requires a signed Core test build and explicit opt-in."]
fn live_dependent_queries_and_native_submit() {
    assert_eq!(
        std::env::var("LOPPI_REAL_UNDERSTANDING_ALLOW").as_deref(),
        Ok("1")
    );
    let db = Connection::open_with_flags(
        loppi_protocol::data_dir().unwrap().join("loppi.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let account = events::credential_reference(&db, LLM).unwrap().unwrap();
    let key = crate::cloud::credential(LLM, &account).unwrap().unwrap();
    queued_queries(
        &key,
        None,
        &Uuid::new_v4().to_string(),
        &Uuid::new_v4().to_string(),
    );
}
