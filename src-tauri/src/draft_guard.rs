//! The main WebView owns draft contents. Only the presence flag crosses the
//! bridge. Intercept before stopping EntryRuntime or Core, including Dock Quit.
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{Emitter, Manager};

static ACTIVE: AtomicBool = AtomicBool::new(false);
static APPROVED: AtomicBool = AtomicBool::new(false);

#[tauri::command]
pub fn set_draft_guard(window: tauri::WebviewWindow, active: bool) {
    if window.label() == "main" {
        ACTIVE.store(active, Ordering::Release);
    }
}

#[tauri::command]
pub fn quit_after_drafts(window: tauri::WebviewWindow) {
    if window.label() == "main" {
        // Only skip one ExitRequested. If Core refuses to stop, a later Quit
        // must still protect the drafts retained by the main WebView.
        APPROVED.store(true, Ordering::Release);
        window.app_handle().exit(0);
    }
}

pub fn should_prompt(code: Option<i32>) -> bool {
    // Install is confirmed before stopping Core. Tauri restart is irreversible.
    code != Some(tauri::RESTART_EXIT_CODE) && !APPROVED.swap(false, Ordering::AcqRel)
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

#[cfg(target_os = "macos")]
pub fn install(app: &tauri::AppHandle) {
    use std::sync::OnceLock;
    static APP: OnceLock<tauri::AppHandle> = OnceLock::new();
    extern "C" fn should_cancel() -> bool {
        APP.get().is_some_and(intercept)
    }
    unsafe extern "C" {
        fn loppi_install_quit_guard(callback: extern "C" fn() -> bool);
    }
    if APP.set(app.clone()).is_ok() {
        unsafe { loppi_install_quit_guard(should_cancel) };
    }
}
