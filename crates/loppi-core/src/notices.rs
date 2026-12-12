use crate::{AudioSource, CoreState, LogEvent, LogLevel, capacity};
use loppi_protocol::{
    AttentionKind as Kind, AttentionNavigation, AttentionNotice, ClientKind, SourcePhase,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub fn init(db: &Connection) -> Result<(), String> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS attention_notices(
             kind INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, submitted INTEGER NOT NULL DEFAULT 0
         );",
    )
    .map_err(|e| e.to_string())
}

pub fn pending(db: &Connection, mask: i32) -> Result<Option<AttentionNotice>, String> {
    db.query_row(
        "SELECT kind,id FROM attention_notices WHERE submitted=0 AND (1<<kind)&?1!=0 ORDER BY kind LIMIT 1",
        [mask],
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
                && (state.storage.recycle_delete_failed || state.storage.can_recycle == Some(false))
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
    let awake = crate::resources::power().sleeping == 0;
    let model_phase = shared.models.lock().map_err(|e| e.to_string())?.phase;
    let kinds = [
        (Kind::AudioQuota, recording && quota_needs_action(state)),
        (
            Kind::SystemDisk,
            recording
                && state.storage.system_disk_low
                && (!state.storage.disk_space_known
                    || state.disk_free_bytes <= capacity::DISK_RESUME_BYTES),
        ),
        (
            Kind::SystemAudio,
            awake && recording && state.system_phase == SourcePhase::Unavailable,
        ),
        (
            Kind::Microphone,
            awake && recording && state.microphone_phase == SourcePhase::Unavailable,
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
    attention_since: [Option<Instant>; 8],
    cloud_clear_since: [Option<Instant>; 2],
    last_sample: Option<Instant>,
    #[cfg(target_os = "macos")]
    last_delivery: Option<(Uuid, Instant)>,
}

impl Monitor {
    pub fn tick(&mut self, shared: &CoreState) -> Result<(), String> {
        let now = Instant::now();
        if !shared.normal_run.load(std::sync::atomic::Ordering::Acquire)
            || self
                .last_sample
                .is_some_and(|last| now.duration_since(last) < Duration::from_secs(5))
        {
            return Ok(());
        }
        self.last_sample = Some(now);
        let state = shared.service_state()?;
        let power = crate::resources::power();
        let awake = power.sleeping == 0 && crate::system_audio::main_display_asleep() != Some(true);
        let wants_recording = state.enabled_intent && !state.paused_intent;
        let disk_low = state.storage.system_disk_low
            && (!state.storage.disk_space_known
                || state.disk_free_bytes <= capacity::DISK_RESUME_BYTES);
        let quota_action = quota_needs_action(&state);
        let system_failure = state.system_phase == SourcePhase::Unavailable;
        let microphone_failure = state.microphone_phase == SourcePhase::Unavailable;
        let (llm, asr, system_durable, mic_durable) = {
            let store = shared.store.lock().map_err(|e| e.to_string())?;
            let durable = |source: &str| {
                store
                    .db
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM recording_sessions
                 WHERE source=?1 AND state='open' AND last_confirmed_ms>started_ms)",
                        [source],
                        |row| row.get::<_, bool>(0),
                    )
                    .map_err(|e| e.to_string())
            };
            (
                blocked(&store.db, "llm")?,
                blocked(&store.db, "asr")?,
                state.system_recording && durable("system")?,
                state.microphone_recording && durable("microphone")?,
            )
        };
        let setup_needed = state.capture_blocker == loppi_protocol::CaptureBlocker::SetupIncomplete;
        let phase = shared.models.lock().map_err(|e| e.to_string())?.phase;
        let model_needs_action = models_need_action(phase);
        let checks = [
            (
                Kind::AudioQuota,
                wants_recording && quota_action,
                !state.storage.audio_quota_reached,
                if state.storage.recycle_audio { 120 } else { 0 },
            ),
            (
                Kind::SystemDisk,
                wants_recording && disk_low,
                !state.storage.system_disk_low,
                120,
            ),
            (
                Kind::SystemAudio,
                awake && wants_recording && system_failure,
                system_durable || !state.system_enabled,
                120,
            ),
            (
                Kind::Microphone,
                awake && wants_recording && microphone_failure,
                mic_durable || !state.microphone_enabled,
                120,
            ),
            (Kind::CloudLlm, llm, self.cloud_clear(0, llm, now), 0),
            (Kind::CloudAsr, asr, self.cloud_clear(1, asr, now), 0),
            (
                Kind::Setup,
                wants_recording && setup_needed,
                !setup_needed,
                0,
            ),
            (
                Kind::Models,
                wants_recording && model_needs_action,
                matches!(phase, loppi_protocol::ModelPhase::Ready),
                0,
            ),
        ];
        let active_mask = checks
            .iter()
            .filter(|(_, action, _, _)| *action)
            .fold(0, |mask, (kind, _, _, _)| mask | 1 << kind.code());
        let notice = {
            let store = shared.store.lock().map_err(|e| e.to_string())?;
            for (index, (kind, needs_action, recovered, wait)) in checks.into_iter().enumerate() {
                if recovered {
                    store
                        .db
                        .execute("DELETE FROM attention_notices WHERE kind=?1", [kind.code()])
                        .map_err(|e| e.to_string())?;
                }
                if !needs_action {
                    self.attention_since[index] = None;
                    continue;
                }
                let since = *self.attention_since[index].get_or_insert(now);
                if now.duration_since(since) >= Duration::from_secs(wait) {
                    store
                        .db
                        .execute(
                            "INSERT OR IGNORE INTO attention_notices(kind,id) VALUES(?1,?2)",
                            params![kind.code(), Uuid::new_v4().to_string()],
                        )
                        .map_err(|e| e.to_string())?;
                }
            }
            pending(&store.db, active_mask)?
        };
        #[cfg(target_os = "macos")]
        if let Some(notice) = notice {
            let retry = self.last_delivery.is_none_or(|(id, when)| {
                id != notice.id || now.duration_since(when) >= Duration::from_secs(60)
            });
            // A pending episode may outlive a pause or a transient repair.
            let currently_needed = checks
                .iter()
                .any(|(kind, action, _, _)| *kind == notice.kind && *action);
            if retry && currently_needed && awake {
                self.last_delivery = Some((notice.id, now));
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
