use crate::{close_intent_gaps, open_intent_gap};
use loppi_protocol::ServiceState;
use rusqlite::{Connection, Transaction, params};
use std::time::{Duration, Instant};

pub const DISK_STOP_BYTES: u64 = 1_073_741_824;
pub const DISK_RESUME_BYTES: u64 = 2 * DISK_STOP_BYTES;
const STABLE_SPACE: Duration = Duration::from_secs(300);

pub fn init(db: &Connection) -> Result<(), String> {
    crate::storage::migrate(
        db,
        "capture_capacity_policy_v1",
        "ALTER TABLE capture_guard ADD COLUMN system_disk_low INTEGER NOT NULL DEFAULT 0;
         ALTER TABLE capture_guard ADD COLUMN audio_quota_reached INTEGER NOT NULL DEFAULT 0;
         ALTER TABLE capture_guard ADD COLUMN recycle_audio INTEGER NOT NULL DEFAULT 1;
         CREATE INDEX audio_blocks_recycle_order ON audio_blocks(started_ms,id)
           WHERE media_path IS NOT NULL AND analysis_state='complete';
         CREATE TABLE audio_recycle_history (
           id INTEGER PRIMARY KEY, started_ms INTEGER NOT NULL, ended_ms INTEGER NOT NULL,
           committed_ms INTEGER NOT NULL, bytes INTEGER NOT NULL, media_path TEXT NOT NULL
         );",
    )
}

#[derive(Clone, Copy)]
pub enum Reason {
    Disk,
    Quota,
}

pub fn set_block(tx: &Transaction<'_>, reason: Reason, at: i64) -> rusqlite::Result<()> {
    let sql = match reason {
        Reason::Disk => {
            "UPDATE capture_guard SET system_disk_low=1 WHERE id=1 AND system_disk_low=0"
        }
        Reason::Quota => {
            "UPDATE capture_guard SET audio_quota_reached=1 WHERE id=1 AND audio_quota_reached=0"
        }
    };
    if tx.execute(sql, [])? > 0 {
        open_intent_gap(tx, "microphone", "storage_limit", at)?;
        open_intent_gap(tx, "system", "storage_limit", at)?;
    }
    Ok(())
}

pub fn clear(tx: &Transaction<'_>, disk: bool, quota: bool, at: i64) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE capture_guard SET
          system_disk_low=CASE WHEN ?1 THEN 0 ELSE system_disk_low END,
          audio_quota_reached=CASE WHEN ?2 THEN 0 ELSE audio_quota_reached END
         WHERE id=1",
        params![disk, quota],
    )?;
    let still_blocked: bool = tx.query_row(
        "SELECT system_disk_low OR audio_quota_reached OR pause_reason IS NOT NULL FROM capture_guard WHERE id=1",
        [],
        |row| row.get(0),
    )?;
    if !still_blocked {
        close_intent_gaps(tx, "storage_limit", at)?;
    }
    Ok(())
}

pub fn recycling_watermark(limit: u64) -> u64 {
    limit.saturating_sub((limit / 100).clamp(4 * 1024 * 1024, 128 * 1024 * 1024))
}

#[derive(Default)]
pub struct Recovery {
    stable_since: Option<Instant>,
}

impl Recovery {
    pub fn observe(
        &mut self,
        now: Instant,
        free: Option<u64>,
        state: &ServiceState,
        active: bool,
    ) -> (bool, bool) {
        if !active
            || !state.storage.system_disk_low
            || free.is_none_or(|free| free <= DISK_RESUME_BYTES)
        {
            self.stable_since = None;
        }
        if !active {
            return (false, false);
        }
        let disk = state.storage.system_disk_low
            && free.is_some_and(|free| free > DISK_RESUME_BYTES)
            && now.duration_since(*self.stable_since.get_or_insert(now)) >= STABLE_SPACE;
        let quota = state.storage.audio_quota_reached
            && state.storage.recycle_audio
            && state.audio_used_bytes < recycling_watermark(state.audio_limit_bytes)
            && free.is_some_and(|free| free > DISK_STOP_BYTES);
        (disk, quota)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_recycle_bytes_hold_quota_until_physical_deletion_is_receipted() {
        let store = crate::Store::new(Connection::open_in_memory().unwrap()).unwrap();
        let limit = 64 * 1024 * 1024;
        let older = crate::now_ms().unwrap();
        store
            .db
            .execute(
                "UPDATE capture_guard SET audio_quota_reached=1,audio_limit_bytes=?1 WHERE id=1",
                [limit as i64],
            )
            .unwrap();
        store.db.execute(
            "INSERT INTO media_deletion_jobs(media_path,created_ms,recycle_bytes) VALUES('fixture',?1,?2)",
            params![older, limit as i64],
        ).unwrap();

        let mut recovery = Recovery::default();
        let now = Instant::now();
        let free = Some(DISK_RESUME_BYTES + 1);
        let waiting = store.state().unwrap();
        assert_eq!(waiting.audio_used_bytes, limit);
        assert_eq!(waiting.storage.pending_recycle_bytes, limit);
        assert!(!waiting.storage.recycle_delete_failed);
        assert_eq!(recovery.observe(now, free, &waiting, true), (false, false));

        crate::cleanup::finish_deletion(&store.db, "fixture", false, older).unwrap();
        let failed = store.state().unwrap();
        assert!(failed.storage.recycle_delete_failed);
        assert!(!failed.storage.recycle_delete_denied);
        crate::cleanup::acknowledge_deletion(
            &store.db,
            "fixture",
            &Err("deletion_denied".into()),
            older,
        )
        .unwrap();
        let denied = store.state().unwrap();
        assert!(denied.storage.recycle_delete_failed && denied.storage.recycle_delete_denied);
        assert_eq!(denied.audio_used_bytes, limit);
        assert_eq!(recovery.observe(now, free, &failed, true), (false, false));

        crate::cleanup::finish_deletion(&store.db, "fixture", true, older).unwrap();
        let cleared = store.state().unwrap();
        assert_eq!(cleared.audio_used_bytes, 0);
        assert!(!cleared.storage.recycle_delete_failed);
        assert_eq!(recovery.observe(now, free, &cleared, true), (false, true));
    }

    #[test]
    fn disk_recovery_requires_fresh_stable_observations_and_never_clears_a_manual_quota() {
        let store = crate::Store::new(Connection::open_in_memory().unwrap()).unwrap();
        let mut state = store.state().unwrap();
        assert!(state.storage.recycle_audio);
        state.storage.system_disk_low = true;
        state.storage.audio_quota_reached = true;
        state.storage.recycle_audio = false;
        let now = Instant::now();
        let high = Some(DISK_RESUME_BYTES + 1);
        let mut recovery = Recovery::default();
        assert_eq!(recovery.observe(now, high, &state, true), (false, false));
        assert_eq!(
            recovery.observe(now + STABLE_SPACE, high, &state, true),
            (true, false)
        );
        assert_eq!(
            recovery.observe(now + STABLE_SPACE, None, &state, false),
            (false, false)
        );
        assert_eq!(
            recovery.observe(now + STABLE_SPACE, high, &state, true),
            (false, false)
        );
    }
}
