use loppi_protocol::{
    CaptureBlocker as Blocker, ClientKind, CloudProvider, DesktopScreenshotScope, MomentKind,
    Request, Response, ServiceState, SourcePhase as Phase,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::{CStr, CString},
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tauri::{Emitter, Manager};
use uuid::Uuid;

static HOST: OnceLock<tauri::AppHandle> = OnceLock::new();
#[cfg(windows)]
unsafe extern "C" {
    fn loppi_entry_attention(
        window: *mut std::ffi::c_void,
        title: *const u16,
        body: *const u16,
        action: i32,
    ) -> i32;
}
#[cfg(windows)]
static LAST_ATTENTION: Mutex<[Option<Uuid>; 8]> = Mutex::new([None; 8]);

unsafe extern "C" {
    fn loppi_entry_active() -> i32;
    fn loppi_entry_geometry(window: *mut std::ffi::c_void) -> Geometry;
    fn loppi_entry_install(window: *mut std::ffi::c_void, callback: extern "C" fn(i32, i32, u64));
    fn loppi_entry_layout(
        window: *mut std::ffi::c_void,
        mode: i32,
        view: i32,
        feedback: i32,
        detail: i32,
        suppress: i32,
        generation: u64,
    ) -> Geometry;
    fn loppi_entry_focus(
        window: *mut std::ffi::c_void,
        acquire: i32,
        restore: i32,
        generation: u64,
    ) -> i32;
    fn loppi_entry_position(window: *mut std::ffi::c_void) -> *mut libc::c_char;
    fn loppi_entry_restore(
        window: *mut std::ffi::c_void,
        uuid: *const libc::c_char,
        x: f64,
        y: f64,
    );
    fn loppi_entry_window_id(window: *mut std::ffi::c_void) -> u32;
    fn loppi_entry_dispose(window: *mut std::ffi::c_void);
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Top,
    Floating,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Position {
    display_uuid: String,
    x: f64,
    y: f64,
}
impl Position {
    fn valid(&self) -> bool {
        if !self.x.is_finite() || !self.y.is_finite() {
            return false;
        }
        #[cfg(target_os = "windows")]
        {
            self.display_uuid == "windows-desktop"
                && (-1_000_000.0..=1_000_000.0).contains(&self.x)
                && (-1_000_000.0..=1_000_000.0).contains(&self.y)
        }
        #[cfg(not(target_os = "windows"))]
        {
            Uuid::parse_str(&self.display_uuid).is_ok()
                && (0.0..=1.0).contains(&self.x)
                && (0.0..=1.0).contains(&self.y)
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Preferences {
    schema_version: u8,
    mode: Mode,
    floating: Option<Position>,
    #[serde(default)]
    screenshot_disclosure: Option<String>,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            schema_version: 1,
            mode: Mode::Top,
            floating: None,
            screenshot_disclosure: None,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    Listening,
    Sleeping,
    Waiting,
    Partial,
    Interrupted,
}
#[derive(Clone, Debug, Serialize)]
pub struct Notice {
    id: u64,
    message: String,
}
#[derive(Clone, Serialize)]
pub struct Snapshot {
    pub sequence: u64,
    pub state: Option<ServiceState>,
    pub error: Option<String>,
    pub mode: Mode,
    pub appearance: Appearance,
    pub detail: Option<String>,
    pub control: Option<String>,
    pub notice: Option<Notice>,
}
#[derive(Clone)]
struct Pending {
    id: Uuid,
    request: Request,
    in_flight: bool,
    response: Option<Response>,
}
struct Inner {
    snapshot: Snapshot,
    prefs: Preferences,
    pending: BTreeMap<String, Pending>,
    observed: bool,
    armed: bool,
    layout_generation: u64,
    canceled_generation: u64,
    view: View,
}
impl Inner {
    fn focus_is_current(&self, generation: u64) -> bool {
        generation <= self.layout_generation
            && generation > self.canceled_generation
            && (self.view == View::Disclosure
                || (self.snapshot.mode == Mode::Top
                    && matches!(self.view, View::Panel | View::Comment)))
    }
    fn layout_is_current(&self, generation: u64, mode: Mode, view: View) -> bool {
        generation == self.layout_generation
            && mode == self.snapshot.mode
            && (generation > self.canceled_generation || view == View::Collapsed)
    }
    fn observe(&mut self, result: Result<ServiceState, String>) -> Snapshot {
        self.snapshot.sequence += 1;
        self.snapshot.notice = None;
        self.snapshot.state = result.as_ref().ok().cloned();
        self.snapshot.error = result.err();
        let (appearance, detail, control) = presentation(self.snapshot.state.as_ref());
        // Unknown/transition/manual pause do not rearm an unresolved fault episode.
        if appearance == Appearance::Listening {
            self.armed = true;
        }
        if appearance == Appearance::Interrupted {
            if self.observed && self.armed {
                self.snapshot.notice = Some(Notice {
                    id: self.snapshot.sequence,
                    message: detail.clone().unwrap_or_default(),
                });
            }
            self.armed = false;
        }
        if self.snapshot.state.is_some() {
            self.observed = true;
        }
        self.snapshot.appearance = appearance;
        self.snapshot.detail = detail;
        self.snapshot.control = control;
        self.snapshot.clone()
    }
}
pub struct EntryRuntime {
    inner: Mutex<Inner>,
    query: Mutex<()>,
    wake: (Mutex<bool>, Condvar),
    stopped: AtomicBool,
    suspended: AtomicBool,
    observe_only: AtomicBool,
    path: PathBuf,
}

fn source_phases(state: &ServiceState) -> (&Phase, &Phase, bool) {
    // An unavailable source can report a new permission diagnosis without
    // changing its phase or the intent revision.
    (
        &state.microphone_phase,
        &state.system_phase,
        state.system_permission_recheck,
    )
}

fn presentation(s: Option<&ServiceState>) -> (Appearance, Option<String>, Option<String>) {
    let Some(s) = s else {
        return (
            Appearance::Waiting,
            Some("暂时无法确认状态，请稍后重试".into()),
            None,
        );
    };
    let any = s.microphone_recording || s.system_recording;
    let stopping = s.microphone_phase == Phase::Stopping || s.system_phase == Phase::Stopping;
    let partial = (s.microphone_enabled && s.microphone_phase == Phase::Unavailable)
        || (s.system_enabled && s.system_phase == Phase::Unavailable);
    let starting = (s.microphone_enabled && s.microphone_phase == Phase::Starting)
        || (s.system_enabled && s.system_phase == Phase::Starting);
    let control = if stopping {
        None
    } else {
        Some(if any || (s.enabled_intent && !s.paused_intent && s.capture_blocker==Blocker::None) { "pause" } else if s.enabled_intent { "resume" } else { "start" }.into())
    };
    let warning = s
        .storage_warning
        .then(|| "音频空间即将不足，可在设置中清理".into());
    if stopping {
        return (
            Appearance::Waiting,
            Some("正在切换，请稍候".into()),
            control,
        );
    }
    if any {
        return if partial {
            (
                Appearance::Partial,
                Some(
                    if s.microphone_enabled && !s.microphone_recording {
                        "仅电脑声音录制中，麦克风暂不可用"
                    } else {
                        "仅麦克风录制中，电脑声音暂不可用"
                    }
                    .into(),
                ),
                control,
            )
        } else if starting {
            (
                Appearance::Waiting,
                Some("正在等待声音来源".into()),
                control,
            )
        } else {
            (Appearance::Listening, warning, control)
        };
    }
    if s.storage_paused {
        if s.storage_recoverable {
            return (
                Appearance::Sleeping,
                Some("空间已恢复，录音仍暂停，点击继续".into()),
                Some(if s.enabled_intent { "resume" } else { "start" }.into()),
            );
        }
        return (
            Appearance::Interrupted,
            Some(
                if s.storage.system_disk_low {
                    if s.storage.disk_space_known {
                        "系统盘空间不足，空间稳定恢复后会自动续录"
                    } else {
                        "暂时无法查询系统盘空间"
                    }
                } else if s.storage.recycle_audio && s.storage.can_recycle != Some(false) {
                    "音频配额已满，正在等待循环清理"
                } else {
                    "音频空间已满，请清理后继续"
                }
                .into(),
            ),
            control,
        );
    }
    if s.paused_intent || !s.enabled_intent {
        return (
            Appearance::Sleeping,
            (s.paused_intent && s.recording_schedule.paused_by_schedule)
                .then(|| "定时暂停，可随时手动继续录制".into()),
            control,
        );
    }
    let detail = match s.capture_blocker {
        Blocker::SourceUnavailable => "声音来源暂不可用，请检查权限或设备",
        Blocker::SourcesDisabled => "声音来源未开启，请在设置中选择",
        Blocker::ModelNotReady => "本地模型尚未准备好，请查看设置",
        Blocker::SetupIncomplete => "请先在设置中完成云端服务配置",
        Blocker::QueryOnly | Blocker::SessionStopped => "本次尚未开始，点击继续或查看设置",
        Blocker::Maintenance => "正在整理数据，请稍候",
        _ => "正在等待声音来源",
    };
    let appearance = if s.capture_blocker == Blocker::SourceUnavailable {
        Appearance::Interrupted
    } else {
        Appearance::Waiting
    };
    (
        appearance,
        Some(detail.into()),
        if s.capture_blocker == Blocker::SourcesDisabled {
            None
        } else {
            control
        },
    )
}
// Only sample non-interactive privacy/device readiness while a source is in
// backoff. Never run a probe, open a device or grant recording intent here.
#[derive(Default)]
struct RecoveryEdges([Option<bool>; 2]);
impl RecoveryEdges {
    fn observe(
        &mut self,
        state: &ServiceState,
        readiness: [bool; 2],
    ) -> Vec<loppi_protocol::AudioSource> {
        use loppi_protocol::AudioSource::{Microphone, System};
        let mut resumed = Vec::new();
        for (index, (phase, source)) in [
            (state.microphone_phase, Microphone),
            (state.system_phase, System),
        ]
        .into_iter()
        .enumerate()
        {
            if phase != Phase::Unavailable {
                self.0[index] = None;
            } else if self.0[index].replace(readiness[index]) == Some(false) && readiness[index] {
                resumed.push(source);
            }
        }
        resumed
    }
    fn poll(&mut self, state: &ServiceState) {
        if state.microphone_phase != Phase::Unavailable && state.system_phase != Phase::Unavailable
        {
            self.0 = [None; 2];
            return;
        }
        let permissions = crate::privacy_snapshot();
        #[cfg(target_os = "macos")]
        let system = if permissions.tap_required {
            permissions.tap_ready
        } else {
            permissions.screen_and_system_audio == 1
        };
        #[cfg(windows)]
        let system = permissions.system_audio == 1;
        let mic = permissions.microphone == 3 && permissions.microphone_available;
        for source in self.observe(state, [mic, system]) {
            let _ = loppi_protocol::send_existing(
                ClientKind::Gui,
                Request::RetryAudioSource { source },
            );
        }
    }
}

impl EntryRuntime {
    fn read_preferences(path: &std::path::Path) -> Result<Option<Preferences>, String> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        // A future schema may also change the shape of mode or floating.
        // Serde also accepts a positional array for a struct. Only the
        // versioned JSON object written by this app may carry consent.
        let Ok(serde_json::Value::Object(fields)) = serde_json::from_slice(&bytes) else {
            return Ok(None);
        };
        if fields
            .get("schema_version")
            .is_some_and(|version| version.as_u64() != Some(1))
        {
            return Err("入口设置版本不支持，请使用匹配的应用版本".into());
        }
        let Ok(prefs) = serde_json::from_slice::<Preferences>(&bytes) else {
            return Ok(None);
        };
        Ok(prefs
            .floating
            .as_ref()
            .is_none_or(Position::valid)
            .then_some(prefs))
    }

    pub fn new(path: PathBuf) -> Arc<Self> {
        let prefs = Self::read_preferences(&path)
            .ok()
            .flatten()
            .unwrap_or_default();
        Arc::new(Self {
            inner: Mutex::new(Inner {
                snapshot: Snapshot {
                    sequence: 0,
                    state: None,
                    error: None,
                    mode: prefs.mode,
                    appearance: Appearance::Waiting,
                    detail: None,
                    control: None,
                    notice: None,
                },
                prefs,
                pending: BTreeMap::new(),
                observed: false,
                armed: true,
                layout_generation: 0,
                canceled_generation: 0,
                view: View::Collapsed,
            }),
            query: Mutex::new(()),
            wake: (Mutex::new(false), Condvar::new()),
            stopped: AtomicBool::new(false),
            suspended: AtomicBool::new(false),
            observe_only: AtomicBool::new(false),
            path,
        })
    }
    pub fn snapshot(&self) -> Snapshot {
        self.inner.lock().unwrap().snapshot.clone()
    }
    pub fn request_refresh(&self) {
        *self.wake.0.lock().unwrap() = true;
        self.wake.1.notify_one();
    }
    pub fn suspend(&self) {
        self.suspended.store(true, Ordering::Release);
    }
    pub fn continue_observing(&self) {
        // A late quit may have persisted a pause. Do not implicitly reactivate
        // capture when the user only asked to return to the main window.
        self.observe_only.store(true, Ordering::Release);
        self.suspended.store(false, Ordering::Release);
        self.request_refresh();
    }
    pub fn activated(&self) {
        self.observe_only.store(false, Ordering::Release);
    }
    pub fn refresh(&self, app: &tauri::AppHandle) {
        if self.stopped.load(Ordering::Acquire) || self.suspended.load(Ordering::Acquire) {
            return;
        }
        let _query = self.query.lock().unwrap();
        if self.stopped.load(Ordering::Acquire) || self.suspended.load(Ordering::Acquire) {
            return;
        }
        let result = loppi_protocol::send_from(
            ClientKind::Gui,
            if self.observe_only.load(Ordering::Acquire) {
                Request::Status
            } else {
                Request::AppOpened
            },
        )
        .and_then(|r| match r {
            Response::Status { state, .. } => Ok(state),
            Response::Error { code, message, .. } => Err(format!("{code}: {message}")),
            _ => Err("unexpected status response".into()),
        });
        let (snapshot, changed) = {
            let mut inner = self.inner.lock().unwrap();
            let previous = inner.snapshot.clone();
            let snapshot = inner.observe(result);
            let changed = previous.appearance != snapshot.appearance
                || previous.detail != snapshot.detail
                || previous.control != snapshot.control
                || previous.error != snapshot.error
                || previous.state.as_ref().map(source_phases)
                    != snapshot.state.as_ref().map(source_phases)
                || previous.state.as_ref().map(|s| &s.recording_schedule)
                    != snapshot.state.as_ref().map(|s| &s.recording_schedule)
                || previous.state.as_ref().map(|s| s.revision)
                    != snapshot.state.as_ref().map(|s| s.revision);
            (snapshot, changed)
        };
        // stop() runs on the main thread and drains IPC through this lock.
        // Window queries can synchronously dispatch to that same main thread,
        // so publishing must never keep the IPC drain lock held.
        drop(_query);
        if self.stopped.load(Ordering::Acquire) || self.suspended.load(Ordering::Acquire) {
            return;
        }
        #[cfg(windows)]
        if let Some(notice) = snapshot
            .state
            .as_ref()
            .and_then(|state| state.pending_attention.clone())
        {
            let host = app.clone();
            let _ = app.run_on_main_thread(move || {
                let mut last_by_kind = LAST_ATTENTION.lock().unwrap();
                let last = &mut last_by_kind[notice.kind.code() as usize - 1];
                let accepted = if *last == Some(notice.id) {
                    true
                } else {
                    let (title, body) = notice.kind.message();
                    let title: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
                    let body: Vec<u16> = body.encode_utf16().chain(Some(0)).collect();
                    host.get_webview_window("float")
                        .and_then(|win| win.native_window().ok())
                        .is_some_and(|pointer| unsafe {
                            loppi_entry_attention(
                                pointer,
                                title.as_ptr(),
                                body.as_ptr(),
                                notice.kind.code(),
                            ) == 1
                        })
                };
                if accepted {
                    *last = Some(notice.id);
                    tauri::async_runtime::spawn_blocking(move || {
                        let _ = loppi_protocol::send_existing(
                            ClientKind::Gui,
                            Request::AcknowledgeAttention {
                                notice_id: notice.id,
                            },
                        );
                    });
                }
            });
        }
        // Windows hides the tray WebView between openings. Keep its semantic
        // state current without waking it for changing disk byte counts.
        for (label, window) in app.webview_windows() {
            if (label == "main" && window.is_visible().unwrap_or(false))
                || (label == "float" && changed)
            {
                let _ = app.emit_to(&label, "loppi-entry-snapshot", &snapshot);
            }
        }
    }
    pub fn start(self: &Arc<Self>, app: tauri::AppHandle) {
        let runtime = Arc::clone(self);
        std::thread::spawn(move || {
            let mut devices = RecoveryEdges::default();
            while !runtime.stopped.load(Ordering::Acquire) {
                runtime.refresh(&app);
                if !runtime.suspended.load(Ordering::Acquire)
                    && let Some(state) = runtime.snapshot().state
                {
                    devices.poll(&state);
                }
                let pending = runtime.wake.0.lock().unwrap();
                let (mut pending, _) = runtime
                    .wake
                    .1
                    .wait_timeout_while(pending, Duration::from_secs(5), |pending| {
                        !*pending && !runtime.stopped.load(Ordering::Acquire)
                    })
                    .unwrap();
                *pending = false;
            }
        });
    }
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.wake.1.notify_one();
        // Drain a running query before Quit can stop the on-demand owner.
        let _query = self.query.lock().unwrap();
    }
    // Every writer holds the same inner lock through read, update and rename.
    // Mode and position changes must never restore a cached disclosure.
    fn update_preferences(
        &self,
        inner: &mut Inner,
        update: impl FnOnce(&mut Preferences),
    ) -> Result<(), String> {
        use std::io::Write;
        #[cfg(unix)]
        use std::os::unix::fs::OpenOptionsExt;
        let mut prefs = Self::read_preferences(&self.path)?.unwrap_or_else(|| Preferences {
            screenshot_disclosure: None,
            ..inner.prefs.clone()
        });
        update(&mut prefs);
        let parent = self.path.parent().ok_or("missing preference directory")?;
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        loppi_protocol::platform::set_mode(parent, 0o700).map_err(|e| e.to_string())?;
        let pending = self.path.with_extension("tmp");
        let mut file = loppi_protocol::platform::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&pending)
            .map_err(|e| e.to_string())?;
        file.write_all(&serde_json::to_vec(&prefs).map_err(|e| e.to_string())?)
            .and_then(|_| file.sync_all())
            .map_err(|e| e.to_string())?;
        loppi_protocol::platform::rename(pending, &self.path).map_err(|e| e.to_string())?;
        inner.prefs = prefs;
        Ok(())
    }
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Geometry {
    width: f64,
    height: f64,
    band: f64,
    rabbit_x: f64,
    rabbit_y: f64,
    top_band: f64,
    top_shift: f64,
    menu_y: f64,
}

async fn native<T: Send + 'static>(
    app: tauri::AppHandle,
    operation: impl FnOnce(&tauri::WebviewWindow, *mut std::ffi::c_void) -> Result<T, String>
    + Send
    + 'static,
) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let handle = app.clone();
    app.run_on_main_thread(move || {
        let result = handle
            .get_webview_window("float")
            .ok_or("entry unavailable".into())
            .and_then(|w| {
                w.native_window()
                    .map_err(|e| e.to_string())
                    .and_then(|n| operation(&w, n))
            });
        let _ = tx.send(result);
    })
    .map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        rx.recv_timeout(Duration::from_secs(3))
            .map_err(|e| e.to_string())?
    })
    .await
    .map_err(|e| e.to_string())?
}
extern "C" fn native_event(kind: i32, value: i32, generation: u64) {
    let Some(app) = HOST.get() else { return };
    #[cfg(target_os = "macos")]
    if kind == 15 {
        crate::lifecycle::request_quit(app);
        return;
    }
    if kind == 13 {
        crate::updater::reconsider_schedule(app);
        return;
    }
    #[cfg(windows)]
    {
        if kind == 14 {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.set_focus();
                if let Some(action) = loppi_protocol::AttentionKind::from_code(value) {
                    let _ = app.emit_to("main", "loppi-attention-open", action);
                }
            }
            return;
        }
        if kind == 11 {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.set_focus();
            }
            return;
        }
        if kind == 12 {
            app.exit(0);
            return;
        }
    }
    if kind == 2 || kind == 3 || (kind == 5 && value == 1) {
        let runtime = app.state::<Arc<EntryRuntime>>();
        let mut inner = runtime.inner.lock().unwrap();
        inner.canceled_generation = inner.layout_generation;
        inner.view = View::Collapsed;
    }
    if kind == 4 {
        if let Some(w) = app.get_webview_window("float") {
            let _ = w.set_focusable(value != 0);
        }
    }
    let geometry = if kind == 3 || kind == 5 || kind == 8 {
        app.get_webview_window("float")
            .and_then(|w| w.native_window().ok())
            .map(|n| unsafe { loppi_entry_geometry(n) })
    } else {
        None
    };
    // Read and save the exact release position before another gesture can
    // change it. The WebView is a projection, not the owner of drag completion.
    let error = if kind == 5 && value == 0 {
        save_entry_position(app).err()
    } else {
        None
    };
    let _ = app.emit_to(
        "float",
        "loppi-entry-native",
        serde_json::json!({"kind":kind,"value":value,"generation":generation,"geometry":geometry,"error":error}),
    );
}
pub fn install(
    app: &tauri::AppHandle,
    window: &tauri::WebviewWindow,
    runtime: &EntryRuntime,
) -> Result<(), String> {
    let _ = HOST.set(app.clone());
    window
        .set_focusable(unsafe { loppi_entry_active() != 0 })
        .map_err(|e| e.to_string())?;
    let pointer = window.native_window().map_err(|e| e.to_string())?;
    unsafe {
        loppi_entry_install(pointer, native_event);
    }
    let inner = runtime.inner.lock().unwrap();
    if let Some(p) = &inner.prefs.floating {
        let uuid = CString::new(p.display_uuid.as_str()).map_err(|e| e.to_string())?;
        unsafe {
            loppi_entry_restore(pointer, uuid.as_ptr(), p.x, p.y);
        }
    }
    unsafe {
        loppi_entry_layout(
            pointer,
            if inner.prefs.mode == Mode::Top { 0 } else { 1 },
            0,
            0,
            0,
            0,
            0,
        );
    }
    Ok(())
}
pub fn dispose(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("float") {
        if let Ok(n) = w.native_window() {
            unsafe {
                loppi_entry_dispose(n);
            }
        }
    }
}

#[tauri::command]
pub fn entry_snapshot(app: tauri::AppHandle, refresh: Option<bool>) -> Snapshot {
    let runtime = app.state::<Arc<EntryRuntime>>();
    if refresh == Some(true) {
        runtime.request_refresh();
    }
    runtime.snapshot()
}
#[tauri::command]
pub async fn entry_mode(app: tauri::AppHandle, mode: Mode) -> Result<(), String> {
    let runtime = app.state::<Arc<EntryRuntime>>();
    {
        let mut inner = runtime.inner.lock().unwrap();
        runtime.update_preferences(&mut inner, |p| p.mode = mode)?;
        inner.snapshot.mode = mode;
        inner.snapshot.sequence += 1;
        inner.canceled_generation = inner.layout_generation;
        inner.view = View::Collapsed;
    }
    let mode_runtime = Arc::clone(&runtime);
    native(app.clone(), move |w, n| {
        if mode_runtime.inner.lock().unwrap().snapshot.mode != mode {
            return Ok(());
        }
        unsafe {
            loppi_entry_focus(n, 0, 1, 0);
            loppi_entry_layout(n, if mode == Mode::Top { 0 } else { 1 }, 0, 0, 0, 0, 0);
        }
        w.set_focusable(unsafe { loppi_entry_active() != 0 })
            .map_err(|e| e.to_string())
    })
    .await?;
    app.emit("loppi-entry-snapshot", runtime.snapshot())
        .map_err(|e| e.to_string())
}
#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    Collapsed,
    Panel,
    Comment,
    Disclosure,
}
#[tauri::command]
pub async fn entry_layout(
    app: tauri::AppHandle,
    view: View,
    feedback: bool,
    detail: bool,
    suppress: bool,
    generation: u64,
) -> Result<Option<Geometry>, String> {
    let runtime = Arc::clone(&app.state::<Arc<EntryRuntime>>());
    let mode = {
        let mut inner = runtime.inner.lock().unwrap();
        if generation < inner.layout_generation
            || (generation <= inner.canceled_generation && view != View::Collapsed)
        {
            return Ok(None);
        }
        inner.layout_generation = generation;
        inner.view = view;
        inner.snapshot.mode
    };
    native(app, move |w, n| {
        let valid = {
            let inner = runtime.inner.lock().unwrap();
            inner.layout_is_current(generation, mode, view)
        };
        if !valid {
            return Ok(None);
        }
        let geometry = unsafe {
            loppi_entry_layout(
                n,
                if mode == Mode::Top { 0 } else { 1 },
                match view {
                    View::Collapsed => 0,
                    View::Panel => 1,
                    View::Comment => 2,
                    View::Disclosure => 3,
                },
                feedback as i32,
                detail as i32,
                suppress as i32,
                generation,
            )
        };
        #[cfg(windows)]
        if mode == Mode::Top && view == View::Collapsed && !feedback {
            w.hide().map_err(|e| e.to_string())?;
            return Ok(Some(geometry));
        }
        if !w.is_visible().map_err(|e| e.to_string())? {
            w.show().map_err(|e| e.to_string())?;
        }
        Ok(Some(geometry))
    })
    .await
}
#[tauri::command]
pub async fn entry_focus(
    app: tauri::AppHandle,
    acquire: bool,
    restore: bool,
    generation: u64,
) -> Result<bool, String> {
    let runtime = Arc::clone(&app.state::<Arc<EntryRuntime>>());
    if !acquire {
        let mut inner = runtime.inner.lock().unwrap();
        if generation < inner.layout_generation {
            return Ok(false);
        }
        inner.layout_generation = generation;
        if inner.view == View::Disclosure
            || (inner.snapshot.mode == Mode::Top
                && matches!(inner.view, View::Panel | View::Comment))
        {
            inner.canceled_generation = generation;
        }
        inner.view = View::Collapsed;
    }
    native(app, move |w, n| {
        let valid = {
            let inner = runtime.inner.lock().unwrap();
            if acquire {
                inner.focus_is_current(generation)
            } else {
                generation == inner.layout_generation
            }
        };
        if !valid {
            return Ok(false);
        }
        if acquire {
            w.set_focusable(true).map_err(|e| e.to_string())?;
        }
        let okay = unsafe { loppi_entry_focus(n, acquire as i32, restore as i32, generation) };
        if !acquire {
            w.set_focusable(unsafe { loppi_entry_active() != 0 })
                .map_err(|e| e.to_string())?;
        }
        Ok(okay != 0)
    })
    .await
}
fn save_entry_position(app: &tauri::AppHandle) -> Result<(), String> {
    let window = app.get_webview_window("float").ok_or("entry unavailable")?;
    let n = window.native_window().map_err(|error| error.to_string())?;
    let position = {
        let p = unsafe { loppi_entry_position(n) };
        if p.is_null() {
            return Err("cannot read entry position".into());
        }
        let result = serde_json::from_slice::<Position>(unsafe { CStr::from_ptr(p) }.to_bytes())
            .map_err(|e| e.to_string());
        unsafe {
            libc::free(p.cast());
        }
        result?
    };
    let runtime = app.state::<Arc<EntryRuntime>>();
    let mut inner = runtime.inner.lock().unwrap();
    runtime.update_preferences(&mut inner, |p| p.floating = Some(position))
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    Mark,
    Comment,
    Screenshot,
    Control,
}
#[derive(Deserialize)]
pub struct Action {
    id: Uuid,
    kind: ActionKind,
    anchor_ms: i64,
    text: Option<String>,
    screenshot_scope: Option<DesktopScreenshotScope>,
    screenshot_confirmation: Option<DesktopScreenshotScope>,
    control: Option<String>,
}
#[derive(Serialize)]
pub struct ActionResult {
    outcome: &'static str,
    message: Option<String>,
    response: Option<Response>,
}
fn action_result(response: Response) -> ActionResult {
    match response {
        Response::Error { code, message, .. } => ActionResult {
            outcome: "rejected",
            message: Some(format!("{code}: {message}")),
            response: None,
        },
        response => ActionResult {
            outcome: "confirmed",
            message: None,
            response: Some(response),
        },
    }
}
enum PreparedAction {
    Send(Request),
    Known(Response),
}
impl Inner {
    fn prepare(
        &mut self,
        key: &str,
        action: &Action,
        window_id: Option<u32>,
    ) -> Result<PreparedAction, String> {
        if let Some(p) = self.pending.get(key) {
            if p.in_flight || (p.id != action.id && p.response.is_none()) {
                return Err("action_pending: 请先确认上一次操作的结果".into());
            }
            if p.id == action.id {
                if let Some(response) = &p.response {
                    // Keep the last resolved slot until a new ID replaces it.
                    // The WebView can lose its reply after core has committed;
                    // rebuilding a control request here would change its revision.
                    return Ok(PreparedAction::Known(response.clone()));
                }
            } else {
                self.pending.remove(key);
            }
        }
        if let Some(p) = self.pending.get_mut(key) {
            p.in_flight = true;
            Ok(PreparedAction::Send(p.request.clone()))
        } else {
            let request = match action.kind {
                ActionKind::Mark => Request::AddMoment {
                    cleanup_generation: None,
                    kind: MomentKind::Mark,
                    anchor_ms: action.anchor_ms,
                    text: None,
                },
                ActionKind::Comment => Request::AddMoment {
                    cleanup_generation: None,
                    kind: MomentKind::Comment,
                    anchor_ms: action.anchor_ms,
                    text: action.text.clone(),
                },
                ActionKind::Screenshot => Request::CaptureDesktopScreenshot {
                    scope: action.screenshot_scope.ok_or("尚未核对截图设置")?,
                    excluded_window_ids: vec![window_id.ok_or("入口窗口不可用")?],
                    anchor_ms: Some(action.anchor_ms),
                },
                ActionKind::Control => {
                    let state = self
                        .snapshot
                        .state
                        .as_ref()
                        .ok_or("状态暂不可得，请稍后重试")?;
                    if action.control.is_some() && action.control != self.snapshot.control {
                        return Err("录制状态已变化，请重新确认".into());
                    }
                    match self.snapshot.control.as_deref() {
                        Some("pause") => Request::Pause {
                            expected_revision: state.revision,
                        },
                        Some("resume") => Request::Resume {
                            expected_revision: state.revision,
                        },
                        Some("start") => Request::Start {
                            expected_revision: state.revision,
                        },
                        _ => return Err("正在切换，请稍后重试".into()),
                    }
                }
            };
            self.pending.insert(
                key.to_owned(),
                Pending {
                    id: action.id,
                    request: request.clone(),
                    in_flight: true,
                    response: None,
                },
            );
            Ok(PreparedAction::Send(request))
        }
    }
}
const SCREENSHOT_DISCLOSURE: &str = "deepseek-original-v1";

#[derive(Serialize)]
pub struct ScreenshotStatus {
    scope: DesktopScreenshotScope,
    needs_confirmation: bool,
}

impl EntryRuntime {
    fn disclosed(&self, scope: DesktopScreenshotScope) -> bool {
        // Never infer permission from prior onboarding or a cached in-memory
        // preference if the stored record is now absent or unreadable.
        match scope {
            DesktopScreenshotScope::Local => true,
            DesktopScreenshotScope::DeepseekOriginalV1
            | DesktopScreenshotScope::DeepseekOriginalPausedV1 => {
                Self::read_preferences(&self.path)
                    .ok()
                    .flatten()
                    .is_some_and(|p| {
                        p.screenshot_disclosure.as_deref() == Some(SCREENSHOT_DISCLOSURE)
                    })
            }
        }
    }

    // A status lookup remains cancellable until the WebView dispatches
    // the actual capture. It must never persist a prospective confirmation.
    fn disclosure_status(&self, scope: DesktopScreenshotScope) -> ScreenshotStatus {
        ScreenshotStatus {
            scope,
            needs_confirmation: !self.disclosed(scope),
        }
    }

    fn remember_screenshot(&self, scope: DesktopScreenshotScope) -> Result<(), String> {
        if scope == DesktopScreenshotScope::Local {
            return Ok(());
        }
        let mut inner = self.inner.lock().unwrap();
        self.update_preferences(&mut inner, |p| {
            p.screenshot_disclosure = Some(SCREENSHOT_DISCLOSURE.to_owned())
        })
    }
}

#[tauri::command]
pub async fn entry_screenshot_status(app: tauri::AppHandle) -> Result<ScreenshotStatus, String> {
    let runtime = Arc::clone(&app.state::<Arc<EntryRuntime>>());
    tauri::async_runtime::spawn_blocking(move || {
        let error = "无法核对截图设置，请重试";
        let Response::CloudStatus { queues, .. } =
            loppi_protocol::send_from(ClientKind::Gui, Request::CloudStatus).map_err(|_| error)?
        else {
            return Err(error.to_owned());
        };
        let queue = queues
            .iter()
            .find(|q| q.provider == CloudProvider::Llm)
            .ok_or(error)?;
        Ok(runtime.disclosure_status(DesktopScreenshotScope::for_queue(
            queue.configured,
            queue.paused,
        )))
    })
    .await
    .map_err(|_| "无法核对截图设置，请重试")?
}

impl Inner {
    fn screenshot_result(&mut self, id: Uuid) -> ActionResult {
        if let Some(pending) = self.pending.get("screenshot").filter(|p| p.id == id) {
            if pending.in_flight {
                return ActionResult {
                    outcome: "uncertain",
                    message: Some("截图仍在处理".into()),
                    response: None,
                };
            }
            if let Some(response) = &pending.response {
                return action_result(response.clone());
            }
            // Core may have committed after transport timeout. Free the slot
            // for a future explicit capture, never replay the original action.
            self.pending.remove("screenshot");
        }
        ActionResult {
            outcome: "rejected",
            message: Some("截图结果待确认，请查看时间线。未再次截图".into()),
            response: None,
        }
    }
}

#[tauri::command]
pub fn entry_screenshot_result(app: tauri::AppHandle, id: Uuid) -> ActionResult {
    app.state::<Arc<EntryRuntime>>()
        .inner
        .lock()
        .unwrap()
        .screenshot_result(id)
}

#[tauri::command]
pub async fn entry_action(app: tauri::AppHandle, action: Action) -> Result<ActionResult, String> {
    let runtime = Arc::clone(&app.state::<Arc<EntryRuntime>>());
    let confirmed_scope = action.screenshot_confirmation.filter(|scope| {
        matches!(action.kind, ActionKind::Screenshot) && Some(*scope) == action.screenshot_scope
    });
    let window_id = if matches!(action.kind, ActionKind::Screenshot) {
        if confirmed_scope.is_none()
            && !action
                .screenshot_scope
                .is_some_and(|scope| runtime.disclosed(scope))
        {
            return Ok(ActionResult {
                outcome: "rejected",
                message: Some("截图确认已变化，请重新核对".into()),
                response: None,
            });
        }
        Some(native(app.clone(), |_, n| Ok(unsafe { loppi_entry_window_id(n) })).await?)
    } else {
        None
    };
    let key = match action.kind {
        ActionKind::Mark => "mark",
        ActionKind::Comment => "comment",
        ActionKind::Screenshot => "screenshot",
        ActionKind::Control => "control",
    }
    .to_owned();
    let (prepared, accepted) = {
        let mut inner = runtime.inner.lock().unwrap();
        let prepared = inner.prepare(&key, &action, window_id);
        let accepted = inner.pending.get(&key).is_some_and(|p| p.id == action.id);
        (prepared, accepted)
    };
    let request = match prepared {
        // A competing, unaccepted ID is definitively refused. The same accepted
        // ID still in flight must remain uncertain so its client can confirm it.
        // Neither case may turn a confirmation into a fresh inverse control.
        Err(message) => {
            return Ok(ActionResult {
                outcome: if accepted { "uncertain" } else { "rejected" },
                message: Some(message),
                response: None,
            });
        }
        Ok(PreparedAction::Known(response)) => return Ok(action_result(response)),
        Ok(PreparedAction::Send(request)) => request,
    };
    let id = action.id;
    // All handling, including resetting the slot, belongs to this blocking job.
    // A disconnected WebView cannot leave an action permanently in flight.
    let result = tauri::async_runtime::spawn_blocking(move || {
        let activate = matches!(request, Request::Start { .. } | Request::Resume { .. });
        let response = loppi_protocol::send_from_with_id(ClientKind::Gui, request, id);
        if activate && matches!(&response,Ok(reply) if !matches!(reply,Response::Error{..})) {
            runtime.activated();
        }
        // Persist only a confirmation attached to a successfully saved image.
        // Failure to save this preference means asking again next time.
        if let (Some(scope), Ok(Response::MomentSaved { .. })) = (confirmed_scope, &response) {
            let _ = runtime.remember_screenshot(scope);
        }
        {
            let mut inner = runtime.inner.lock().unwrap();
            if let Some(p) = inner.pending.get_mut(&key) {
                p.in_flight = false;
                p.response = response.as_ref().ok().cloned();
            }
        }
        runtime.request_refresh();
        match response {
            Ok(response) => {
                if matches!(response, Response::MomentSaved { .. }) {
                    let _ = app.emit("loppi-moment-changed", ());
                }
                action_result(response)
            }
            Err(message) => ActionResult {
                outcome: "uncertain",
                message: Some(format!("结果尚未确认；再次点击可确认原操作（{message}）")),
                response: None,
            },
        }
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn screenshot_disclosure_is_explicit_shared_and_versioned() {
        use DesktopScreenshotScope::*;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("entry-preferences.json");
        let runtime = EntryRuntime::new(path.clone());
        assert!(runtime.disclosed(Local));
        assert!(!runtime.disclosed(DeepseekOriginalV1));
        // Both initial and confirmation-time lookups are read-only. A late
        // response, cancellation or changed queue cannot approve future shots.
        for scope in [
            DeepseekOriginalV1,
            DeepseekOriginalV1,
            DeepseekOriginalPausedV1,
        ] {
            assert!(runtime.disclosure_status(scope).needs_confirmation);
            assert!(!path.exists());
        }
        runtime.remember_screenshot(Local).unwrap();
        assert!(!path.exists());
        runtime
            .remember_screenshot(DeepseekOriginalPausedV1)
            .unwrap();
        assert!(
            !runtime
                .disclosure_status(DeepseekOriginalPausedV1)
                .needs_confirmation
        );
        assert!(EntryRuntime::new(path.clone()).disclosed(DeepseekOriginalV1));
        let saved = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            &path,
            saved.replace(SCREENSHOT_DISCLOSURE, "older-disclosure"),
        )
        .unwrap();
        assert!(!runtime.disclosed(DeepseekOriginalV1));
        std::fs::write(&path, b"{").unwrap();
        assert!(!runtime.disclosed(DeepseekOriginalV1));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn changing_entry_layout_never_recreates_a_stale_screenshot_disclosure() {
        use DesktopScreenshotScope::*;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("entry-preferences.json");
        let runtime = EntryRuntime::new(path.clone());
        let switch = |mode| {
            let mut inner = runtime.inner.lock().unwrap();
            runtime.update_preferences(&mut inner, |p| p.mode = mode)
        };
        // Existing installations have no disclosure. A successful explicit
        // capture is shared by both entry modes and survives a fresh runtime.
        std::fs::write(&path, br#"{"schema_version":1,"mode":"top"}"#).unwrap();
        switch(Mode::Floating).unwrap();
        assert!(!runtime.disclosed(DeepseekOriginalV1));
        runtime.remember_screenshot(DeepseekOriginalV1).unwrap();
        switch(Mode::Top).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(EntryRuntime::new(path.clone()).disclosed(DeepseekOriginalPausedV1));

        // A stale window must neither overwrite a newer disclosure with its
        // old approval nor treat an unreadable record as permission.
        let newer = saved.replace(SCREENSHOT_DISCLOSURE, "deepseek-original-v2");
        std::fs::write(&path, newer).unwrap();
        switch(Mode::Floating).unwrap();
        assert!(!runtime.disclosed(DeepseekOriginalV1));
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("deepseek-original-v2")
        );
        runtime.remember_screenshot(DeepseekOriginalV1).unwrap();
        std::fs::write(&path, b"{").unwrap();
        switch(Mode::Top).unwrap();
        assert!(!runtime.disclosed(DeepseekOriginalV1));
        runtime.remember_screenshot(DeepseekOriginalV1).unwrap();
        std::fs::remove_file(&path).unwrap();
        switch(Mode::Floating).unwrap();
        assert!(!EntryRuntime::new(path.clone()).disclosed(DeepseekOriginalV1));

        for version in [1, 2] {
            let positional = format!(r#"[{version},"top",null,"{SCREENSHOT_DISCLOSURE}"]"#);
            std::fs::write(&path, positional).unwrap();
            assert!(!runtime.disclosed(DeepseekOriginalV1));
            switch(Mode::Top).unwrap();
            assert!(!EntryRuntime::new(path.clone()).disclosed(DeepseekOriginalPausedV1));
        }

        // A newer incompatible preference file must not be silently downgraded.
        let future = br#"{"schema_version":2,"mode":"other"}"#;
        std::fs::write(&path, future).unwrap();
        assert!(switch(Mode::Top).is_err());
        assert!(runtime.remember_screenshot(DeepseekOriginalV1).is_err());
        assert_eq!(std::fs::read(path).unwrap(), future.as_slice());
    }

    #[test]
    fn screenshot_receipt_never_dispatches_a_second_capture() {
        let runtime = EntryRuntime::new(
            std::env::temp_dir().join(format!("loppi-entry-{}.json", Uuid::new_v4())),
        );
        let mut inner = runtime.inner.lock().unwrap();
        let id = Uuid::new_v4();
        assert_eq!(inner.screenshot_result(id).outcome, "rejected");
        let request = Request::CaptureDesktopScreenshot {
            scope: DesktopScreenshotScope::Local,
            anchor_ms: Some(1),
            excluded_window_ids: vec![1],
        };
        inner.pending.insert(
            "screenshot".into(),
            Pending {
                id,
                request,
                in_flight: true,
                response: None,
            },
        );
        assert_eq!(inner.screenshot_result(id).outcome, "uncertain");
        assert_eq!(inner.screenshot_result(Uuid::new_v4()).outcome, "rejected");
        assert!(inner.pending["screenshot"].in_flight);
        inner.pending.get_mut("screenshot").unwrap().in_flight = false;
        assert_eq!(inner.screenshot_result(id).outcome, "rejected");
        assert!(!inner.pending.contains_key("screenshot"));
    }

    #[test]
    fn saved_platform_position_preserves_floating_mode_on_reload() {
        #[cfg(target_os = "windows")]
        let (display, x, y) = ("windows-desktop".to_string(), -800.0, 700.0);
        #[cfg(not(target_os = "windows"))]
        let (display, x, y) = (Uuid::new_v4().to_string(), 0.3, 0.7);
        let path = std::env::temp_dir().join(format!("loppi-position-{}.json", Uuid::new_v4()));
        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "schema_version":1,"mode":"floating",
                "floating":{"display_uuid":display,"x":x,"y":y}
            }))
            .unwrap(),
        )
        .unwrap();
        let runtime = EntryRuntime::new(path.clone());
        let inner = runtime.inner.lock().unwrap();
        assert_eq!(inner.prefs.mode, Mode::Floating);
        assert_eq!(inner.prefs.floating.as_ref().unwrap().x, x);
        assert!(
            !Position {
                display_uuid: display.clone(),
                x: f64::NAN,
                y
            }
            .valid()
        );
        assert!(
            !Position {
                display_uuid: "bad-display".into(),
                x,
                y
            }
            .valid()
        );
        assert!(
            !Position {
                display_uuid: display,
                x: 1_000_001.0,
                y
            }
            .valid()
        );
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn device_backoff_is_woken_only_on_the_matching_ready_edge() {
        use loppi_protocol::AudioSource::*;
        let mut s = state();
        s.microphone_phase = Phase::Unavailable;
        s.system_phase = Phase::Unavailable;
        let mut devices = RecoveryEdges::default();
        assert!(devices.observe(&s, [false, false]).is_empty());
        assert_eq!(devices.observe(&s, [true, false]), vec![Microphone]);
        assert!(devices.observe(&s, [true, false]).is_empty());
        assert_eq!(devices.observe(&s, [true, true]), vec![System]);
        s.system_phase = Phase::Disabled;
        assert!(devices.observe(&s, [true, false]).is_empty());
        assert!(devices.observe(&s, [true, true]).is_empty());
    }

    fn state() -> ServiceState {
        serde_json::from_value(serde_json::json!({"revision":1,"enabled_intent":true,"paused_intent":false,"storage_paused":false,"microphone_enabled":true,"system_enabled":true,"capture_state":"recording","reason":null,"microphone_recording":true,"system_recording":true,"microphone_reason":null,"system_reason":null,"microphone_phase":"recording","system_phase":"recording","capture_blocker":"none"})).unwrap()
    }
    #[test]
    fn mode_change_invalidates_even_an_old_collapsed_layout() {
        let runtime = EntryRuntime::new(
            std::env::temp_dir().join(format!("loppi-entry-{}.json", Uuid::new_v4())),
        );
        let mut inner = runtime.inner.lock().unwrap();
        inner.layout_generation = 3;
        assert!(inner.layout_is_current(3, Mode::Top, View::Collapsed));
        inner.snapshot.mode = Mode::Floating;
        inner.canceled_generation = 3;
        assert!(!inner.layout_is_current(3, Mode::Top, View::Collapsed));
        assert!(!inner.layout_is_current(3, Mode::Floating, View::Comment));
        inner.layout_generation = 4;
        assert!(inner.layout_is_current(4, Mode::Floating, View::Comment));
    }
    #[test]
    fn top_input_focus_intent_survives_layout_but_never_a_cancellation() {
        let runtime = EntryRuntime::new(
            std::env::temp_dir().join(format!("loppi-entry-{}.json", Uuid::new_v4())),
        );
        let mut inner = runtime.inner.lock().unwrap();
        for view in [View::Panel, View::Comment] {
            inner.snapshot.mode = Mode::Top;
            inner.layout_generation = 4;
            inner.canceled_generation = 0;
            inner.view = view;
            assert!(inner.focus_is_current(3));
            assert!(!inner.focus_is_current(5));
            inner.canceled_generation = 4;
            // Even if a delayed background render has registered a newer layout,
            // its original user-focus intent remains canceled.
            inner.layout_generation = 5;
            assert!(!inner.focus_is_current(3));
            assert!(!inner.focus_is_current(4));
            assert!(inner.focus_is_current(5));
            inner.snapshot.mode = Mode::Floating;
            assert!(!inner.focus_is_current(5));
            inner.snapshot.mode = Mode::Top;
            inner.view = View::Collapsed;
            assert!(!inner.focus_is_current(5));
        }
    }
    #[test]
    fn disabled_missing_source_is_healthy_but_enabled_missing_is_partial() {
        let mut s = state();
        s.system_recording = false;
        s.system_phase = Phase::Unavailable;
        assert_eq!(presentation(Some(&s)).0, Appearance::Partial);
        s.system_enabled = false;
        s.system_phase = Phase::Disabled;
        assert_eq!(presentation(Some(&s)).0, Appearance::Listening);
    }
    #[test]
    fn source_startup_waits_and_does_not_claim_a_failure_or_rearm_alerts() {
        let mut s = state();
        s.system_recording = false;
        s.system_phase = Phase::Starting;
        assert_eq!(presentation(Some(&s)).0, Appearance::Waiting);
        assert_eq!(presentation(Some(&s)).2.as_deref(), Some("pause"));
    }
    #[test]
    fn lost_core_or_webview_reply_keeps_original_control_revision() {
        let runtime = EntryRuntime::new(
            std::env::temp_dir().join(format!("loppi-entry-{}.json", Uuid::new_v4())),
        );
        let mut inner = runtime.inner.lock().unwrap();
        inner.observe(Ok(state()));
        let action = Action {
            id: Uuid::new_v4(),
            screenshot_scope: None,
            screenshot_confirmation: None,
            control: None,
            kind: ActionKind::Control,
            anchor_ms: 100,
            text: None,
        };
        assert!(matches!(
            inner.prepare("control", &action, None).unwrap(),
            PreparedAction::Send(Request::Pause {
                expected_revision: 1
            })
        ));
        assert!(inner.prepare("control", &action, None).is_err());
        // A transport failure permits retry but changes neither request nor ID.
        inner.pending.get_mut("control").unwrap().in_flight = false;
        inner.snapshot.state.as_mut().unwrap().revision = 9;
        assert!(matches!(
            inner.prepare("control", &action, None).unwrap(),
            PreparedAction::Send(Request::Pause {
                expected_revision: 1
            })
        ));
        let confirmed = Response::Status {
            state: state(),
            id: action.id,
        };
        let slot = inner.pending.get_mut("control").unwrap();
        slot.in_flight = false;
        slot.response = Some(confirmed);
        assert!(matches!(
            inner.prepare("control", &action, None).unwrap(),
            PreparedAction::Known(_)
        ));
        let next = Action {
            id: Uuid::new_v4(),
            ..action
        };
        assert!(matches!(
            inner.prepare("control", &next, None).unwrap(),
            PreparedAction::Send(Request::Pause {
                expected_revision: 9
            })
        ));
    }
    #[test]
    fn uncertain_save_blocks_new_identity_but_does_not_block_pause() {
        let runtime = EntryRuntime::new(
            std::env::temp_dir().join(format!("loppi-entry-{}.json", Uuid::new_v4())),
        );
        let mut inner = runtime.inner.lock().unwrap();
        inner.observe(Ok(state()));
        let first = Action {
            id: Uuid::new_v4(),
            screenshot_scope: None,
            screenshot_confirmation: None,
            control: None,
            kind: ActionKind::Comment,
            anchor_ms: 100,
            text: Some("original".into()),
        };
        inner.prepare("comment", &first, None).unwrap();
        inner.pending.get_mut("comment").unwrap().in_flight = false;
        let changed = Action {
            id: first.id,
            screenshot_scope: None,
            screenshot_confirmation: None,
            control: None,
            kind: ActionKind::Comment,
            anchor_ms: 200,
            text: Some("changed".into()),
        };
        assert!(
            matches!(inner.prepare("comment", &changed, None).unwrap(), PreparedAction::Send(Request::AddMoment { anchor_ms: 100, text: Some(t), .. }) if t == "original")
        );
        inner.pending.get_mut("comment").unwrap().in_flight = false;
        let new = Action {
            id: Uuid::new_v4(),
            ..changed
        };
        assert!(inner.prepare("comment", &new, None).is_err());
        let pause = Action {
            id: Uuid::new_v4(),
            screenshot_scope: None,
            screenshot_confirmation: None,
            control: None,
            kind: ActionKind::Control,
            anchor_ms: 200,
            text: None,
        };
        assert!(matches!(
            inner.prepare("control", &pause, None).unwrap(),
            PreparedAction::Send(Request::Pause { .. })
        ));
    }
    #[test]
    fn only_actual_manual_pause_sleeps_and_unknown_never_stays_healthy() {
        let mut s = state();
        s.paused_intent = true;
        s.microphone_phase = Phase::Stopping;
        s.system_phase = Phase::Stopping;
        assert_eq!(presentation(Some(&s)).0, Appearance::Waiting);
        s.microphone_recording = false;
        s.system_recording = false;
        s.microphone_phase = Phase::Idle;
        s.system_phase = Phase::Idle;
        assert_eq!(presentation(Some(&s)).0, Appearance::Sleeping);
        s.storage_paused = true;
        assert_eq!(presentation(Some(&s)).0, Appearance::Interrupted);
        s.storage_recoverable = true;
        assert_eq!(presentation(Some(&s)).0, Appearance::Sleeping);
        assert_eq!(presentation(Some(&s)).2.as_deref(), Some("resume"));
        s.microphone_phase = Phase::Stopping;
        assert_eq!(presentation(Some(&s)).0, Appearance::Waiting);
        assert_eq!(presentation(Some(&s)).2, None);
        assert_eq!(presentation(None).0, Appearance::Waiting);
    }
    #[test]
    fn fault_reminds_once_and_only_normal_recovery_rearms() {
        let runtime = EntryRuntime::new(
            std::env::temp_dir().join(format!("loppi-entry-{}.json", Uuid::new_v4())),
        );
        let mut inner = runtime.inner.lock().unwrap();
        let mut fault = state();
        fault.microphone_recording = false;
        fault.system_recording = false;
        fault.microphone_phase = Phase::Unavailable;
        fault.system_phase = Phase::Unavailable;
        fault.capture_blocker = Blocker::SourceUnavailable;
        assert!(inner.observe(Ok(fault.clone())).notice.is_none());
        assert!(inner.observe(Ok(state())).notice.is_none());
        assert!(inner.observe(Ok(fault.clone())).notice.is_some());
        assert!(inner.observe(Ok(fault.clone())).notice.is_none());
        assert!(inner.observe(Err("unreachable".into())).notice.is_none());
        let mut partial = state();
        partial.system_recording = false;
        partial.system_phase = Phase::Unavailable;
        assert!(inner.observe(Ok(partial)).notice.is_none());
        assert!(inner.observe(Ok(fault.clone())).notice.is_none());
        inner.observe(Ok(state()));
        assert!(inner.observe(Ok(fault)).notice.is_some());
    }
    #[test]
    fn unknown_initial_state_does_not_make_startup_fault_a_new_alert() {
        let runtime = EntryRuntime::new(
            std::env::temp_dir().join(format!("loppi-entry-{}.json", Uuid::new_v4())),
        );
        let mut inner = runtime.inner.lock().unwrap();
        inner.observe(Err("unreachable".into()));
        let mut s = state();
        s.storage_paused = true;
        s.microphone_recording = false;
        s.system_recording = false;
        assert!(inner.observe(Ok(s)).notice.is_none());
    }
}

trait NativeWindow {
    fn native_window(&self) -> Result<*mut std::ffi::c_void, String>;
}
impl NativeWindow for tauri::WebviewWindow {
    fn native_window(&self) -> Result<*mut std::ffi::c_void, String> {
        #[cfg(target_os = "macos")]
        {
            self.ns_window().map_err(|e| e.to_string())
        }
        #[cfg(windows)]
        {
            self.hwnd()
                .map(|h| h.0 as *mut std::ffi::c_void)
                .map_err(|e| e.to_string())
        }
    }
}
