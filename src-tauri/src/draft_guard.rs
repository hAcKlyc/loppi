//! The main WebView owns draft contents. Only the presence flag crosses the
//! bridge. Intercept before stopping EntryRuntime or Core, including Dock Quit.
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{Emitter, Manager};

static ACTIVE: AtomicBool = AtomicBool::new(false);

#[tauri::command]
pub fn set_draft_guard(window: tauri::WebviewWindow, active: bool) {
    if window.label() == "main" {
        ACTIVE.store(active, Ordering::Release);
    }
}

#[tauri::command]
pub fn quit_after_drafts(window: tauri::WebviewWindow) {
    if window.label() == "main" {
        // Approval covers only this transition. Continuing after a failed
        // quit must still protect drafts on the next attempt.
        crate::lifecycle::quit_after_drafts(window.app_handle());
    }
}

pub fn intercept(app: &tauri::AppHandle) -> bool {
    if !ACTIVE.load(Ordering::Acquire) {
        return false;
    }
    let Some(window) = app.get_webview_window("main") else {
        return false;
    };
    let _ = window.show();
    let _ = window.unminimize();
    let _ = window.set_focus();
    let _ = window.emit("loppi-quit-request", ());
    true
}
