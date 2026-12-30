//! One synchronous owner per existing worker. A live stack keeps its bounded
//! output through storage outages. Only a dropped stack loses ownership.
use crate::{Store, events, now_ms};
use loppi_protocol::{CloudProvider, CloudQueueProgress, CloudQueueState};
use rusqlite::{Connection, params};
use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

pub fn init(db: &Connection) -> Result<(), String> {
    crate::storage::migrate(db, "active_fitting_inputs_v1", "
        CREATE INDEX IF NOT EXISTS coarse_jobs_active_end_start ON coarse_jobs(ended_ms,started_ms)
          WHERE state IN ('pending','processing');
        CREATE INDEX IF NOT EXISTS audio_blocks_active_end_start ON audio_blocks(ended_ms,started_ms)
          WHERE analysis_state IN ('processing','sealing')
            OR (analysis_state='pending' AND analysis_attempts<3)
            OR (analysis_state='complete' AND retention_decision='pending_vad_v2');")?;
    // Old workers did not count every LLM send. Unknown processing rows
    // consume at least one possible charge. Never replay historical terminals.
    crate::storage::migrate(
        db,
        "processing_charge_backfill_v1",
        "
        CREATE INDEX IF NOT EXISTS usage_task ON usage_requests(task_id) WHERE task_id IS NOT NULL;
        UPDATE cloud_tasks AS t SET possible_charges=max(state='processing',
             (SELECT count(*) FROM usage_requests u WHERE u.task_id=t.id AND u.state!='rejected'))
          WHERE provider='llm' AND state IN ('processing','pending');
        UPDATE cloud_tasks SET submit_attempts=max(submit_attempts,possible_charges)
          WHERE provider='llm' AND state IN ('processing','pending');",
    )?;
    // Old account-blocked rows can be woken by saving a credential or
    // unpausing. Include their prior charges without reviving the tasks.
    crate::storage::migrate(
        db,
        "account_charge_backfill_v1",
        "UPDATE cloud_tasks AS t SET possible_charges=max(possible_charges,
             (SELECT count(*) FROM usage_requests u WHERE u.task_id=t.id AND u.state!='rejected'))
          WHERE provider='llm' AND state='failed' AND error_code IN ('provider_http_401','provider_http_402');
         UPDATE cloud_tasks SET submit_attempts=max(submit_attempts,possible_charges)
          WHERE provider='llm' AND state='failed' AND error_code IN ('provider_http_401','provider_http_402');",
    )
}

#[derive(Default)]
pub struct Gate {
    pub admission: Mutex<()>,
    pub flight: AtomicBool,
}

#[derive(Clone, Copy)]
pub enum Lane {
    Vad,
    Coarse,
    Llm,
    Asr,
}
impl From<CloudProvider> for Lane {
    fn from(provider: CloudProvider) -> Self {
        match provider {
            CloudProvider::Llm => Self::Llm,
            CloudProvider::Asr => Self::Asr,
        }
    }
}

struct Claim {
    id: String,
    version: String,
    owner: Weak<()>,
}
#[derive(Default)]
struct Slot {
    claim: Mutex<Option<Claim>>,
    saving: AtomicBool,
}
pub struct Runtime {
    stop: Arc<AtomicBool>,
    workers: [Slot; 4],
    llm: Gate,
    asr: Gate,
}
pub struct Owner<'a> {
    slot: &'a Slot,
    _live: Arc<()>,
}

impl Owner<'_> {
    pub fn finish(self) {
        self.slot
            .claim
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }
}

impl Runtime {
    pub fn new(stop: Arc<AtomicBool>) -> Self {
        Self {
            stop,
            workers: Default::default(),
            llm: Gate::default(),
            asr: Gate::default(),
        }
    }

    pub fn gate(&self, provider: CloudProvider) -> &Gate {
        match provider {
            CloudProvider::Llm => &self.llm,
            CloudProvider::Asr => &self.asr,
        }
    }

    // Called before releasing Store after claiming. No additional workers
    // may claim from a lane while it is holding an uncommitted result.
    pub fn own(&self, lane: Lane, id: String, version: String) -> Owner<'_> {
        let slot = &self.workers[lane as usize];
        let live = Arc::new(());
        *slot.claim.lock().unwrap_or_else(|e| e.into_inner()) = Some(Claim {
            id,
            version,
            owner: Arc::downgrade(&live),
        });
        Owner { slot, _live: live }
    }

    // Four slots, one per singleton loop. Inspect only abandoned IDs, never
    // scan durable history or infer abandonment from a long model call.
    pub fn recover_abandoned(&self, store: &Mutex<Store>) {
        for lane in [Lane::Vad, Lane::Coarse, Lane::Llm, Lane::Asr] {
            let slot = &self.workers[lane as usize];
            if !slot
                .claim
                .lock()
                .is_ok_and(|c| c.as_ref().is_some_and(|v| v.owner.strong_count() == 0))
            {
                continue;
            }
            let Ok(mut store) = store.lock() else { return };
            let Ok(mut current) = slot.claim.lock() else {
                continue;
            };
            let Some(c) = current.as_ref().filter(|v| v.owner.strong_count() == 0) else {
                continue;
            };
            let result = match lane {
                Lane::Vad => store.analysis_failed(&c.id),
                Lane::Coarse => store
                    .db
                    .execute(
                        "UPDATE coarse_jobs SET state='pending' WHERE id=?1
                        AND state='processing' AND session_id=?2",
                        params![c.id, c.version],
                    )
                    .map(|_| ())
                    .map_err(|e| e.to_string()),
                Lane::Llm | Lane::Asr => recover_cloud(&mut store.db, c),
            };
            if result.is_ok() {
                current.take();
                slot.saving.store(false, Ordering::Release);
            }
        }
    }

    // The closure owns no locks across calls. Unknown SQLite failure text
    // (including injected trigger errors) is retryable. Business validation
    // is handled by the caller, without repeatedly applying bad output.
    pub fn persist<T>(
        &self,
        lane: Lane,
        mut save: impl FnMut() -> Result<T, String>,
    ) -> Result<T, String> {
        let slot = &self.workers[lane as usize];
        let mut seconds = 1;
        let result = loop {
            let result = save();
            if !result.as_ref().is_err_and(|e| !semantic_failure(e))
                || self.stop.load(Ordering::Acquire)
            {
                break result;
            }
            slot.saving.store(true, Ordering::Release);
            for _ in 0..seconds * 10 {
                if self.stop.load(Ordering::Acquire) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            seconds = (seconds * 2).min(30);
            if self.stop.load(Ordering::Acquire) {
                break result;
            }
        };
        slot.saving.store(false, Ordering::Release);
        result
    }

    pub fn queues(&self, db: &Connection) -> Result<Vec<CloudQueueState>, String> {
        let mut queues = events::queue_states(db)?;
        let now = now_ms()?;
        for q in &mut queues {
            let provider = q.provider;
            let saving = |lane: Lane| self.workers[lane as usize].saving.load(Ordering::Acquire);
            let (revision, cooldown_ms): (i64, i64) = db
                .query_row(
                    "SELECT intent_revision,cooldown_ms FROM cloud_queues WHERE provider=?1",
                    [events::provider_name(provider)],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(|e| e.to_string())?;
            let (eligible, oldest_wait_ms, waiting_input, deferred) =
                events::backlog(db, provider, now)?;
            q.progress = Some(CloudQueueProgress {
                revision: revision as u64,
                cooldown_ms,
                in_flight: self.gate(provider).flight.load(Ordering::Acquire),
                saving: saving(provider.into()),
                local_saving: saving(Lane::Vad) || saving(Lane::Coarse),
                ready: if q.configured
                    && !q.paused
                    && q.blocked_reason.is_none()
                    && cooldown_ms <= now
                {
                    eligible
                } else {
                    0
                },
                oldest_wait_ms,
                waiting_input,
                deferred,
            });
        }
        Ok(queues)
    }
}

fn recover_cloud(db: &mut Connection, claim: &Claim) -> Result<(), String> {
    let id = uuid::Uuid::parse_str(&claim.id).map_err(|e| e.to_string())?;
    let task = events::cloud_task_by_id(db, id)?;
    if task.target_version != claim.version {
        return Ok(());
    }
    if !events::task_current(db, &task)? {
        return events::supersede_task(db, &task, now_ms()?);
    }
    events::defer_paused(db, &task, now_ms()?)
}

fn semantic_failure(error: &str) -> bool {
    [
        "invalid_",
        "provider_",
        "workflow_",
        "asr_",
        "reorganization_",
        "event_",
        "no_coarse_text",
        "understanding_input_too_large",
        "local speech worker",
        "invalid VAD",
        "coarse response",
        "store_unavailable",
    ]
    .iter()
    .any(|code| error.starts_with(code))
}

pub fn current_attempt(db: &Connection, task: &events::CloudTask) -> Result<bool, String> {
    db.query_row("SELECT EXISTS(SELECT 1 FROM cloud_tasks WHERE id=?1 AND target_version=?2 AND attempts=?3
        AND ((provider='llm' AND state='processing' AND submit_attempts=?4+1)
        OR (provider='asr' AND state='submitted' AND coalesce(remote_id,id)=?5 AND submit_attempts=?4)))",
        params![task.id.to_string(),task.target_version,task.attempts,task.submit_attempts,task.remote_id.to_string()],
        |r|r.get(0)).map_err(|e|e.to_string())
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) fn reject_two_writes<T>(
    db: &mut Connection,
    lane: Lane,
    operation: &str,
    mut save: impl FnMut(&mut Connection) -> Result<T, String>,
) -> T {
    db.execute_batch(&format!("CREATE TRIGGER deny_write BEFORE {operation} BEGIN SELECT RAISE(ABORT,'simulated storage unavailable'); END")).unwrap();
    let rt = Runtime::new(Default::default());
    let mut attempts = 0;
    let result = rt
        .persist(lane, || {
            attempts += 1;
            if attempts == 3 {
                db.execute_batch("DROP TRIGGER deny_write").unwrap();
            }
            assert!(attempts <= 3);
            save(db)
        })
        .unwrap();
    assert_eq!(attempts, 3);
    result
}
