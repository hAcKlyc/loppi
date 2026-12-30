use super::*;
use crate::events::{set_configured, take_task_fair};
use loppi_protocol::Response;
use std::time::Instant;
use uuid::Uuid;

const STEP: i64 = 900_000;
const LLM: CloudProvider = CloudProvider::Llm;
fn seed(db: &Connection, start: i64, n: i64) {
    for i in 0..n {
        let from = start + i * STEP;
        let id = Uuid::from_u128(from as u128 + 1).to_string();
        db.execute(
            "INSERT INTO candidate_windows VALUES(?1,?2,?3,'v','pending',NULL)",
            params![id, from, from + STEP],
        )
        .unwrap();
        db.execute("INSERT INTO coarse_segments VALUES(?1,'block','session','microphone',?2,?3,'队列调度','fixture')",
            params![id, from, from + STEP]).unwrap();
        db.execute("INSERT INTO cloud_tasks(id,provider,target_kind,target_id,target_version,model_id,processor_version,started_ms,ended_ms,state,created_ms,updated_ms)
            VALUES(?1,'llm','candidate',?1,'v','deepseek-flash','fixture',?2,?3,'pending',?2,?2)",params![id,from,from+STEP]).unwrap();
    }
}

#[test]
fn pause_replay_is_stable_and_cannot_undo_a_later_resume() {
    let mut s = Store::new(Connection::open_in_memory().unwrap()).unwrap();
    set_configured(&s.db, LLM, "deepseek-flash").unwrap();
    let id = Uuid::new_v4();
    let rt = Runtime::new(Arc::new(AtomicBool::new(false)));
    s.set_cloud_pause(id, "pause", LLM, true, Some(0)).unwrap();
    assert!(events::is_paused(&s.db, LLM).unwrap());
    assert!(!events::is_paused(&s.db, CloudProvider::Asr).unwrap());
    assert!(matches!(
        s.set_cloud_pause(Uuid::new_v4(), "stale", LLM, false, Some(0))
            .unwrap(),
        Response::Error { .. }
    ));
    s.set_cloud_pause(Uuid::new_v4(), "resume", LLM, false, Some(1))
        .unwrap();
    s.set_cloud_pause(id, "pause", LLM, true, Some(0)).unwrap();
    let states = rt.queues(&s.db).unwrap();
    assert_eq!(states[0].progress.as_ref().unwrap().revision, 2);
    assert!(!states[0].paused);
}

#[test]
fn pause_commit_with_busy_readers_replays_the_same_receipt_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
    let mut store = Store::new(db).unwrap();
    set_configured(&store.db, LLM, "deepseek-flash").unwrap();
    let readers = crate::reads::Pool::open(&path).unwrap();
    let runtime = Runtime::new(Default::default());
    let respond = |receipt| crate::cloud_pause_response(receipt, &readers, &runtime);
    let mut held = Vec::new();
    while let Ok(reader) = readers.snapshot_for(Duration::from_millis(50)) {
        held.push(reader);
    }
    assert!(!held.is_empty());
    let id = Uuid::new_v4();
    let pause = |s: &mut Store| s.set_cloud_pause(id, "pause", LLM, true, Some(0)).unwrap();
    assert!(matches!(
        respond(pause(&mut store)),
        Response::Error { id: original, code, message }
            if original == id && code == "cloud_pause_unconfirmed"
                && crate::reads::error_code(&message) == "read_busy"
    ));
    assert!(events::is_paused(&store.db, LLM).unwrap());
    let stale = store
        .set_cloud_pause(Uuid::new_v4(), "resume", LLM, false, Some(0))
        .unwrap();
    assert!(matches!(
        respond(stale),
        Response::Error { code, .. } if code == "cloud_revision_conflict"
    ));
    drop(held);
    let Response::CloudStatus { id: original, queues } = respond(pause(&mut store)) else {
        panic!("receipt should resolve when readers become available");
    };
    assert_eq!(original, id);
    let llm = queues.iter().find(|q| q.provider == LLM).unwrap();
    assert!(llm.paused);
    assert_eq!(llm.progress.as_ref().unwrap().revision, 1);
}

#[test]
fn recovery_observes_owner_not_lease_age() {
    let mut s = Store::new(Connection::open_in_memory().unwrap()).unwrap();
    set_configured(&s.db, LLM, "deepseek-flash").unwrap();
    seed(&s.db, 1000, 1);
    let task = take_task_fair(&mut s.db, LLM, 2 * STEP, 0)
        .unwrap()
        .unwrap();
    let store = Mutex::new(s);
    let rt = Runtime::new(Arc::new(AtomicBool::new(false)));
    let owner = rt.own(Lane::Llm, task.id.to_string(), task.target_version.clone());
    rt.recover_abandoned(&store);
    assert!(
        take_task_fair(&mut store.lock().unwrap().db, LLM, 999 * STEP, 0)
            .unwrap()
            .is_none()
    );
    drop(owner);
    rt.recover_abandoned(&store);
    assert!(
        take_task_fair(
            &mut store.lock().unwrap().db,
            LLM,
            now_ms().unwrap() + 5000,
            0
        )
        .unwrap()
        .is_some()
    );
}

#[test]
fn mixed_priority_preserves_predecessors_and_drains_94_tasks() {
    let mut s = Store::new(Connection::open_in_memory().unwrap()).unwrap();
    set_configured(&s.db, LLM, "deepseek-flash").unwrap();
    seed(&s.db, STEP, 94);
    let cutover = 100 * STEP;
    s.db.execute("UPDATE cloud_queues SET recovery_cutover_ms=?1", [cutover])
        .unwrap();
    let mut old = 0;
    let mut previous = 0;
    for second in 0..180 {
        if second < 60 && second % 4 == 0 {
            seed(&s.db, cutover + second * STEP, 1);
        }
        let now = 200 * STEP + second * 1000;
        let Some(task) = take_task_fair(&mut s.db, LLM, now, second as u64).unwrap() else {
            break;
        };
        if task.start < cutover {
            old += 1;
            assert_eq!(task.start, old * STEP);
        } else {
            assert_eq!(second % 4, 0);
        }
        if second % 10 == 9 && second < 60 {
            assert!(old > previous);
            previous = old;
        }
        s.db.execute(
            "UPDATE cloud_tasks SET state='complete' WHERE id=?1",
            [task.id.to_string()],
        )
        .unwrap();
        s.db.execute(
            "UPDATE candidate_windows SET state='complete' WHERE id=?1",
            [task.target_id],
        )
        .unwrap();
    }
    assert_eq!(old, 94);
    assert_eq!(events::backlog(&s.db, LLM, 200 * STEP).unwrap().0, 0);
}

#[test]
#[ignore = "R06 synthetic disk scale and query plans"]
fn active_claim_scale() {
    for n in [100_000i64, 300_000] {
        let dir = tempfile::tempdir().unwrap();
        let mut s =
            Store::new(Connection::open(dir.path().join("history.sqlite")).unwrap()).unwrap();
        let start = 1_700_000_000_000;
        let end = start + n * 5000;
        let now = end + 120_000;
        let tx = s.db.transaction().unwrap();
        tx.execute(
            "INSERT INTO recording_sessions VALUES('s','microphone',?1,?2,?2,'closed')",
            params![start, end],
        )
        .unwrap();
        tx.execute("WITH RECURSIVE seq(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM seq WHERE i+1<?1)
            INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active)
              SELECT printf('%032x',i),'s','microphone',?2+i*5000,?2+i*5000+5000,i*240000,240000,30000,'media/microphone/'||i||'.opus','retain_speech_v2','complete',1 FROM seq",params![n,start]).unwrap();
        tx.execute("INSERT INTO coarse_jobs(id,block_id,session_id,source,start_sample,end_sample,started_ms,ended_ms,state)
            SELECT id,id,session_id,source,(sample_start-720000)/3,(sample_start+240000)/3,started_ms-15000,ended_ms,'complete' FROM audio_blocks WHERE rowid%4=0",[]).unwrap();
        tx.execute("INSERT INTO coarse_segments SELECT id,block_id,session_id,source,started_ms,ended_ms,'会议测试文字','fixture' FROM coarse_jobs",[]).unwrap();
        seed(&tx, end - 94 * STEP, 94);
        set_configured(&tx, LLM, "deepseek-flash").unwrap();
        tx.execute(
            "UPDATE cloud_queues SET recovery_cutover_ms=?1 WHERE provider='llm'",
            [now + 1],
        )
        .unwrap();
        tx.commit().unwrap();
        for mode in ["fresh", "analyzed", "upgrade", "dense"] {
            match mode {
                "analyzed" => s.db.execute_batch("ANALYZE").unwrap(),
                "upgrade" => {
                    s.db.execute_batch("DROP INDEX audio_blocks_active_end_start; DROP INDEX coarse_jobs_active_end_start;
                        DELETE FROM core_migrations WHERE name='active_fitting_inputs_v1'").unwrap();
                    init(&s.db).unwrap();
                }
                "dense" => {
                    s.db.execute_batch(
                        "UPDATE audio_blocks SET analysis_state='pending' WHERE rowid<=10000;
                    UPDATE coarse_jobs SET state='processing' WHERE rowid<=5000; ANALYZE;",
                    )
                    .unwrap()
                }
                _ => {}
            }
            let sql = format!(
                "EXPLAIN QUERY PLAN SELECT 1 FROM ({}) WHERE started_ms<?1 AND ended_ms>?2",
                events::FIT_LOCAL_PENDING_RANGES
            );
            let plan =
                s.db.prepare(&sql)
                    .unwrap()
                    .query_map(params![end, end - STEP], |r| r.get::<_, String>(3))
                    .unwrap()
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap();
            let mut times = Vec::new();
            for i in 0..205 {
                let started = Instant::now();
                let task = take_task_fair(&mut s.db, LLM, now, i).unwrap().unwrap();
                let elapsed = started.elapsed().as_micros();
                assert_eq!(task.start, end - 94 * STEP);
                if i >= 5 {
                    times.push(elapsed);
                }
                s.db.execute(
                    "UPDATE candidate_windows SET state='pending' WHERE id=?1",
                    [task.target_id],
                )
                .unwrap();
                s.db.execute("UPDATE cloud_tasks SET state='pending',next_attempt_ms=0,updated_ms=created_ms WHERE id=?1",[task.id.to_string()]).unwrap();
            }
            let mut sorted = times.clone();
            sorted.sort_unstable();
            println!(
                "R06 n={n} mode={mode} us_p50={} us_p95={} us_max={} plan={plan:?} us={times:?}",
                sorted[99], sorted[189], sorted[199]
            );
            assert!(sorted[189] <= 50000);
        }
    }
}

#[cfg(target_os = "macos")]
mod queue_integration;
