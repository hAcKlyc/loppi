//! Rechecks run off the capture supervisor. Both timer and UI use the same
//! per-component ticket. A resource refusal is not a broken model.
use crate::{CoreState, LogEvent, LogLevel, check_speech_load, finish_model};
use loppi_protocol::ClientKind;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub enum Trigger {
    Startup,
    Manual,
    Timer,
}
#[derive(Default)]
pub struct Checks {
    speech: Slot,
    speaker: Slot,
}
#[derive(Default)]
struct Slot {
    generation: u64,
    running: bool,
    retry: Option<Instant>,
    failures: u32,
}

impl Slot {
    fn reserve(&mut self, trigger: Trigger, now: Instant, requested: bool) -> Option<u64> {
        if self.running
            || !requested
            || matches!(trigger, Trigger::Timer) && self.retry.is_none_or(|t| t > now)
        {
            return None;
        }
        self.generation += 1;
        self.running = true;
        self.retry = None;
        Some(self.generation)
    }

    fn finish(&mut self, ticket: u64, now: Instant, deferred: bool) -> bool {
        if !self.running || ticket != self.generation {
            return false;
        }
        self.running = false;
        if deferred {
            // Leave room for the one-second governor sampling interval.
            let delay = (2u64 << self.failures.min(4)).min(29);
            self.retry = Some(now + Duration::from_secs(delay));
            self.failures = self.failures.saturating_add(1);
        } else {
            self.failures = 0;
        }
        true
    }
}

pub fn request(shared: &Arc<CoreState>, trigger: Trigger, correlation: Uuid) {
    let normal = shared.normal_run.load(Ordering::Acquire);
    if shared.model_stop.load(Ordering::Acquire) || matches!(trigger, Trigger::Timer) && !normal {
        return;
    }
    let now = Instant::now();
    let tickets = {
        let mut checks = shared.model_checks.lock().unwrap();
        if matches!(trigger, Trigger::Timer)
            && checks.speech.retry.is_none()
            && checks.speaker.retry.is_none()
        {
            return;
        }
        let mut state = shared.models.lock().unwrap();
        let (speech, speaker) = if matches!(trigger, Trigger::Manual) {
            crate::begin_model_check(&mut state)
        } else {
            (true, true)
        };
        [
            checks.speech.reserve(trigger, now, speech),
            checks.speaker.reserve(trigger, now, speaker),
        ]
    };
    for (speaker, ticket) in [false, true].into_iter().zip(tickets) {
        let Some(ticket) = ticket else { continue };
        let shared = Arc::clone(shared);
        std::thread::spawn(move || {
            let cancelled = || {
                shared.model_stop.load(Ordering::Acquire)
                    || normal && !shared.normal_run.load(Ordering::Acquire)
            };
            // The pack is immutable for a build. A concurrent installer or
            // development asset swap invalidates a completed validation.
            let before = shared.model_assets.revision(speaker);
            let mut result = if cancelled() {
                Err("model_resources_busy".into())
            } else if speaker {
                shared.model_assets.verify(true)
            } else {
                check_speech_load(
                    &shared.models,
                    &shared.resources,
                    &shared.model_assets,
                    &cancelled,
                )
            };
            if cancelled() {
                result = Err("model_resources_busy".into());
            } else if shared.model_assets.revision(speaker) != before {
                // This check no longer describes the installed package. Never
                // publish an old Ready or keep using a replaced model.
                result = Err("model_assets_changed".into());
            }
            let deferred = matches!(
                result.as_ref().err().map(String::as_str),
                Some("model_resources_busy" | "model_assets_changed")
            );
            let mut checks = shared.model_checks.lock().unwrap();
            let slot = if speaker {
                &mut checks.speaker
            } else {
                &mut checks.speech
            };
            if !slot.finish(ticket, Instant::now(), deferred)
                || shared.model_stop.load(Ordering::Acquire)
            {
                return;
            }
            let error = result.as_ref().err().cloned();
            finish_model(&shared.models, speaker, result);
            drop(checks);
            let mut event = LogEvent::simple(
                "models",
                if error.is_none() || deferred {
                    LogLevel::Info
                } else {
                    LogLevel::Error
                },
                if deferred {
                    "check_deferred"
                } else if error.is_some() {
                    "check_failed"
                } else {
                    "checked"
                },
            );
            event.correlation_id = Some(correlation);
            event.error_code = error;
            shared.logs.emit(ClientKind::Core, correlation, event);
            if let Some(waker) = shared.notice_waker.get() {
                waker.unpark();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pressure_for_40s_then_one_recheck_even_with_competing_manual_retry() {
        let mut s = Slot::default();
        let at = Instant::now();
        let mut attempts = vec![];
        for t in 0..=80 {
            let now = at + Duration::from_secs(t);
            let Some(ticket) = s.reserve(
                if t == 0 {
                    Trigger::Startup
                } else {
                    Trigger::Timer
                },
                now,
                true,
            ) else {
                continue;
            };
            attempts.push(t);
            assert_eq!(s.reserve(Trigger::Manual, now, true), None);
            assert!(!s.finish(ticket - 1, now, false));
            assert!(s.finish(ticket, now, t < 40));
        }
        assert_eq!(attempts, [0, 2, 6, 14, 30, 59]);
        assert!(!s.running);
        assert!(s.retry.is_none());
    }
    #[test]
    fn no_automatic_reload_after_definitive_failure() {
        let mut slot = Slot::default();
        let now = Instant::now();
        let ticket = slot.reserve(Trigger::Startup, now, true).unwrap();
        assert!(slot.finish(ticket, now, false));
        assert_eq!(
            slot.reserve(Trigger::Timer, now + Duration::from_secs(3600), true),
            None
        );
        assert!(slot.reserve(Trigger::Manual, now, true).is_some());
    }
}
