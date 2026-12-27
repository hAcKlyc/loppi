use crate::{AudioSource, CoreState, LogEvent, LogLevel, capacity};
use loppi_protocol::{
    AttentionKind as Kind, AttentionNavigation, AttentionNotice, ClientKind, SourcePhase,
};
use loppi_protocol::{SourceProgress, SourceStage};
use rusqlite::{Connection, OptionalExtension, params};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub fn run(shared: Arc<CoreState>, stop: Arc<AtomicBool>) {
    let _ = shared.notice_waker.set(std::thread::current());
    let mut monitor = Monitor::default();
    while !stop.load(Ordering::Acquire) {
        let _ = monitor.tick(&shared);
        // An OS submission can wait for 800 ms. Keep the next pass inside
        // five seconds even when a notification permission prompt times out.
        std::thread::park_timeout(Duration::from_secs(3));
    }
}

fn source_due(phase: SourcePhase, progress: &SourceProgress) -> bool {
    phase == SourcePhase::Unavailable
        && (progress.stage == SourceStage::PermissionDenied
            || progress.active_without_progress_ms >= 120_000)
}

pub fn init(db: &Connection) -> Result<(), String> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS attention_notices(
             kind INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, submitted INTEGER NOT NULL DEFAULT 0
         );",
    )
    .map_err(|e| e.to_string())
}

pub fn pending(db: &Connection, mask: i32) -> Result<Option<AttentionNotice>, String> {
    // Windows delivers one notice through each GUI snapshot. Rotate the
    // starting kind if a previous OS request could not be acknowledged.
    let offset = if cfg!(windows) {
        (crate::now_ms()? / 1000 % 8) as i32
    } else {
        0
    };
    db.query_row(
        "SELECT kind,id FROM attention_notices WHERE submitted=0 AND (1<<kind)&?1!=0 ORDER BY (kind-1+?2)%8 LIMIT 1",
        [mask,offset],
        |row| Ok((row.get::<_, i32>(0)?, row.get::<_, String>(1)?)),
    )
    .optional()
    .map_err(|e| e.to_string())
    .map(|row| {
        row.and_then(|(kind, id)| {
            Some(AttentionNotice {
                kind: Kind::from_code(kind)?,
                id: Uuid::parse_str(&id).ok()?,
            })
        })
    })
}

pub fn for_acknowledgement(db: &Connection, id: Uuid) -> Result<Option<AttentionNotice>, String> {
    db.query_row(
        "SELECT kind FROM attention_notices WHERE id=?1 AND submitted=0",
        [id.to_string()],
        |row| row.get::<_, i32>(0),
    )
    .optional()
    .map_err(|e| e.to_string())
    .map(|code| {
        code.and_then(Kind::from_code)
            .map(|kind| AttentionNotice { id, kind })
    })
}

pub fn acknowledge(db: &Connection, id: Uuid) -> Result<(), String> {
    db.execute(
        "UPDATE attention_notices SET submitted=1 WHERE id=?1",
        [id.to_string()],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

fn blocked(db: &Connection, provider: &str) -> Result<bool, String> {
    db.query_row(
        "SELECT blocked_reason IS NOT NULL FROM cloud_queues WHERE provider=?1",
        [provider],
        |row| row.get(0),
    )
    .map_err(|e| e.to_string())
}

fn quota_needs_action(state: &loppi_protocol::ServiceState) -> bool {
    state.storage.audio_quota_reached
        && if state.storage.recycle_audio {
            state.audio_used_bytes >= capacity::recycling_watermark(state.audio_limit_bytes)
                && (state.storage.recycle_delete_denied || state.storage.can_recycle == Some(false))
        } else {
            state.audio_used_bytes >= state.audio_limit_bytes
        }
}

#[cfg(windows)]
pub fn delivery_mask(
    shared: &CoreState,
    db: &Connection,
    state: &loppi_protocol::ServiceState,
) -> Result<i32, String> {
    use loppi_protocol::CaptureBlocker;
    let recording = state.enabled_intent && !state.paused_intent;
    let awake = crate::resources::power().sleeping == 0
        && crate::system_audio::main_display_asleep() != Some(true);
    let model_phase = shared.models.lock().map_err(|e| e.to_string())?.phase;
    let kinds = [
        (Kind::AudioQuota, recording && quota_needs_action(state)),
        (
            Kind::SystemDisk,
            recording
                && state.storage.system_disk_low
                && state.storage.disk_space_known
                && state.disk_free_bytes <= capacity::DISK_RESUME_BYTES,
        ),
        (
            Kind::SystemAudio,
            awake && recording && source_due(state.system_phase, &state.system_progress),
        ),
        (
            Kind::Microphone,
            awake && recording && source_due(state.microphone_phase, &state.microphone_progress),
        ),
        (Kind::CloudLlm, blocked(db, "llm")?),
        (Kind::CloudAsr, blocked(db, "asr")?),
        (
            Kind::Setup,
            recording && state.capture_blocker == CaptureBlocker::SetupIncomplete,
        ),
        (
            Kind::Models,
            recording
                && state.capture_blocker == CaptureBlocker::ModelNotReady
                && models_need_action(model_phase),
        ),
    ];
    Ok(kinds
        .into_iter()
        .filter(|(_, active)| *active)
        .fold(0, |mask, (kind, _)| mask | (1 << kind.code())))
}

fn models_need_action(phase: loppi_protocol::ModelPhase) -> bool {
    matches!(
        phase,
        loppi_protocol::ModelPhase::Missing | loppi_protocol::ModelPhase::Failed
    )
}

#[derive(Default)]
pub struct Monitor {
    cloud_clear_since: [Option<Instant>; 2],
    #[cfg(target_os = "macos")]
    last_delivery: [Option<(Uuid, Instant)>; 8],
}

impl Monitor {
    fn reconcile(&mut self, db: &Connection, checks: &[(Kind, bool, bool)]) -> Result<i32, String> {
        // One bounded read makes the steady-state check read-only. Persist
        // transitions only. A temporary pause suppresses an unresolved ID,
        // while confirmed recovery makes a subsequent fault a new episode.
        let existing: i32 = db
            .query_row(
                "SELECT coalesce(sum(1<<kind),0) FROM attention_notices",
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let mut active = 0;
        for &(kind, due, recovered) in checks {
            let bit = 1 << kind.code();
            if recovered {
                #[cfg(target_os = "macos")]
                {
                    self.last_delivery[kind.code() as usize - 1] = None;
                }
                if existing & bit != 0 {
                    db.execute("DELETE FROM attention_notices WHERE kind=?1", [kind.code()])
                        .map_err(|e| e.to_string())?;
                }
            } else if due {
                active |= bit;
                if existing & bit == 0 {
                    db.execute(
                        "INSERT OR IGNORE INTO attention_notices(kind,id) VALUES(?1,?2)",
                        params![kind.code(), Uuid::new_v4().to_string()],
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
        }
        Ok(active)
    }

    pub fn tick(&mut self, shared: &CoreState) -> Result<(), String> {
        let now = Instant::now();
        if !shared.normal_run.load(Ordering::Acquire) {
            return Ok(());
        }
        let state = shared.service_state()?;
        let power = crate::resources::power();
        let awake = power.sleeping == 0 && crate::system_audio::main_display_asleep() != Some(true);
        let wants_recording = state.enabled_intent && !state.paused_intent;
        let disk_low = state.storage.system_disk_low
            && state.storage.disk_space_known
            && state.disk_free_bytes <= capacity::DISK_RESUME_BYTES;
        let quota_action = quota_needs_action(&state);
        let system_failure = source_due(state.system_phase, &state.system_progress);
        let microphone_failure = source_due(state.microphone_phase, &state.microphone_progress);
        let (llm, asr) = {
            let store = shared.store.lock().map_err(|e| e.to_string())?;
            (blocked(&store.db, "llm")?, blocked(&store.db, "asr")?)
        };
        let setup_needed = state.capture_blocker == loppi_protocol::CaptureBlocker::SetupIncomplete;
        let phase = shared.models.lock().map_err(|e| e.to_string())?.phase;
        let model_needs_action = models_need_action(phase);
        let checks = [
            (
                Kind::AudioQuota,
                wants_recording && quota_action,
                !state.storage.audio_quota_reached,
            ),
            (
                Kind::SystemDisk,
                wants_recording && disk_low,
                !state.storage.system_disk_low,
            ),
            (
                Kind::SystemAudio,
                awake && wants_recording && system_failure,
                state.system_recording || !state.system_enabled,
            ),
            (
                Kind::Microphone,
                awake && wants_recording && microphone_failure,
                state.microphone_recording || !state.microphone_enabled,
            ),
            (Kind::CloudLlm, llm, self.cloud_clear(0, llm, now)),
            (Kind::CloudAsr, asr, self.cloud_clear(1, asr, now)),
            (Kind::Setup, wants_recording && setup_needed, !setup_needed),
            (
                Kind::Models,
                wants_recording && model_needs_action,
                matches!(phase, loppi_protocol::ModelPhase::Ready),
            ),
        ];
        let notice = {
            let store = shared.store.lock().map_err(|e| e.to_string())?;
            let active_mask = self.reconcile(&store.db, &checks)?;
            // A denied OS submission must not starve unrelated episodes.
            #[cfg(target_os = "macos")]
            let active_mask =
                self.last_delivery
                    .iter()
                    .enumerate()
                    .fold(active_mask, |mask, (index, last)| {
                        if last
                            .is_some_and(|(_, at)| now.duration_since(at) < Duration::from_secs(60))
                        {
                            mask & !(1 << (index + 1))
                        } else {
                            mask
                        }
                    });
            pending(&store.db, active_mask)?
        };
        #[cfg(target_os = "macos")]
        if let Some(notice) = notice {
            let retry =
                self.last_delivery[notice.kind.code() as usize - 1].is_none_or(|(id, when)| {
                    id != notice.id || now.duration_since(when) >= Duration::from_secs(60)
                });
            // A pending episode may outlive a pause or a transient repair.
            let currently_needed = checks
                .iter()
                .any(|(kind, action, _)| *kind == notice.kind && *action);
            if retry && currently_needed && awake {
                self.last_delivery[notice.kind.code() as usize - 1] = Some((notice.id, now));
                if deliver(&notice) {
                    let store = shared.store.lock().map_err(|e| e.to_string())?;
                    acknowledge(&store.db, notice.id)?;
                    log_delivery(shared, &notice);
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = notice;
        Ok(())
    }

    fn cloud_clear(&mut self, index: usize, blocked: bool, now: Instant) -> bool {
        if blocked {
            self.cloud_clear_since[index] = None;
            return false;
        }
        now.duration_since(*self.cloud_clear_since[index].get_or_insert(now))
            >= Duration::from_secs(60)
    }
}

pub fn log_delivery(shared: &CoreState, notice: &AttentionNotice) {
    let mut event = LogEvent::simple("core", LogLevel::Info, "attention_notification_submitted");
    event.context = Some(loppi_protocol::LogContext {
        cause: Some(notice.kind.token().to_owned()),
        source: match notice.kind {
            Kind::SystemAudio => Some(AudioSource::System),
            Kind::Microphone => Some(AudioSource::Microphone),
            _ => None,
        },
        ..Default::default()
    });
    shared.logs.emit(ClientKind::Core, notice.id, event);
}

#[cfg(target_os = "macos")]
fn deliver(notice: &AttentionNotice) -> bool {
    use std::ffi::{CString, c_char};
    unsafe extern "C" {
        fn loppi_attention_notification(
            key: *const c_char,
            title: *const c_char,
            body: *const c_char,
            action: i32,
        ) -> i32;
    }
    let id = CString::new(notice.id.to_string()).unwrap();
    let (title, body) = notice.kind.message();
    let title = CString::new(title).unwrap();
    let body = CString::new(body).unwrap();
    unsafe {
        loppi_attention_notification(
            id.as_ptr(),
            title.as_ptr(),
            body.as_ptr(),
            notice.kind.code(),
        ) == 1
    }
}

pub fn navigation() -> Option<AttentionNavigation> {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn loppi_last_notification_action() -> u64;
        }
        let packed = unsafe { loppi_last_notification_action() };
        let kind = Kind::from_code((packed & 255) as i32)?;
        Some(AttentionNavigation {
            clicked_ms: packed >> 8,
            kind,
        })
    }
    #[cfg(not(target_os = "macos"))]
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_retry_phase_reaches_the_continuous_source_deadline() {
        for period in [5000u64, 5020, 5500, 6000] {
            for offset in (0..period).step_by(25) {
                let origin = Instant::now();
                let db = Connection::open_in_memory().unwrap();
                let mut t = crate::capture_health::Tracker::default();
                t.intent(true, true, origin);
                let mut attempt_at = 0;
                let mut next = offset;
                let mut wait = 2000;
                let mut id = Uuid::new_v4();
                t.attempt(id);
                while next <= 130_000 {
                    while next >= attempt_at + 3500 {
                        t.ended(id, Some("callbacks stalled"));
                        attempt_at += 3500 + wait;
                        wait = (wait * 2).min(30000);
                    }
                    if next >= attempt_at {
                        id = Uuid::new_v4();
                        t.attempt(id);
                        t.observe(
                            id,
                            &crate::source_process::Progress::default(),
                            origin + Duration::from_millis(next),
                        );
                    }
                    let p = t
                        .project(&db, origin + Duration::from_millis(next))
                        .unwrap();
                    let phase = if p.reason().is_some() {
                        SourcePhase::Unavailable
                    } else {
                        SourcePhase::Starting
                    };
                    if source_due(phase, &p) {
                        break;
                    }
                    next += period;
                }
                assert!(
                    (120_000..=130_000).contains(&next),
                    "{period} {offset} {next}"
                );
            }
        }
        let denied = SourceProgress {
            stage: SourceStage::PermissionDenied,
            ..Default::default()
        };
        assert!(source_due(SourcePhase::Unavailable, &denied));
        assert!(!source_due(SourcePhase::Idle, &denied));
        assert!(!source_due(SourcePhase::Recording, &denied));
    }

    #[test]
    fn delivery_identity_survives_restart_pause_and_escalation_until_real_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notices.sqlite");
        let microphone = (Kind::Microphone, true, false);
        let system = (Kind::SystemAudio, true, false);
        let db = Connection::open(&file).unwrap();
        init(&db).unwrap();
        let mut monitor = Monitor::default();
        let mask = monitor.reconcile(&db, &[microphone, system]).unwrap();
        let first = pending(&db, mask).unwrap().unwrap();
        acknowledge(&db, first.id).unwrap();
        let second = pending(&db, mask).unwrap().unwrap();
        assert_ne!(first.kind, second.kind);
        drop(db);
        let db = Connection::open(file).unwrap();
        let mut monitor = Monitor::default();
        let paused = [
            (Kind::Microphone, false, false),
            (Kind::SystemAudio, false, false),
        ];
        let mask = monitor.reconcile(&db, &paused).unwrap();
        assert!(pending(&db, mask).unwrap().is_none());
        let mask = monitor.reconcile(&db, &[microphone, system]).unwrap();
        assert_eq!(pending(&db, mask).unwrap().unwrap().id, second.id);
        acknowledge(&db, second.id).unwrap();
        let mask = monitor.reconcile(&db, &[microphone, system]).unwrap();
        assert!(pending(&db, mask).unwrap().is_none());
        monitor
            .reconcile(&db, &[(first.kind, false, true)])
            .unwrap();
        let mask = monitor.reconcile(&db, &[microphone, system]).unwrap();
        let third = pending(&db, mask).unwrap().unwrap();
        assert_eq!(third.kind, first.kind);
        assert_ne!(third.id, first.id);
    }
}
