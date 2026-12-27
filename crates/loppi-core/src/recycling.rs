//! The maintenance thread owns the cursor. Only the writer may invalidate it.
//! Eligibility is always checked again after taking the media barriers.
use crate::{CoreState, ServiceState, capacity, cleanup, complete_cleanup, now_ms, run_cleanup};
use loppi_protocol::RecyclingPhase as Phase;
use rusqlite::{Connection, params};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const SLICE: Duration = Duration::from_millis(50);
const PAGE: usize = 64;

pub fn init(db: &Connection) -> Result<(), String> {
    crate::storage::migrate(
        db,
        "bounded_recycling_v1",
        "CREATE INDEX recycle_long_audio ON audio_blocks(ended_ms,started_ms)
            WHERE ended_ms-started_ms>60000;
         CREATE INDEX recycle_coarse ON coarse_jobs(source,ended_ms,started_ms)
            WHERE state IN ('pending','processing','failed');
         CREATE INDEX recycle_unfinished_candidates ON candidate_windows(ended_ms,started_ms)
            WHERE state!='complete';
         CREATE INDEX recycle_last_receipt ON media_deletion_jobs(completed_ms DESC,recycle_bytes)
            WHERE completed_ms IS NOT NULL AND recycle_bytes>0;",
    )?;

    // One transient scalar, on the only writer. Triggers roll back with the
    // relevant mutation. Neither a restart nor a new reader inherits a cursor.
    db.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS recycle_changes(earliest INTEGER NOT NULL);
        DELETE FROM recycle_changes;
        INSERT INTO recycle_changes VALUES(9223372036854775807);
        CREATE TEMP TRIGGER IF NOT EXISTS recycle_queue_controls
        AFTER UPDATE OF configured,paused,blocked_reason ON main.cloud_queues
        BEGIN
          UPDATE recycle_changes SET earliest=min(earliest,9223372036854775806);
        END;",
    )
    .map_err(|e| e.to_string())?;
    for (table, columns) in [
        (
            "audio_blocks",
            "started_ms,ended_ms,media_path,retention_decision,analysis_state,speech_active,source",
        ),
        ("coarse_jobs", "started_ms,ended_ms,state,source"),
        (
            "voice_enrollments",
            "started_ms,ended_ms,source,state,vector",
        ),
        ("voice_observations", "started_ms,ended_ms,source,state"),
        ("cloud_tasks", "started_ms,ended_ms,state,source,provider"),
        ("candidate_windows", "started_ms,ended_ms,state"),
        ("named_events", "started_ms,ended_ms,deleted_ms,source_mask"),
        ("event_workflow", "event_id,auto_asr,decided_version"),
        ("event_asr_state", "event_id,planned_version"),
    ] {
        let at = |row: &str| {
            if table.starts_with("event_") {
                format!("coalesce((SELECT started_ms FROM named_events WHERE id={row}.event_id),0)")
            } else {
                format!("{row}.started_ms")
            }
        };
        let old = at("OLD");
        let new = at("NEW");
        for (verb, change, start) in [
            ("insert", "INSERT".to_owned(), new.clone()),
            ("delete", "DELETE".to_owned(), old.clone()),
            (
                "update",
                format!("UPDATE OF {columns}"),
                format!("min({old},{new})"),
            ),
        ] {
            db.execute_batch(&format!(
                "CREATE TEMP TRIGGER IF NOT EXISTS recycle_{table}_{verb}
                AFTER {change} ON main.{table}
                BEGIN UPDATE recycle_changes SET earliest={start} WHERE earliest>{start}; END;"
            ))
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn dirty(db: &Connection) -> Result<i64, String> {
    db.query_row("SELECT earliest FROM recycle_changes", [], |r| r.get(0))
        .map_err(|e| e.to_string())
}

#[derive(Default)]
pub(crate) struct Scan {
    after: Option<(i64, String)>,
    through_end: i64,
    // Earliest end of a protection window, and earliest start to revisit.
    maturity: Option<(i64, i64)>,
    done: bool,
}

impl Scan {
    #[cfg(test)]
    pub(crate) fn exhausted(&self) -> bool {
        self.done
    }

    fn reconcile(&mut self, db: &Connection, now: i64) -> Result<(), String> {
        let mut from = dirty(db)?;
        if let Some((due, start)) = self.maturity
            && due <= now
        {
            from = from.min(start);
        }
        if from == i64::MAX {
            return Ok(());
        }
        self.done = false;
        if from < self.through_end {
            // Most blocks span five seconds. Also include arbitrarily long
            // legacy blocks overlapping the changed range, without scanning
            // the whole history just to find the new starting key.
            let legacy: Option<i64> = db
                .query_row(
                    "SELECT min(started_ms) FROM audio_blocks INDEXED BY recycle_long_audio
                WHERE media_path IS NOT NULL AND ended_ms-started_ms>60000 AND ended_ms>?1",
                    [from],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            let restart = from.saturating_sub(60000).min(legacy.unwrap_or(i64::MAX));
            if self.after.as_ref().is_some_and(|(t, _)| *t >= restart) {
                self.after = Some((restart, String::new()));
                self.through_end = restart;
            }
            // Keep an earlier unexpired interval even when rewinding a suffix.
            if self
                .maturity
                .is_some_and(|(due, start)| due <= now || start >= restart)
            {
                self.maturity = None;
            }
        }
        db.execute("UPDATE recycle_changes SET earliest=9223372036854775807 WHERE earliest!=9223372036854775807",[])
            .map_err(|e|e.to_string())?;
        Ok(())
    }

    pub(crate) fn next(
        &mut self,
        db: &Connection,
        now: i64,
    ) -> Result<Option<cleanup::Recyclable>, String> {
        if self.done {
            return Ok(None);
        }
        let until = Instant::now() + SLICE;
        let (start, id) = self
            .after
            .as_ref()
            .map(|(t, id)| (*t, id.as_str()))
            .unwrap_or((i64::MIN, ""));
        let mut stmt=db.prepare_cached("SELECT started_ms,id,ended_ms FROM audio_blocks INDEXED BY audio_blocks_recycle_order
            WHERE media_path IS NOT NULL AND analysis_state='complete'
            AND (started_ms,id)>(?1,?2) ORDER BY started_ms,id LIMIT ?3").map_err(|e|e.to_string())?;
        let mut rows = stmt
            .query(params![start, id, PAGE as i64])
            .map_err(|e| e.to_string())?;
        let mut count = 0;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let start: i64 = row.get(0).map_err(|e| e.to_string())?;
            let id: String = row.get(1).map_err(|e| e.to_string())?;
            let end: i64 = row.get(2).map_err(|e| e.to_string())?;
            if end >= now.saturating_sub(60000) {
                let due = end.saturating_add(60001);
                let (earliest, first) = self.maturity.unwrap_or((due, start));
                self.maturity = Some((earliest.min(due), first.min(start)));
            } else if let Some(block) = cleanup::recyclable_by_id(db, now, &id)? {
                // Do not advance until the writer has actually committed.
                return Ok(Some(block));
            }
            self.through_end = self.through_end.max(end).max(start.saturating_add(1));
            self.after = Some((start, id));
            count += 1;
            if Instant::now() >= until {
                return Ok(None);
            }
        }
        self.done = count < PAGE;
        Ok(None)
    }
}

#[derive(Default)]
pub(crate) struct Observation {
    phase: Option<Phase>,
    sampled: Option<(Instant, i64)>,
    draining: bool,
    stalled_since: Option<Instant>,
    receipt: Option<i64>,
}

impl CoreState {
    pub(crate) fn maintenance_waiting(&self) -> bool {
        self.recycling.lock().is_ok_and(|obs| obs.draining)
    }
    pub(crate) fn observe_recycling(&self, state: &mut ServiceState) {
        let s = &mut state.storage;
        if !s.recycle_audio {
            return;
        }
        let Ok(obs) = self.recycling.lock() else {
            return;
        };
        s.recycling_observed_ms = obs.sampled.map(|(_, ms)| ms);
        s.recycling_stalled = s.audio_quota_reached
            && obs.receipt == s.last_released_ms
            && obs
                .stalled_since
                .is_some_and(|t| t.elapsed() >= Duration::from_secs(60));
        let phase = if s.recycle_delete_failed {
            Some(Phase::DeleteFailed)
        } else if s.pending_recycle_bytes > 0 {
            Some(Phase::Deleting)
        } else if obs
            .sampled
            .is_some_and(|(at, _)| at.elapsed() > Duration::from_secs(15))
        {
            Some(Phase::Stale)
        } else {
            obs.phase
        };
        s.recycling_phase = phase;
        s.can_recycle = match phase {
            Some(Phase::Ready | Phase::Deleting) => Some(true),
            Some(Phase::Unavailable) => Some(false),
            _ => None,
        };
    }
}

fn needs_space(state: &ServiceState) -> bool {
    state.storage.recycle_audio
        && state
            .audio_used_bytes
            .saturating_sub(state.storage.pending_recycle_bytes)
            >= capacity::recycling_watermark(state.audio_limit_bytes)
}

#[derive(Default)]
pub(crate) struct Worker {
    scan: Scan,
    phase: Option<Phase>,
    retry: Option<Instant>,
    failures: u32,
}

impl Worker {
    pub(crate) fn active(&self) -> bool {
        matches!(self.phase, Some(Phase::Scanning | Phase::Ready))
    }

    pub(crate) fn step(&mut self, shared: &CoreState) -> Result<(), String> {
        let mut phase = None;
        let outcome = self.advance(shared, &mut phase);
        if outcome.is_err() {
            self.scan.done = false;
            phase = Some(Phase::Failed);
        }
        if self.retry.is_none_or(|until| Instant::now() >= until) {
            if matches!(phase, Some(Phase::Failed | Phase::Busy)) {
                let delay = (1u64 << self.failures.min(5)).min(30);
                self.failures += 1;
                self.retry = Some(Instant::now() + Duration::from_secs(delay));
            } else {
                self.retry = None;
                self.failures = 0;
            }
        }
        self.phase = phase;
        if let Ok(mut obs) = shared.recycling.lock() {
            if phase != Some(Phase::Busy) {
                obs.draining = false;
            }
            obs.phase = phase;
            obs.sampled = phase.map(|_| (Instant::now(), now_ms().unwrap_or_default()));
        }
        outcome
    }

    fn advance(&mut self, shared: &CoreState, phase: &mut Option<Phase>) -> Result<(), String> {
        if !shared.normal_run.load(Ordering::Acquire) {
            return Ok(());
        }
        for _ in 0..8 {
            let now = now_ms()?;
            let blocked = self.phase == Some(Phase::Busy)
                && (shared.llm_outbound.try_lock().is_err()
                    || shared.asr_outbound.try_lock().is_err()
                    || shared.voice_outbound.try_lock().is_err()
                    || shared.cleanup_gate.try_lock().is_err());
            {
                let store = shared.store.lock().map_err(|e| e.to_string())?;
                let state = store.state()?;
                {
                    let mut obs = shared.recycling.lock().map_err(|e| e.to_string())?;
                    if !state.storage.audio_quota_reached
                        || obs.receipt != state.storage.last_released_ms
                    {
                        obs.stalled_since = None;
                    }
                    obs.receipt = state.storage.last_released_ms;
                    if state.storage.audio_quota_reached {
                        obs.stalled_since.get_or_insert_with(Instant::now);
                    }
                }
                if !needs_space(&state) {
                    *self = Self::default();
                    *phase = None;
                    return Ok(());
                }
                if cleanup::next_job(&store.db)?.is_some() {
                    *phase = Some(Phase::Busy);
                    return Ok(());
                }
                self.scan.reconcile(&store.db, now)?;
                if self.retry.is_some_and(|until| Instant::now() < until) {
                    // A transfer which was blocking the candidate has just
                    // completed. Permit early maintenance before new work.
                    if self.phase != Some(Phase::Busy) || blocked {
                        *phase = self.phase;
                        return Ok(());
                    }
                    self.retry = None;
                }
            }
            if self.scan.done {
                // A queue control change wakes the terminal probe without
                // invalidating the eligibility of previously examined rows.
                *phase = self.phase;
                return Ok(());
            }
            let candidate = {
                let snapshot = shared.readers.snapshot_for(SLICE)?;
                let result = self.scan.next(&snapshot, now)?;
                if result.is_none() {
                    *phase = Some(if !self.scan.done {
                        Phase::Scanning
                    } else if self.scan.maturity.is_some() || work_pending(&snapshot)? {
                        Phase::Protected
                    } else {
                        Phase::Unavailable
                    });
                }
                result
            };
            let Some((id, scope, bytes)) = candidate else {
                if self.scan.done {
                    let store = shared.store.lock().map_err(|e| e.to_string())?;
                    self.scan.reconcile(&store.db, now_ms()?)?;
                    if !self.scan.done {
                        *phase = Some(Phase::Scanning);
                    }
                }
                return Ok(());
            };
            *phase = Some(Phase::Busy);
            let Some(_export) = shared.resources.try_reserve_recycling() else {
                return Ok(());
            };
            if let Ok(mut obs) = shared.recycling.lock() {
                // Once a candidate is known, stop refilling either outbound
                // lane until the current transfers drain. The next step clears
                // this latch on cancellation, invalidation or commit.
                obs.draining = true;
            }
            let Ok(_llm) = shared.llm_outbound.try_lock() else {
                return Ok(());
            };
            let Ok(_asr) = shared.asr_outbound.try_lock() else {
                return Ok(());
            };
            let Ok(_voice) = shared.voice_outbound.try_lock() else {
                return Ok(());
            };
            let Ok(_media) = shared.cleanup_gate.try_lock() else {
                return Ok(());
            };
            let result = run_cleanup(shared, &scope, |store, prepared| {
                if !shared.normal_run.load(Ordering::Acquire)
                    || !needs_space(&store.state()?)
                    || cleanup::next_job(&store.db)?.is_some()
                {
                    return Err("audio_recycle_no_longer_needed".to_owned());
                }
                let tx = store.db.transaction().map_err(|e| e.to_string())?;
                let now = now_ms()?;
                if dirty(&tx)? < self.scan.through_end.max(scope.end)
                    || self.scan.maturity.is_some_and(|(due, _)| due <= now)
                    || cleanup::recyclable_by_id(&tx, now, &id)?.is_none()
                {
                    return Err("audio_recycle_block_changed".to_owned());
                }
                let [original] = prepared.originals.as_slice() else {
                    return Err("audio_recycle_block_changed".to_owned());
                };
                if original.id != id || !prepared.replacements.is_empty() {
                    return Err("audio_recycle_block_changed".to_owned());
                }
                let response = complete_cleanup(&tx, scope.token, &scope, prepared)?;
                cleanup::record_recycling(&tx, scope.start, scope.end, bytes, &original.path, now)
                    .map_err(|e| e.to_string())?;
                tx.commit().map_err(|e| e.to_string())?;
                Ok(response)
            });
            match result {
                Ok(_) => *phase = Some(Phase::Ready),
                Err(e)
                    if matches!(
                        e.as_str(),
                        "audio_recycle_no_longer_needed"
                            | "audio_recycle_block_changed"
                            | "cleanup preview changed; review again"
                    ) =>
                {
                    *phase = Some(Phase::Scanning);
                    return Ok(());
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

fn work_pending(db: &Connection) -> Result<bool, String> {
    // This probe shares the last page's 50 ms read budget. A media_path
    // range scan can visit every retained block even when both queues are
    // empty. Use the partial queue indexes for a bounded empty check.
    db.query_row("SELECT EXISTS(SELECT 1 FROM audio_blocks INDEXED BY audio_blocks_pending
            WHERE analysis_state='pending' AND analysis_attempts<3 AND media_path IS NOT NULL)
        OR EXISTS(SELECT 1 FROM audio_blocks INDEXED BY audio_blocks_recovery
            WHERE analysis_state='sealing' OR analysis_state='processing')
        OR EXISTS(SELECT 1 FROM audio_blocks INDEXED BY audio_blocks_pending_retention
            WHERE analysis_state='complete' AND retention_decision='pending_vad_v2' AND media_path IS NOT NULL)
        OR EXISTS(SELECT 1 FROM coarse_jobs WHERE state IN ('pending','processing'))
        OR (EXISTS(SELECT 1 FROM cloud_queues WHERE provider='llm' AND configured=1 AND paused=0 AND blocked_reason IS NULL)
            AND EXISTS(SELECT 1 FROM candidate_windows WHERE state IN ('pending','processing')))
        OR EXISTS(SELECT 1 FROM voice_observations WHERE state IN ('pending','processing'))
        OR EXISTS(SELECT 1 FROM voice_enrollments WHERE state IN ('pending','processing') AND vector IS NULL)
        OR (EXISTS(SELECT 1 FROM cloud_queues WHERE provider='asr' AND configured=1 AND paused=0 AND blocked_reason IS NULL)
            AND EXISTS(SELECT 1 FROM cloud_tasks WHERE provider='asr' AND state IN ('pending','processing','submitted')))",
        [],|r|r.get(0)).map_err(|e|e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    const NOW: i64 = 5_000_000_000;

    fn seed(n: i64) -> Connection {
        let db = crate::Store::new(Connection::open_in_memory().unwrap())
            .unwrap()
            .db;
        db.execute("WITH RECURSIVE ids(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM ids WHERE i+1<?1)
            INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active)
            SELECT printf('%08d',i),'s',CASE i%2 WHEN 0 THEN 'microphone' ELSE 'system' END,i/2*5000,i/2*5000+5000,i/2*240000,240000,30000,printf('media/%08d.opus',i),'retain_speech_v2','complete',1 FROM ids",[n]).unwrap();
        db
    }
    fn first(scan: &mut Scan, db: &Connection, now: i64) -> Option<String> {
        scan.reconcile(db, now).unwrap();
        while !scan.done {
            if let Some((id, ..)) = scan.next(db, now).unwrap() {
                return Some(id);
            }
        }
        None
    }
    fn qualify(db: &Connection, i: i64) {
        assert_eq!(
            db.execute(
                "UPDATE audio_blocks SET speech_active=0 WHERE id=printf('%08d',?1)",
                [i]
            )
            .unwrap(),
            1
        );
    }
    #[test]
    fn waiting_recycler_drains_both_lanes_then_rechecks_user_intent() {
        use crate::*;
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().to_owned();
        let store = Store::new(Connection::open(directory.join("loppi.sqlite")).unwrap()).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        store.db.execute("INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active)
            VALUES(?1,'test','microphone',0,5000,0,240000,67108864,?2,'retain_speech_v2','complete',0)",
            params![id,format!("media/microphone/{id}.opus")]).unwrap();
        store.db.execute("UPDATE capture_guard SET audio_quota_reached=1,audio_limit_bytes=67108864,recycle_audio=1",[]).unwrap();
        let run_id = uuid::Uuid::new_v4();
        let logs = LogWorker::start(directory.clone(), run_id);
        let model_assets = model_pack::Assets::discover().unwrap();
        let models = Arc::new(Mutex::new(ModelState {
            phase: ModelPhase::Checking,
            progress_percent: 0,
            error: None,
            speaker_error: None,
            speaker_phase: ModelPhase::Checking,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(CoreState {
            jobs: task_runtime::Runtime::new(stop.clone()),
            readers: reads::Pool::open(&directory.join("loppi.sqlite")).unwrap(),
            store: Mutex::new(store),
            llm_outbound: Mutex::new(()),
            workflow_output: events::workflow::LiveOutput::default(),
            asr_outbound: Mutex::new(()),
            voice_outbound: Mutex::new(()),
            cleanup_gate: Mutex::new(()),
            recycling: Mutex::default(),
            logs,
            launch_mode: LaunchMode::OnDemand,
            run_id,
            directory: directory.clone(),
            model_assets,
            model_checks: Mutex::default(),
            model_stop: stop.clone(),
            models,
            microphone_busy: AtomicBool::new(false),
            system_busy: AtomicBool::new(false),
            notice_waker: std::sync::OnceLock::new(),
            capture: Mutex::new(CaptureRuntime::default()),
            allow_capture: AtomicBool::new(false),
            normal_run: AtomicBool::new(true),
            resources: resources::Governor::new(),
        });

        let mut worker = Worker::default();
        let asr = shared.asr_outbound.lock().unwrap();
        let llm = shared.llm_outbound.lock().unwrap();
        worker.step(&shared).unwrap();
        assert!(shared.maintenance_waiting());
        drop(asr);
        for _ in 0..7 {
            // Advance only the backoff deadline. Ownership stays unchanged.
            worker.retry = Some(Instant::now());
            worker.step(&shared).unwrap();
            assert!(shared.maintenance_waiting());
        }
        let set_enabled = |enabled: bool| {
            shared
                .store
                .lock()
                .unwrap()
                .db
                .execute("UPDATE capture_guard SET recycle_audio=?1", [enabled])
                .unwrap();
        };
        set_enabled(false);
        worker.step(&shared).unwrap();
        assert!(!shared.maintenance_waiting());
        assert_eq!(
            shared
                .store
                .lock()
                .unwrap()
                .state()
                .unwrap()
                .storage
                .pending_recycle_bytes,
            0
        );
        set_enabled(true);
        worker.step(&shared).unwrap();
        assert!(shared.maintenance_waiting());
        drop(llm);
        worker.step(&shared).unwrap();
        assert!(!shared.maintenance_waiting());
        let state = shared.store.lock().unwrap().state().unwrap();
        assert_eq!(state.storage.pending_recycle_bytes, 67108864);
        assert_eq!(state.audio_used_bytes, 67108864);
        assert!(state.storage.last_released_ms.is_none());
    }

    #[test]
    fn earlier_changes_invalidate_but_tail_and_rollback_keep_progress() {
        let db = seed(600);
        qualify(&db, 505);
        let mut scan = Scan::default();
        scan.reconcile(&db, NOW).unwrap();
        assert!(scan.next(&db, NOW).unwrap().is_none());
        let progress = scan.after.clone();
        db.execute_batch(
            "BEGIN;UPDATE audio_blocks SET speech_active=0 WHERE id='00000002';ROLLBACK;",
        )
        .unwrap();
        assert_eq!(dirty(&db).unwrap(), i64::MAX);
        qualify(&db, 599);
        scan.reconcile(&db, NOW).unwrap();
        assert_eq!(progress, scan.after);
        assert_eq!(first(&mut scan, &db, NOW).as_deref(), Some("00000505"));
        // New work at the selected block, plus an older dependency lifted.
        db.execute("INSERT INTO candidate_windows(id,started_ms,ended_ms,input_hash,state) VALUES ('late',1260000,1265000,'v','pending')",[]).unwrap();
        assert!(
            cleanup::recyclable_by_id(&db, NOW, "00000505")
                .unwrap()
                .is_none()
        );
        qualify(&db, 3);
        qualify(&db, 2);
        assert_eq!(first(&mut scan, &db, NOW).as_deref(), Some("00000002"));
        db.execute(
            "UPDATE audio_blocks SET media_path=NULL WHERE id='00000002'",
            [],
        )
        .unwrap();
        assert_eq!(first(&mut scan, &db, NOW).as_deref(), Some("00000003"));
    }

    #[test]
    fn protection_is_strict_and_long_legacy_overlaps_are_not_skipped() {
        let db = seed(40);
        let mut scan = Scan::default();
        qualify(&db, 38);
        assert_eq!(first(&mut scan, &db, 160000), None);
        assert!(scan.exhausted());
        assert_eq!(first(&mut scan, &db, 160001).as_deref(), Some("00000038"));
        db.execute(
            "UPDATE audio_blocks SET ended_ms=99000 WHERE id='00000000'",
            [],
        )
        .unwrap();
        assert_eq!(first(&mut scan, &db, NOW), None);
        db.execute(
            "UPDATE audio_blocks SET ended_ms=5000 WHERE id='00000000'",
            [],
        )
        .unwrap();
        assert_eq!(first(&mut scan, &db, NOW).as_deref(), Some("00000038"));
    }

    #[test]
    fn terminal_probe_skips_retained_history_and_detects_local_work() {
        let mut db = seed(4096);
        // A deterministic instruction budget catches a scan of retained
        // media even on machines where it completes inside one read slice.
        db.progress_handler(10_000, Some(|| true)).unwrap();
        assert!(!work_pending(&db).unwrap());
        db.progress_handler(0, None::<fn() -> bool>).unwrap();

        for (state, attempts, expected) in [
            ("pending", 2, true),
            ("pending", 3, false),
            ("sealing", 0, true),
            ("processing", 0, true),
            ("complete", 0, true),
        ] {
            db.execute(
                "UPDATE audio_blocks SET analysis_state=?1,analysis_attempts=?2,
                    retention_decision='pending_vad_v2' WHERE id='00004095'",
                params![state, attempts],
            )
            .unwrap();
            assert_eq!(work_pending(&db).unwrap(), expected, "{state} {attempts}");
        }
        db.execute(
            "UPDATE audio_blocks SET media_path=NULL WHERE id='00004095'",
            [],
        )
        .unwrap();
        assert!(!work_pending(&db).unwrap());
    }

    #[test]
    fn only_automatic_work_counts_as_recovery() {
        let db = seed(2);
        db.execute_batch("INSERT INTO candidate_windows(id,started_ms,ended_ms,input_hash,state) VALUES('w',0,5000,'v','pending');
            UPDATE cloud_queues SET configured=1,paused=1 WHERE provider='llm'").unwrap();
        assert!(!work_pending(&db).unwrap());
        db.execute("UPDATE cloud_queues SET paused=0", []).unwrap();
        assert!(work_pending(&db).unwrap());
        db.execute(
            "UPDATE cloud_queues SET blocked_reason='provider_http_401'",
            [],
        )
        .unwrap();
        assert!(!work_pending(&db).unwrap());
        let mut scan = Scan::default();
        assert!(first(&mut scan, &db, NOW).is_none());
        let after = scan.after.clone();
        db.execute("UPDATE cloud_queues SET blocked_reason=NULL", [])
            .unwrap();
        scan.reconcile(&db, NOW).unwrap();
        assert!(!scan.done);
        assert_eq!(scan.after, after);
    }

    #[test]
    fn asr_pause_preserves_media_but_cannot_recover_by_itself() {
        let db = seed(2);
        qualify(&db, 0);
        db.execute_batch("INSERT INTO cloud_tasks(id,provider,target_kind,target_id,target_version,model_id,processor_version,started_ms,ended_ms,state,created_ms,updated_ms)
            VALUES('t','asr','event','e','v','m','p',0,5000,'pending',0,0);
            UPDATE cloud_queues SET configured=1,paused=1 WHERE provider='asr'").unwrap();
        assert!(!work_pending(&db).unwrap());
        assert!(first(&mut Scan::default(), &db, NOW).is_none());
        db.execute("UPDATE cloud_queues SET paused=0 WHERE provider='asr'", [])
            .unwrap();
        assert!(work_pending(&db).unwrap());
        assert!(first(&mut Scan::default(), &db, NOW).is_none());
        db.execute("UPDATE cloud_tasks SET state='complete'", [])
            .unwrap();
        assert_eq!(
            first(&mut Scan::default(), &db, NOW).as_deref(),
            Some("00000000")
        );
    }

    #[test]
    fn no_repeated_scans_until_a_dependency_changes() {
        let db = seed(10002);
        let mut scan = Scan::default();
        assert_eq!(first(&mut scan, &db, NOW), None);
        for tick in 1..=600 {
            scan.reconcile(&db, NOW + tick * 1000).unwrap();
            assert!(scan.done);
        }
        db.execute("INSERT INTO candidate_windows(id,started_ms,ended_ms,input_hash,state) VALUES ('ready',25000000,25005000,'v','complete')",[]).unwrap();
        assert_eq!(first(&mut scan, &db, NOW).as_deref(), Some("00010000"));
    }

    #[test]
    #[ignore = "S1 independent million-row databases; run with --release --ignored"]
    fn recycling_scale() {
        for n in [2000, 2520, 8000, 16000, 36000, 1_000_000] {
            for round in 1..=3 {
                let db = seed(n);
                let mut scan = Scan::default();
                let started = Instant::now();
                assert!(first(&mut scan, &db, NOW).is_none());
                let elapsed = started.elapsed();
                println!(
                    "S1 n={n} round={round} protected_ms={}",
                    elapsed.as_millis()
                );
                assert!(elapsed < Duration::from_secs(if n > 36000 { 1800 } else { 120 }));
                for i in [n - 1, 10000, 180, 0] {
                    if i >= n {
                        continue;
                    }
                    qualify(&db, i);
                    let started = Instant::now();
                    assert_eq!(first(&mut scan, &db, NOW), Some(format!("{i:08}")));
                    let mut restarted = Scan::default();
                    assert_eq!(first(&mut restarted, &db, NOW), Some(format!("{i:08}")));
                    println!(
                        "S1 n={n} round={round} prefix={i} resumed_and_cold_ms={}",
                        started.elapsed().as_millis()
                    );
                }
            }
        }
    }
}
