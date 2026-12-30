#[cfg(windows)]
mod windows_host;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
#[cfg(unix)]
use std::process::Stdio;
#[cfg(unix)]
use std::time::{Duration, Instant};
use tauri::Manager;
mod draft_guard;
mod entry;
mod lifecycle;
mod onboarding;
mod playback_output;
mod startup;
mod updater;
use entry::{EntryRuntime, entry_action, entry_focus, entry_layout, entry_mode, entry_snapshot};
use std::sync::{Arc, Mutex};
static PRIVACY_REQUEST: Mutex<()> = Mutex::new(());

#[cfg(target_os = "macos")]
fn legacy_audio_dir() -> Result<std::path::PathBuf, String> {
    let data = loppi_protocol::data_dir()?;
    let home = data.parent().ok_or("无法定位旧版目录")?;
    Ok(home.join("hear"))
}

#[tauri::command]
async fn legacy_audio_storage() -> Result<Option<serde_json::Value>, String> {
    #[cfg(not(target_os = "macos"))]
    return Ok(None);
    #[cfg(target_os = "macos")]
    tauri::async_runtime::spawn_blocking(|| {
        let path = legacy_audio_dir()?;
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_dir() => metadata,
            _ => return Ok(None),
        };
        let mut bytes = metadata.len();
        let mut count = 0usize;
        let mut complete = true;
        let mut stack = vec![path];
        let started = Instant::now();
        'inventory: while let Some(directory) = stack.pop() {
            let entries = match std::fs::read_dir(directory) {
                Ok(entries) => entries,
                Err(_) => {
                    complete = false;
                    continue;
                }
            };
            for entry in entries {
                count += 1;
                if count > 20_000 || started.elapsed() >= Duration::from_secs(2) {
                    complete = false;
                    break 'inventory;
                }
                match entry.and_then(|entry| {
                    std::fs::symlink_metadata(entry.path()).map(|metadata| (entry.path(), metadata))
                }) {
                    Ok((path, metadata)) if metadata.is_dir() => stack.push(path),
                    Ok((_, metadata)) if metadata.is_file() => {
                        bytes = bytes.saturating_add(metadata.len())
                    }
                    Ok(_) => {}
                    Err(_) => complete = false,
                }
            }
        }
        Ok(Some(
            serde_json::json!({"bytes": bytes, "complete": complete}),
        ))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn open_local_diagnostics(legacy_directory: bool) -> Result<(), String> {
    let path = if legacy_directory {
        #[cfg(target_os = "macos")]
        {
            legacy_audio_dir()?
        }
        #[cfg(not(target_os = "macos"))]
        return Err("此平台没有旧版 hear 目录".to_owned());
    } else {
        loppi_protocol::data_dir()?.join("logs")
    };
    if !std::fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_dir()) {
        return Err("本机目录目前不可用".to_owned());
    }
    #[cfg(windows)]
    let viewer = "explorer.exe";
    #[cfg(unix)]
    let viewer = "/usr/bin/open";
    loppi_protocol::platform::command(viewer)
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|_| "不能打开本机目录".to_owned())
}

// A pure read cannot change capture state. Keep the five-second safety poll
// and foreground refresh, without an AppOpened round trip per playback chunk.
fn affects_entry(request: &loppi_protocol::Request) -> bool {
    use loppi_protocol::Request::*;
    !matches!(
        request,
        Status
            | Context { .. }
            | Diagnose { .. }
            | Models
            | CloudStatus
            | CloudConfigurationReceipt { .. }
            | UsageStatistics { .. }
            | CloudTasks { .. }
            | Timeline { .. }
            | CalendarDays { .. }
            | CalendarAdjacent { .. }
            | DraftClears { .. }
            | DetailValid { .. }
            | DetailWindow { .. }
            | EventDetail { .. }
            | RangeDetail { .. }
            | PlaybackChunk { .. }
            | PlaybackValid { .. }
            | ObjectRevision { .. }
            | SessionSpeakers { .. }
            | People
            | VoiceSamples { .. }
            | ReviewItems
            | Search { .. }
            | Moments { .. }
            | ScreenshotData { .. }
            | PreviewCleanup { .. }
            | CleanupResult { .. }
            | ExportRange { .. }
            | Log { .. }
            | Logs { .. }
            | Workflow {
                action: loppi_protocol::workflow::Action::Output { .. }
            }
    )
}

#[tauri::command]
async fn core_request(
    app: tauri::AppHandle,
    request: loppi_protocol::Request,
    request_id: Option<uuid::Uuid>,
) -> Result<loppi_protocol::Response, String> {
    if matches!(
        request,
        loppi_protocol::Request::CaptureScreenshot { .. }
            | loppi_protocol::Request::CaptureDesktopScreenshot { .. }
    ) {
        return Err("请从桌面兔子核对截图设置".into());
    }
    if matches!(
        request,
        loppi_protocol::Request::ExecuteCleanup { .. }
            | loppi_protocol::Request::QueueCleanup { .. }
    ) {
        return Err("use the cleanup confirmation flow".into());
    }
    let runtime = Arc::clone(&app.state::<Arc<EntryRuntime>>());
    let status = matches!(request, loppi_protocol::Request::Status);
    let refresh_entry = affects_entry(&request);
    let activate = matches!(
        request,
        loppi_protocol::Request::Start { .. } | loppi_protocol::Request::Resume { .. }
    );
    tauri::async_runtime::spawn_blocking(move || {
        if status {
            runtime.refresh(&app);
            let snapshot = runtime.snapshot();
            return snapshot
                .state
                .map(|state| loppi_protocol::Response::Status {
                    id: uuid::Uuid::new_v4(),
                    state,
                })
                .ok_or_else(|| snapshot.error.unwrap_or("status unavailable".into()));
        }
        let result = loppi_protocol::send_from_with_id(
            loppi_protocol::ClientKind::Gui,
            request,
            request_id.unwrap_or_else(uuid::Uuid::new_v4),
        );
        if activate && matches!(&result,Ok(response) if !matches!(response,loppi_protocol::Response::Error{..})) {runtime.activated();}
        if refresh_entry {
            runtime.request_refresh();
        }
        result
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(target_os = "macos")]
async fn confirm_cleanup(window: tauri::WebviewWindow, prompt: String) -> Result<bool, String> {
    use std::ffi::{CString, c_char, c_void};
    use tokio::sync::oneshot;

    unsafe extern "C" {
        fn loppi_confirm_cleanup(
            window: *mut c_void,
            message: *const c_char,
            context: *mut c_void,
            finish: extern "C" fn(*mut c_void, bool),
        );
    }

    extern "C" fn finish(context: *mut c_void, confirmed: bool) {
        // AppKit returns this sender once, on dismissal or failed presentation.
        let sender = unsafe { Box::from_raw(context.cast::<oneshot::Sender<bool>>()) };
        let _ = sender.send(confirmed);
    }

    let message = CString::new(prompt).map_err(|_| "cleanup_invalid: invalid summary")?;
    let (sender, result) = oneshot::channel::<bool>();
    let owner = window.clone();
    window
        .run_on_main_thread(move || {
            let Ok(native) = owner.ns_window() else {
                return;
            };
            // The sheet copies the prompt before returning. No nested event
            // loop or synchronous wait on the main thread while the user reads.
            unsafe {
                loppi_confirm_cleanup(
                    native,
                    message.as_ptr(),
                    Box::into_raw(Box::new(sender)).cast(),
                    finish,
                );
            }
        })
        .map_err(|error| error.to_string())?;
    result
        .await
        .map_err(|_| "cleanup_cancelled: 无法显示清理确认".into())
}

#[tauri::command]
async fn cleanup_request(
    window: tauri::WebviewWindow,
    summary: Option<String>,
    request: loppi_protocol::Request,
) -> Result<loppi_protocol::Response, String> {
    let (confirmed_all_data, request_id) = match &request {
        loppi_protocol::Request::QueueCleanup {
            preview_token,
            confirmed_all_data,
        } => (*confirmed_all_data, *preview_token),
        loppi_protocol::Request::ExecuteCleanup {
            confirmed_all_data, ..
        } => (*confirmed_all_data, uuid::Uuid::new_v4()),
        _ => return Err("cleanup request required".into()),
    };
    if confirmed_all_data {
        let summary = summary
            .filter(|s| !s.trim().is_empty() && !s.contains('\0') && s.chars().count() <= 1024)
            .ok_or("cleanup_invalid: missing confirmation summary")?;
        let prompt = format!(
            "{summary}\n\n所选资料将永久移除。清理不会撤回已发送给服务商的内容，也不会删除导出副本。"
        );
        #[cfg(target_os = "macos")]
        let confirmed = window.label() == "main" && confirm_cleanup(window, prompt).await?;
        #[cfg(windows)]
        let confirmed = tauri::async_runtime::spawn_blocking(move || {
            loppi_protocol::platform::confirm_cleanup_summary(&prompt)
        })
        .await
        .map_err(|error| error.to_string())?;
        if !confirmed {
            return Err("cleanup_cancelled: 已取消清除全部数据".into());
        }
    }
    tauri::async_runtime::spawn_blocking(move || {
        loppi_protocol::send_from_with_id(loppi_protocol::ClientKind::Gui, request, request_id)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn agent_access_info() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let executable = std::env::current_exe().map_err(|e| e.to_string())?;
        let cli = executable
            .parent()
            .ok_or("missing app directory")?
            .join(loppi_protocol::platform::executable("loppi"));
        let cli = match std::fs::canonicalize(&cli) {
            Ok(path) => path,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => cli,
            Err(error) => return Err(error.to_string()),
        };
        let mut info = loppi_protocol::agent_assets::info(&cli)?;
        info["status"] = loppi_protocol::context::execute(loppi_protocol::context::Query::Status(
            loppi_protocol::context::StatusArgs::default(),
        ));
        Ok(info)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn copy_agent_text(text: String) -> Result<(), String> {
    #[cfg(windows)]
    {
        return windows_host::copy_text(&text);
    }
    #[cfg(unix)]
    {
        if text.len() > 32768 {
            return Err("copy text too large".into());
        }
        tauri::async_runtime::spawn_blocking(move || {
            use std::io::Write;
            let mut child = loppi_protocol::platform::command("/usr/bin/pbcopy")
                .stdin(Stdio::piped())
                .spawn()
                .map_err(|e| e.to_string())?;
            child
                .stdin
                .take()
                .ok_or("clipboard unavailable")?
                .write_all(text.as_bytes())
                .map_err(|e| e.to_string())?;
            if child.wait().map_err(|e| e.to_string())?.success() {
                Ok(())
            } else {
                Err("clipboard unavailable".into())
            }
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

#[tauri::command]
fn build_info() -> loppi_protocol::BuildInfo {
    loppi_protocol::build_info("gui")
}

#[tauri::command]
fn show_main(app: tauri::AppHandle) -> Result<(), String> {
    let window = app
        .get_webview_window("main")
        .ok_or("main window unavailable")?;
    window.show().map_err(|error| error.to_string())?;
    window.set_focus().map_err(|error| error.to_string())
}

unsafe extern "C" {
    fn loppi_agent_status() -> i32;
    fn loppi_agent_register() -> i32;
    fn loppi_agent_unregister() -> i32;
    fn loppi_show_exit_error(message: *const std::ffi::c_char);
    fn loppi_microphone_authorization_status() -> i32;
    fn loppi_request_microphone_authorization() -> i32;
    fn loppi_screen_authorization_status() -> i32;
    fn loppi_request_screen_authorization() -> i32;
    fn loppi_tap_required() -> i32;
    fn loppi_microphone_available() -> i32;
}

#[derive(serde::Serialize)]
struct PrivacyStatus {
    microphone: i32,
    microphone_available: bool,
    screen_and_system_audio: i32,
    #[cfg(windows)]
    system_audio: i32,
    tap_required: bool,
    tap_ready: bool,
}

#[tauri::command]
async fn privacy_status() -> Result<PrivacyStatus, String> {
    tauri::async_runtime::spawn_blocking(privacy_snapshot)
        .await
        .map_err(|e| e.to_string())
}

fn privacy_snapshot() -> PrivacyStatus {
    let tap_required = unsafe { loppi_tap_required() != 0 };
    PrivacyStatus {
        microphone: unsafe { loppi_microphone_authorization_status() },
        microphone_available: unsafe { loppi_microphone_available() != 0 },
        screen_and_system_audio: unsafe { loppi_screen_authorization_status() },
        #[cfg(windows)]
        system_audio: windows_host::system_audio_status(),
        tap_required,
        tap_ready: tap_required
            && loppi_protocol::data_dir()
                .is_ok_and(|directory| directory.join("tap-ready-v1").is_file()),
    }
}

fn microphone_permission_result(status: i32) -> Result<i32, String> {
    // The native wait can time out while the OS prompt is still pending.
    // Preserve denied/restricted statuses for the system-settings action.
    if status < 0 {
        return Err("麦克风授权等待超时，请确认系统提示后重试".to_owned());
    }
    Ok(status)
}

#[test]
fn microphone_timeout_is_visible_and_does_not_claim_permission_was_denied() {
    assert!(
        microphone_permission_result(-1)
            .unwrap_err()
            .contains("超时")
    );
    for status in 0..=3 {
        assert_eq!(microphone_permission_result(status), Ok(status));
    }
}

#[tauri::command]
async fn request_microphone_permission() -> Result<i32, String> {
    require_real_device()?;
    tauri::async_runtime::spawn_blocking(|| {
        let _guard = PRIVACY_REQUEST
            .try_lock()
            .map_err(|_| "另一项授权正在进行，请完成后重试")?;
        microphone_permission_result(unsafe { loppi_request_microphone_authorization() })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn request_system_audio_permission() -> Result<i32, String> {
    require_real_device()?;
    #[cfg(windows)]
    {
        return windows_host::probe_system().await;
    }
    #[cfg(unix)]
    {
        tauri::async_runtime::spawn_blocking(|| {
            let _guard = PRIVACY_REQUEST
                .try_lock()
                .map_err(|_| "另一项授权正在进行，请完成后重试")?;
            if unsafe { loppi_tap_required() } == 0 {
                return Ok(unsafe { loppi_request_screen_authorization() });
            }
            let directory = loppi_protocol::data_dir()?;
            std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
            loppi_protocol::platform::set_mode(&directory, 0o700)
                .map_err(|error| error.to_string())?;
            let marker = directory.join("tap-ready-v1");
            // A previous successful setup is historical evidence, not a live TCC
            // grant. Revalidation must clear it before making another attempt.
            match std::fs::remove_file(&marker) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.to_string()),
            }
            // Apple's first Tap read prompts for AudioCapture permission. Run it
            // from the visible app, not the login item, and never persist readiness
            // until the signed helper has actually returned audio frames.
            let binary = std::env::current_exe().map_err(|error| error.to_string())?;
            let contents = binary
                .parent()
                .and_then(|path| path.parent())
                .ok_or("cannot locate loppi application contents")?;
            let helper =
                contents.join("Library/LoginItems/LoppiCore.app/Contents/MacOS/loppi-core");
            let mut child = loppi_protocol::platform::command(&helper)
                .args([
                    "probe-system",
                    "1",
                    "--parent-pid",
                    &std::process::id().to_string(),
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|error| format!("cannot start system audio authorization: {error}"))?;
            let deadline = Instant::now() + Duration::from_secs(75);
            loop {
                match child.try_wait() {
                    Ok(Some(status)) if status.success() => break,
                    Ok(Some(status)) => {
                        return Err(format!("电脑声音授权未完成（{status}）"));
                    }
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    Ok(None) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err("电脑声音授权等待超时；请在系统设置中允许后重试".to_owned());
                    }
                    Err(error) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(format!("电脑声音授权检查失败：{error}"));
                    }
                }
            }
            let pending = directory.join(format!("tap-ready-v1.{}.tmp", std::process::id()));
            let result = (|| {
                use std::io::Write;
                let mut file = loppi_protocol::platform::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(&pending)
                    .map_err(|error| error.to_string())?;
                file.write_all(b"foreground Tap probe succeeded\n")
                    .and_then(|_| file.sync_all())
                    .map_err(|error| error.to_string())?;
                loppi_protocol::platform::rename(&pending, &marker)
                    .map_err(|error| error.to_string())
            })();
            if result.is_err() {
                let _ = std::fs::remove_file(pending);
            }
            result.map(|()| 1)
        })
        .await
        .map_err(|error| error.to_string())?
    }
}

#[tauri::command]
async fn request_screenshot_permission() -> Result<i32, String> {
    require_real_device()?;
    tauri::async_runtime::spawn_blocking(|| {
        let _guard = PRIVACY_REQUEST
            .try_lock()
            .map_err(|_| "另一项授权正在进行，请完成后重试")?;
        Ok(unsafe { loppi_request_screen_authorization() })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn login_item_status() -> i32 {
    unsafe { loppi_agent_status() }
}

#[tauri::command]
fn register_login_item() -> Result<i32, String> {
    require_real_device()?;
    let result = unsafe { loppi_agent_register() };
    if result == 0 {
        Ok(unsafe { loppi_agent_status() })
    } else {
        Err(format!(
            "login item registration failed with OS code {result}"
        ))
    }
}

#[tauri::command]
fn unregister_login_item() -> Result<i32, String> {
    require_real_device()?;
    let result = unsafe { loppi_agent_unregister() };
    if result == 0 {
        Ok(unsafe { loppi_agent_status() })
    } else {
        Err(format!("login item removal failed with OS code {result}"))
    }
}

fn show_exit_error(error: &str, native_exit: bool) {
    let instruction = if native_exit {
        "后台尚未退出。请稍后重新打开 loppi，再选择退出。"
    } else {
        "后台尚未退出。请稍后再次选择退出 loppi。"
    };
    // Error text is display data, never an AppleScript or shell program.
    let text = format!("{instruction}\n\n{error}").replace('\0', "�");
    if let Ok(text) = std::ffi::CString::new(text) {
        unsafe { loppi_show_exit_error(text.as_ptr()) };
    }
}

fn isolated_test() -> bool {
    std::env::var_os("LOPPI_TEST_PARENT_PID").is_some()
        && std::env::var_os("LOPPI_DATA_DIR").is_some()
}

fn require_real_device() -> Result<(), String> {
    if isolated_test() {
        return Err("隔离体验不操作系统权限、登录项或应用更新".to_string());
    }
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let boot = std::time::Instant::now();
    #[cfg(windows)]
    if let Err(error) = windows_host::initialize() {
        show_exit_error(&error, true);
        return;
    }
    let mut context = tauri::generate_context!();
    if isolated_test() {
        for window in &mut context.config_mut().app.windows {
            window.incognito = true;
            window.title = "loppi · 隔离体验".into();
        }
    }
    let builder = tauri::Builder::default();
    #[cfg(windows)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| {
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.show();
            let _ = w.set_focus();
        }
    }));
    builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(updater::Updates::default())
        .manage(lifecycle::Coordinator::default())
        .setup(move |app| {
            startup::init(boot);
            #[cfg(target_os = "windows")]
            if let Some(main) = app.get_webview_window("main") {
                windows_host::style_main_window(&main).map_err(std::io::Error::other)?;
            }
            app.manage(onboarding::Preferences::new(
                std::env::var_os("LOPPI_DATA_DIR")
                    .map(|p| std::path::PathBuf::from(p).join("gui"))
                    .unwrap_or(app.path().app_config_dir()?)
                    .join("onboarding.json"),
            ));
            let runtime = EntryRuntime::new(
                std::env::var_os("LOPPI_DATA_DIR")
                    .map(|p| std::path::PathBuf::from(p).join("gui"))
                    .unwrap_or(app.path().app_config_dir()?)
                    .join("entry-preferences.json"),
            );
            app.manage(Arc::clone(&runtime));
            lifecycle::listen(app.handle());
            let build_entry = |label: &str| {
                tauri::WebviewWindowBuilder::new(
                    app,
                    label,
                    tauri::WebviewUrl::App("index.html".into()),
                )
                .title("loppi · 快速操作")
                .incognito(isolated_test())
                .inner_size(68.0, 68.0)
                .decorations(false)
                .resizable(false)
                .transparent(true)
                .shadow(false)
                .accept_first_mouse(true)
                .focused(false)
                .visible(false)
                .build()
            };
            let window = build_entry("float")?;
            #[cfg(target_os = "macos")]
            build_entry("menu")?;
            entry::install(app.handle(), &window, &runtime)?;
            runtime.start(app.handle().clone());
            if !isolated_test() {
                updater::start(app.handle().clone());
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" && matches!(event, tauri::WindowEvent::Focused(true)) {
                updater::reconsider_schedule(window.app_handle());
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                if window.label() == "main" {
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            draft_guard::set_draft_guard,
            draft_guard::quit_after_drafts,
            updater::update_status,
            updater::check_update,
            updater::install_update,
            build_info,
            agent_access_info,
            copy_agent_text,
            onboarding::onboarding_status,
            onboarding::complete_onboarding,
            onboarding::open_privacy_settings,
            onboarding::open_setup_help,
            core_request,
            lifecycle::desktop_lifecycle,
            lifecycle::lifecycle_action,
            legacy_audio_storage,
            open_local_diagnostics,
            cleanup_request,
            startup::startup_trace,
            show_main,
            login_item_status,
            register_login_item,
            unregister_login_item,
            privacy_status,
            request_microphone_permission,
            request_system_audio_permission,
            request_screenshot_permission,
            entry_snapshot,
            entry_mode,
            entry::entry_toggle,
            entry::entry_feedback,
            entry_layout,
            entry_focus,
            entry_action,
            entry::entry_screenshot_status,
            entry::entry_screenshot_result,
            playback_output::playback_output
        ])
        .build(context)
        .expect("error while building tauri application")
        .run(|app, event| match event {
            // System session termination can still deliver Exit directly.
            // User quits go through the cancellable lifecycle first.
            // This fallback is idempotent and never starts a missing Core.
            tauri::RunEvent::Exit => {
                loppi_protocol::freeze_gui_requests();
                playback_output::shutdown();
                app.state::<Arc<EntryRuntime>>().stop();
                // Confirmed exits already drained the old owner. A late probe
                // could terminate a fresh owner started independently since then.
                if !lifecycle::finished(app)
                    && let Err(error) = loppi_protocol::quit_gui_core()
                {
                    eprintln!("loppi native exit incomplete: {error}");
                    show_exit_error(&error, true);
                }
                entry::dispose(app);
            }
            tauri::RunEvent::ExitRequested { api, code, .. } => {
                if code != Some(tauri::RESTART_EXIT_CODE) && !lifecycle::finished(app) {
                    api.prevent_exit();
                    lifecycle::request_quit(app);
                }
            }
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
            _ => {}
        });
}
