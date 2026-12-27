//! Per-source evidence. The supervisor owns recording intent; helper heartbeats
//! and opening a new device are deliberately not recovery transitions.
use crate::source_process::Progress;
use loppi_protocol::{AudioSource, SourceProgress, SourceStage};
use rusqlite::OptionalExtension;
use std::time::{Duration, Instant};
use uuid::Uuid;

// A normal sealed block spans five seconds. Leave room for a UI refresh
// before the 15 second user-visible deadline.
const STALE: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct Runtime {
    pub microphone: Tracker,
    pub system: Tracker,
}
impl Runtime {
    pub fn get_mut(&mut self, source: AudioSource) -> &mut Tracker {
        match source {
            AudioSource::Microphone => &mut self.microphone,
            AudioSource::System => &mut self.system,
        }
    }
}

#[derive(Default)]
pub struct Tracker {
    wanted_since: Option<Instant>,
    active_since: Option<Instant>,
    accumulated: Duration,
    session: Option<Uuid>,
    accepted: u64,
    frames: u64,
    last_save: Option<Instant>,
    last_sample: Option<Instant>,
    saved_until_ms: Option<i64>,
    failed: bool,
    denied: bool,
    permission_recheck: bool,
    retry_pending: bool,
}

impl Tracker {
    pub fn intent(&mut self, wanted: bool, awake: bool, now: Instant) {
        if !wanted {
            *self = Self::default();
            return;
        }
        self.wanted_since.get_or_insert(now);
        if awake {
            self.active_since.get_or_insert(now);
        } else if let Some(at) = self.active_since.take() {
            self.accumulated += now.saturating_duration_since(at);
        }
    }

    pub fn request_retry(&mut self) {
        self.retry_pending = true;
    }

    /// A recovery or a new attempt supersedes the request. If the fault
    /// still owns a helper, stop it through the normal drain/reap path before
    /// replacing it. A backoff-only source has no helper to drain.
    pub fn take_retry(
        &mut self,
        slot: Option<&std::sync::atomic::AtomicBool>,
        now: Instant,
    ) -> bool {
        if !std::mem::take(&mut self.retry_pending)
            || !matches!(
                self.stage(now, None),
                SourceStage::NoSamples | SourceStage::SaveStalled | SourceStage::PermissionDenied
            )
        {
            return false;
        }
        if let Some(stop) = slot {
            stop.store(true, std::sync::atomic::Ordering::Release);
        }
        true
    }

    pub fn attempt(&mut self, session: Uuid) {
        self.retry_pending = false;
        self.session = Some(session);
        self.accepted = 0;
        self.frames = 0;
        self.last_sample = None;
    }

    pub fn observe(&mut self, session: Uuid, message: &Progress, now: Instant) {
        if self.session != Some(session) {
            return;
        }
        let Some(metrics) = &message.capture else {
            return;
        };
        if metrics.accepted_frames > self.accepted {
            self.accepted = metrics.accepted_frames;
            self.last_sample =
                now.checked_sub(Duration::from_millis(metrics.accepted_age_ms.unwrap_or(0)));
        }
        if message.frames > self.frames
            && message.saved_until_ms.is_some()
            && self.accepted > 0
            && metrics
                .durable_age_ms
                .is_some_and(|age| age < STALE.as_millis() as u64)
        {
            let saved = now
                .checked_sub(Duration::from_millis(metrics.durable_age_ms.unwrap_or(0)))
                .unwrap_or(now);
            self.frames = message.frames;
            self.last_save = Some(saved);
            self.saved_until_ms = message.saved_until_ms;
            self.retry_pending = false;
            self.failed = false;
            self.denied = false;
            self.permission_recheck = false;
            self.active_since = self.active_since.map(|t| t.max(saved));
            self.accumulated = Duration::ZERO;
        }
    }

    pub fn permission_recheck(&self) -> bool {
        self.permission_recheck && !self.denied
    }

    pub fn ended(&mut self, session: Uuid, error: Option<&str>) {
        if self.session != Some(session) {
            return;
        }
        self.session = None;
        self.failed |= error.is_some();
        // A failed Tap probe warrants a recheck, not a denial. Keep the
        // diagnosis across automatic retries until a durable block arrives.
        self.permission_recheck |= error.is_some_and(|e| e.contains("permission probe"));
        if let Some(error) = error {
            self.denied |= matches!(error,
                "microphone permission unavailable (status 1)" |
                "microphone permission unavailable (status 2)")
                // A legacy SCK preflight failure is explicit. An unsuccessful
                // Tap probe, timeout, or zero frames does not prove denial.
                || cfg!(target_os="macos") && error == "system audio capture failed at stage 7";
        }
    }

    fn stage(&self, now: Instant, confirmed: Option<i64>) -> SourceStage {
        let Some(start) = self.wanted_since else {
            return SourceStage::Idle;
        };
        if self.denied {
            return SourceStage::PermissionDenied;
        }
        let recent = |t: Instant| now.saturating_duration_since(t) < STALE;
        if self.session.is_some()
            && self.frames > 0
            && self.last_save.is_some_and(recent)
            && self.last_sample.is_some_and(recent)
        {
            if self
                .saved_until_ms
                .is_some_and(|end| confirmed.is_none_or(|db| end.saturating_sub(db) >= 5_000))
            {
                return SourceStage::Indexing;
            }
            return SourceStage::Saved;
        }
        let updated = self.last_save.unwrap_or(start);
        if self.failed || !recent(updated) {
            if self.last_sample.is_some_and(recent) {
                SourceStage::SaveStalled
            } else {
                SourceStage::NoSamples
            }
        } else if self.accepted != 0 {
            SourceStage::Buffering
        } else {
            SourceStage::Connecting
        }
    }

    pub fn project(
        &self,
        db: &rusqlite::Connection,
        now: Instant,
    ) -> Result<SourceProgress, String> {
        let confirmed = if let Some(session) = self.session.filter(|_| self.frames > 0) {
            db.query_row(
                "SELECT last_confirmed_ms FROM recording_sessions WHERE id=?1 AND last_confirmed_ms>started_ms",
                [session.to_string()], |row| row.get::<_,i64>(0)
            ).optional().map_err(|e|e.to_string())?
        } else {
            None
        };
        let elapsed = self.accumulated
            + self
                .active_since
                .map_or(Duration::ZERO, |at| now.saturating_duration_since(at));
        Ok(SourceProgress {
            stage: self.stage(now, confirmed),
            saved_until_ms: self.saved_until_ms,
            confirmed_until_ms: confirmed,
            active_without_progress_ms: elapsed.as_millis() as u64,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::MetricsView;
    use SourceStage::*;
    fn sample(frames: u64) -> Progress {
        let mut p = Progress::default();
        p.frames = frames;
        p.saved_until_ms = (frames > 0).then_some(5_000);
        p.capture = Some(MetricsView {
            accepted_frames: 240_000,
            accepted_age_ms: Some(0),
            durable_age_ms: (frames != 0).then_some(0),
            ..Default::default()
        });
        p
    }

    #[test]
    fn retry_stops_only_the_stuck_attempt_and_respects_pause_or_recovery() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let origin = Instant::now();
        let now = origin + Duration::from_secs(12);
        let mut t = Runtime::default();
        let mic_stop = AtomicBool::new(false);
        let sys_stop = AtomicBool::new(false);
        let id = Uuid::new_v4();
        t.microphone.intent(true, true, origin);
        t.microphone.attempt(id);
        t.system.intent(true, true, origin);
        t.system.attempt(id);
        t.system.observe(id, &sample(240_000), now);
        t.microphone.observe(id, &Progress::default(), now);
        t.microphone.request_retry();
        t.microphone.request_retry();
        assert!(t.microphone.take_retry(Some(&mic_stop), now));
        assert!(mic_stop.load(Ordering::Acquire));
        assert!(!t.microphone.take_retry(None, now));
        assert!(!t.system.take_retry(Some(&sys_stop), now));
        assert!(!sys_stop.load(Ordering::Acquire));

        t.microphone.ended(id, Some("stopped"));
        t.microphone.request_retry();
        assert!(t.microphone.take_retry(None, now));
        t.microphone.attempt(id);
        t.microphone.request_retry();
        t.microphone.observe(id, &sample(240_000), now);
        assert!(!t.microphone.take_retry(Some(&sys_stop), now));
        t.microphone.request_retry();
        t.microphone.intent(false, true, now);
        assert!(!t.microphone.take_retry(Some(&sys_stop), now));
        assert!(!sys_stop.load(Ordering::Acquire));
    }

    #[test]
    fn readiness_and_late_old_progress_cannot_recover_another_source_or_session() {
        let mut runtime = Runtime::default();
        let at = Instant::now();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let mic = &mut runtime.microphone;
        mic.intent(true, true, at);
        mic.attempt(a);
        mic.observe(a, &Progress::default(), at);
        assert_eq!(mic.stage(at, None), Connecting);
        mic.observe(a, &sample(0), at);
        assert_eq!(mic.stage(at, None), Buffering);
        let stalled = at + Duration::from_secs(12);
        let mut waiting = sample(0);
        waiting.capture.as_mut().unwrap().accepted_frames += 10;
        mic.observe(a, &waiting, stalled);
        assert_eq!(mic.stage(stalled, None), SaveStalled);
        mic.ended(a, Some("failure"));
        mic.attempt(b);
        mic.observe(a, &sample(240_000), stalled);
        assert_eq!(mic.stage(stalled, Some(5000)), NoSamples);
        mic.observe(b, &sample(240_000), stalled);
        assert_eq!(mic.stage(stalled, None), Indexing);
        assert_eq!(mic.stage(stalled, Some(5000)), Saved);
        assert_eq!(runtime.system.stage(stalled, None), Idle);
    }

    #[test]
    fn permission_probe_recheck_tracks_the_session_until_durable_recovery() {
        let mut t = Tracker::default();
        let at = Instant::now();
        let first = Uuid::new_v4();
        let next = Uuid::new_v4();
        t.intent(true, true, at);
        t.attempt(first);
        t.ended(
            first,
            Some("system audio permission probe received no frames"),
        );
        assert!(t.permission_recheck());
        assert_eq!(t.stage(at, None), NoSamples);
        t.attempt(next);
        t.observe(first, &sample(240_000), at);
        t.observe(next, &sample(0), at);
        assert!(t.permission_recheck());
        t.observe(next, &sample(240_000), at);
        assert!(!t.permission_recheck());
        t.ended(next, Some("system audio permission probe timed out"));
        assert!(t.permission_recheck());
        t.intent(false, true, at);
        assert!(!t.permission_recheck());
    }

    #[test]
    fn sleep_is_excluded_and_only_explicit_denial_escalates() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        let mut t = Tracker::default();
        let session = Uuid::new_v4();
        let at = Instant::now();
        t.intent(true, true, at);
        t.attempt(session);
        t.ended(session, Some("system audio permission probe timed out"));
        assert_eq!(t.stage(at, None), NoSamples);
        t.intent(true, false, at + Duration::from_secs(20));
        t.intent(true, true, at + Duration::from_secs(80));
        assert_eq!(
            t.project(&db, at + Duration::from_secs(90))
                .unwrap()
                .active_without_progress_ms,
            30_000
        );
        t.attempt(session);
        t.ended(
            session,
            Some("microphone permission unavailable (status 2)"),
        );
        assert_eq!(t.stage(at, None), PermissionDenied);
        t.intent(false, false, at);
        assert_eq!(t.stage(at, None), Idle);
    }

    #[test]
    fn ten_minutes_of_silent_samples_keep_saving_even_with_a_delayed_database() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        let session = Uuid::new_v4();
        db.execute_batch("CREATE TABLE recording_sessions(id TEXT PRIMARY KEY, started_ms INTEGER, last_confirmed_ms INTEGER)").unwrap();
        db.execute(
            "INSERT INTO recording_sessions VALUES(?1,1000,1000)",
            [session.to_string()],
        )
        .unwrap();
        let mut t = Tracker::default();
        let start = Instant::now();
        t.intent(true, true, start);
        t.attempt(session);
        for i in 1..=120 {
            let frames = i * 240_000;
            let end = 1000 + i as i64 * 5000;
            let mut p = sample(frames);
            p.saved_until_ms = Some(end);
            p.capture.as_mut().unwrap().accepted_frames = frames;
            let saved = start + Duration::from_secs(i * 5);
            t.observe(session, &p, saved);
            let lag = t.project(&db, saved).unwrap();
            assert_eq!(lag.stage, Indexing);
            assert!(lag.recording());
            assert_eq!(lag.saved_until_ms, Some(end));
            assert!(lag.confirmed_until_ms.is_none());
        }
        db.execute("UPDATE recording_sessions SET last_confirmed_ms=601000", [])
            .unwrap();
        let now = start + Duration::from_secs(601);
        let caught_up = t.project(&db, now).unwrap();
        assert_eq!(caught_up.stage, Saved);
        assert_eq!(caught_up.confirmed_until_ms, Some(601000));
        let stale = t.project(&db, now + Duration::from_secs(10)).unwrap();
        assert!(!stale.recording());
        assert_eq!(stale.stage, NoSamples);
    }
}
