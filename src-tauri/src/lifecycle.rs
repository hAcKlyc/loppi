//! Only the transition and the UI notification run on the event loop.
//! Never hold the view lock across an IPC call or main-thread dispatch.
use crate::entry::EntryRuntime;
use serde::Serialize;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager};

#[derive(Clone, Copy, Serialize, PartialEq, Debug, Default)]
#[serde(rename_all = "snake_case")]
enum Phase {
    #[default]
    Running,
    Connecting,
    Disconnected,
    Updating,
    Stopping,
    Unconfirmed,
    Checking,
    Continuing,
    Finished,
}
use Phase::*;

#[derive(Clone, Default, Serialize)]
pub struct View {
    phase: Phase,
    sequence: u64,
    observation_floor: u64,
    playback_epoch: u64,
    message: String,
}

impl View {
    // Only a new quit needs approval. Continuing after an unconfirmed
    // shutdown returns to Running and therefore re-arms the draft guard.
    fn needs_draft_check(&self) -> bool {
        matches!(self.phase, Running | Connecting | Disconnected)
    }

    fn transition(&mut self, next: Phase, message: String) -> bool {
        let valid = matches!(
            (self.phase, next),
            (
                Running | Connecting | Disconnected,
                Connecting | Running | Disconnected | Updating | Stopping
            ) | (Updating, Running | Finished)
                | (Stopping, Unconfirmed | Finished)
                | (Unconfirmed, Checking | Continuing | Stopping)
                | (Checking, Unconfirmed)
                | (Continuing, Running | Unconfirmed)
        );
        if valid {
            if matches!(next, Updating | Stopping) {
                self.playback_epoch += 1;
            }
            self.phase = next;
            self.message = message;
            self.sequence += 1;
        }
        valid
    }
}

#[derive(Default)]
pub struct Coordinator(Mutex<View>);

fn set(app: &AppHandle, next: Phase, message: String) -> bool {
    let snapshot = {
        let state = app.state::<Coordinator>();
        let mut view = state.0.lock().unwrap();
        if !view.transition(next, message) {
            return false;
        }
        if matches!(next, Connecting | Updating | Stopping) {
            let runtime = app.state::<Arc<EntryRuntime>>();
            if next != Connecting {
                runtime.suspend();
            }
            view.observation_floor = runtime.invalidate_observation();
        }
        view.clone()
    };
    let _ = app.emit_to("main", "loppi-lifecycle", snapshot);
    true
}

pub fn listen(app: &AppHandle) {
    let host = app.clone();
    loppi_protocol::set_gui_recovery_listener(move |status| {
        crate::startup::mark(match &status {
            None => "handshake_begin",
            Some(Ok(())) => "handshake_ready",
            Some(Err(_)) => "handshake_error",
        });
        let (phase, message) = match status {
            None => (Connecting, String::new()),
            Some(Ok(())) => (Running, String::new()),
            Some(Err(reason)) => (Disconnected, connection_message(&reason)),
        };
        if desktop_lifecycle(host.clone()).phase != Updating {
            set(&host, phase, message);
        }
    });
}

// Do not put raw OS/transport errors into a user-facing connection banner.
fn connection_message(reason: &str) -> String {
    match reason {
        "后台来自更新的 loppi，请打开已安装的最新版本"
        | "另一个版本的 loppi 正在使用后台，请退出旧版应用后重试"
        | "loppi 后台仍在结束任务，请稍后重试" => reason.to_owned(),
        _ => "暂时无法连接本机后台，请稍后重试".into(),
    }
}

// Quit and owner inspection can fail before reaching Core. Those errors
// include OS details and paths. Only project actionable, content-free text.
pub(crate) fn shutdown_message(reason: &str) -> &'static str {
    match reason {
        "后台版本已改变，未向其他版本发出退出指令" | "后台版本已改变，请使用对应版本的应用" => {
            "另一个版本的 loppi 正在运行，请先退出该版本再重试"
        }
        "无法停止回放，请重试" | "停止回放超时，请重试" => {
            "回放尚未停止，请稍后重试"
        }
        _ => "暂时无法确认后台是否已停止，请稍后重试",
    }
}

pub fn playback_allowed(app: &AppHandle) -> bool {
    matches!(
        desktop_lifecycle(app.clone()).phase,
        Running | Connecting | Disconnected
    )
}

pub fn freeze(app: &AppHandle) {
    loppi_protocol::freeze_gui_requests();
    app.state::<Arc<EntryRuntime>>().suspend();
    crate::startup::mark("draining");
}

pub fn start_update(app: &AppHandle) -> Result<(), String> {
    if !set(app, Updating, String::new()) {
        return Err("请先核查后台退出状态".into());
    }
    crate::startup::mark("update_requested");
    Ok(())
}
pub fn installed(app: &AppHandle) {
    set(app, Finished, String::new());
    crate::startup::mark("restart");
}
pub fn end_update(app: &AppHandle) {
    crate::startup::mark("update_failed");
    set(app, Running, String::new());
    app.state::<Arc<EntryRuntime>>()
        .resume_after_update_failure();
}
pub fn finished(app: &AppHandle) -> bool {
    desktop_lifecycle(app.clone()).phase == Finished
}

#[tauri::command]
pub fn desktop_lifecycle(app: AppHandle) -> View {
    app.state::<Coordinator>().0.lock().unwrap().clone()
}

pub fn request_quit(app: &AppHandle) {
    // Native Cmd-Q, Dock Quit and ExitRequested all pass through here.
    if desktop_lifecycle(app.clone()).needs_draft_check() && crate::draft_guard::intercept(app) {
        return;
    }
    quit_after_drafts(app);
}

pub(crate) fn quit_after_drafts(app: &AppHandle) {
    if !set(app, Stopping, String::new()) {
        return;
    }
    crate::startup::mark("shutdown_requested");
    freeze(app);
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.show();
        let _ = main.set_focus();
    }
    let host = app.clone();
    tauri::async_runtime::spawn_blocking(
        move || match crate::playback_output::stop_for_transition(&host)
            .and_then(|_| loppi_protocol::quit_gui_core())
        {
            Ok(()) => {
                crate::startup::mark("owner_released");
                host.state::<Arc<EntryRuntime>>().stop();
                set(&host, Finished, String::new());
                host.exit(0);
            }
            Err(reason) => {
                crate::startup::mark("shutdown_unconfirmed");
                set(&host, Unconfirmed, shutdown_message(&reason).into());
            }
        },
    );
}

#[tauri::command]
pub async fn lifecycle_action(
    app: AppHandle,
    window: tauri::WebviewWindow,
    action: String,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("请从主窗口操作".into());
    }
    if action == "quit" {
        request_quit(&app);
        return Ok(());
    }
    let next = match action.as_str() {
        "check" => Checking,
        "continue" => Continuing,
        "retry" => Connecting,
        _ => return Err("未知操作".into()),
    };
    if !set(&app, next, String::new()) {
        return Err("当前操作尚未结束".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        if next == Connecting {
            match loppi_protocol::retry_gui_connection() {
                Ok(()) => {
                    app.state::<Arc<EntryRuntime>>().refresh(&app);
                    if desktop_lifecycle(app.clone()).phase == Connecting {
                        match app.state::<Arc<EntryRuntime>>().snapshot().error {
                            Some(error) => {
                                set(&app, Disconnected, connection_message(&error));
                            }
                            None => {
                                set(&app, Running, String::new());
                            }
                        }
                    }
                }
                Err(reason) => {
                    set(&app, Disconnected, connection_message(&reason));
                }
            }
            return;
        }
        let result = loppi_protocol::check_gui_owner().and_then(|alive| {
            if next == Continuing {
                loppi_protocol::resume_gui_core()?;
            }
            Ok(alive)
        });
        match result {
            Ok(_) if next == Continuing => {
                set(&app, Running, String::new());
                app.state::<Arc<EntryRuntime>>().continue_observing();
            }
            Ok(alive) => {
                set(
                    &app,
                    Unconfirmed,
                    if alive {
                        "后台仍在运行"
                    } else {
                        "后台已停止，可以再次退出或继续使用"
                    }
                    .into(),
                );
            }
            Err(reason) => {
                crate::startup::mark("owner_check_failed");
                set(&app, Unconfirmed, shutdown_message(&reason).into());
            }
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn draft_approval_covers_quit_retries_but_expires_when_returning_to_work() {
        let mut state = View::default();
        assert!(state.needs_draft_check());
        for phase in [Connecting, Disconnected] {
            assert!(state.transition(phase, String::new()));
            assert!(state.needs_draft_check());
        }
        for phase in [
            Stopping,
            Unconfirmed,
            Checking,
            Unconfirmed,
            Stopping,
            Unconfirmed,
            Continuing,
        ] {
            assert!(state.transition(phase, String::new()));
            assert!(!state.needs_draft_check());
        }
        assert!(state.transition(Running, String::new()));
        assert!(state.needs_draft_check());
    }

    #[test]
    fn failed_exit_or_update_keeps_playback_invalidation_on_resume() {
        let mut view = View::default();
        for phase in [
            Stopping,
            Unconfirmed,
            Continuing,
            Running,
            Connecting,
            Running,
        ] {
            assert!(view.transition(phase, String::new()));
            assert_eq!(view.playback_epoch, 1);
        }
        assert!(view.transition(Updating, String::new()));
        assert!(view.transition(Running, String::new()));
        assert_eq!(view.playback_epoch, 2);
    }

    #[test]
    fn shutdown_does_not_echo_transport_errors_or_paths() {
        for reason in ["Is a directory (os error 21)", "后台未能退出：/tmp/private"] {
            assert_eq!(
                shutdown_message(reason),
                "暂时无法确认后台是否已停止，请稍后重试"
            );
        }
        assert!(shutdown_message("后台版本已改变，请使用对应版本的应用").contains("版本"));
        assert!(shutdown_message("停止回放超时，请重试").contains("回放"));
    }

    #[test]
    fn installer_is_exclusive_and_cannot_reactivate_after_success() {
        let mut view = View::default();
        assert!(view.transition(Updating, String::new()));
        assert!(!view.transition(Connecting, String::new()));
        assert!(!view.transition(Stopping, String::new()));
        assert!(view.transition(Finished, String::new()));
        assert!(!view.transition(Running, String::new()));
        assert!(
            !connection_message("Resource temporarily unavailable (os error 35)")
                .contains("os error")
        );
    }

    #[test]
    fn failure_late_reconnect_check_and_continue_are_serial() {
        let mut state = View::default();
        for _ in 0..20 {
            for (next, expected) in [
                (Stopping, true),
                (Stopping, false),
                (Running, false),
                (Unconfirmed, true),
                (Checking, true),
                (Continuing, false),
                (Unconfirmed, true),
                (Continuing, true),
                (Stopping, false),
                (Running, true),
            ] {
                assert_eq!(state.transition(next, String::new()), expected);
            }
        }
        assert!(state.transition(Updating, String::new()));
        assert!(!state.transition(Stopping, String::new()));
        for next in [Running, Stopping, Finished] {
            assert!(state.transition(next, String::new()));
        }
        assert!(!state.transition(Running, String::new()));
    }
}
