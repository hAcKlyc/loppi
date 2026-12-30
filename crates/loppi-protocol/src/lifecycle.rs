//! GUI-session ownership coordination. Never reads or writes the business DB.
use super::*;
use crate::platform::OpenOptions;
use serde_json::{Value, json};
use std::fs::File;
use std::io::{self, ErrorKind};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::sync::{RwLock, RwLockReadGuard};

use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub(crate) struct Session {
    ready: bool,
    generation: u64,
    failure: Option<(Instant, String)>,
    failures: u32,
}

impl Session {
    fn record_failure(&mut self, message: String) -> String {
        self.ready = false;
        let seconds = (1u64 << self.failures.min(5)).min(30);
        self.failures = self.failures.saturating_add(1);
        self.failure = Some((
            Instant::now() + Duration::from_secs(seconds),
            message.clone(),
        ));
        message
    }
}

static SESSION: RwLock<Session> = RwLock::new(Session {
    ready: false,
    generation: 0,
    failure: None,
    failures: 0,
});
// Set before draining even when a long export owns a shared lease.
static STOPPING: AtomicBool = AtomicBool::new(false);
const WAIT: Duration = Duration::from_secs(30);
const EXCHANGE: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(50);

// Startup owns a single clock, including any time spent waiting for a different
// GUI, verifying the binary and draining a handoff. Exit must still run while
// STOPPING is set, with the original lock and request timeouts.
#[derive(Clone, Copy)]
struct Budget {
    until: Instant,
    phase: Phase,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Startup,
    Handoff,
    Exit,
}

impl Budget {
    fn start() -> Self {
        Self {
            until: Instant::now() + WAIT,
            phase: Phase::Startup,
        }
    }

    fn exit(limit: Duration) -> Self {
        Self {
            until: Instant::now() + limit,
            phase: Phase::Exit,
        }
    }

    fn remaining(self) -> io::Result<Duration> {
        if self.phase == Phase::Startup && STOPPING.load(Ordering::Acquire) {
            return Err(io::Error::other("loppi 正在退出"));
        }
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::Error::new(
                ErrorKind::TimedOut,
                if self.phase != Phase::Exit {
                    "后台启动超时，请稍后重试"
                } else {
                    "后台仍在结束任务，请稍后重试"
                },
            ));
        }
        Ok(left)
    }

    fn pause(self) -> Result<(), String> {
        thread::sleep(self.remaining().map_err(|e| e.to_string())?.min(POLL));
        Ok(())
    }
}
pub fn freeze_gui_requests() {
    STOPPING.store(true, Ordering::Release);
}
fn active() -> Result<(), String> {
    if STOPPING.load(Ordering::Acquire) {
        return Err("loppi 正在退出".into());
    }
    Ok(())
}

type RecoveryListener = Box<dyn Fn(Option<Result<(), String>>) + Send + Sync>;
static LISTENER: std::sync::OnceLock<RecoveryListener> = std::sync::OnceLock::new();

pub fn set_gui_recovery_listener(
    listener: impl Fn(Option<Result<(), String>>) + Send + Sync + 'static,
) {
    let _ = LISTENER.set(Box::new(listener));
}

pub(crate) fn existing_lease() -> Result<RwLockReadGuard<'static, Session>, String> {
    active()?;
    let lease = SESSION.read().map_err(|e| e.to_string())?;
    active()?;
    Ok(lease)
}

// Do not promote a read lease, and never resend bytes after entering send_with_policy.
pub(crate) fn gui_connection(
    socket: &Path,
) -> Result<(RwLockReadGuard<'static, Session>, UnixStream), String> {
    active()?;
    let read = SESSION.read().map_err(|e| e.to_string())?;
    active()?;
    if read.ready
        && let Ok(stream) = UnixStream::connect(socket)
    {
        return Ok((read, stream));
    }
    let generation = read.generation;
    drop(read);
    let mut session = SESSION.write().map_err(|e| e.to_string())?;
    active()?;
    if let Some((until, message)) = &session.failure
        && (generation != session.generation || Instant::now() < *until)
    {
        return Err(message.clone());
    }
    if !session.ready || generation == session.generation {
        session.generation = session.generation.wrapping_add(1);
        if let Some(listener) = LISTENER.get() {
            listener(None);
        }
        let result = ensure_current();
        if let Some(listener) = LISTENER.get() {
            listener(Some(result.clone()));
        }
        if let Err(reason) = result {
            return Err(session.record_failure(reason));
        }
        session.ready = true;
        session.failures = 0;
        session.failure = None;
    }
    drop(session);
    let read = SESSION.read().map_err(|e| e.to_string())?;
    active()?;
    if !read.ready {
        return Err("后台连接已失效，请重试".into());
    }
    UnixStream::connect(socket)
        .map(|stream| (read, stream))
        .map_err(|e| format!("后台重新连接失败：{e}"))
}

pub fn retry_gui_connection() -> Result<(), String> {
    active()?;
    let mut session = SESSION.write().map_err(|e| e.to_string())?;
    active()?;
    session.failure = None;
    Ok(())
}

/// Drain GUI requests first; unlike send_from(Quit), never starts a Core to stop it.
pub fn quit_gui_core() -> Result<(), String> {
    freeze_gui_requests();
    let _session = SESSION.write().map_err(|e| e.to_string())?;
    let directory = data_dir()?;
    if !directory.exists() {
        return Ok(());
    }
    let _gate = lock(&directory.join("lifecycle.lock"), Budget::exit(WAIT))?;
    if let Some(build) = inspect(Budget::exit(EXCHANGE))? {
        if build != build_info("core") {
            return Err("后台版本已改变，未向其他版本发出退出指令".into());
        }
        stop(false, Budget::exit(EXCHANGE))?;
    }
    wait_stopped(&directory, Budget::exit(WAIT))
}

/// Reopen this GUI's IPC barrier after an aborted update. The next request must
/// inspect the owner again: shutdown may have succeeded before installation failed.
pub fn resume_gui_core() -> Result<(), String> {
    let mut session = SESSION.write().map_err(|e| e.to_string())?;
    *session = Session {
        generation: session.generation.wrapping_add(1),
        ..Session::default()
    };
    STOPPING.store(false, Ordering::Release);
    Ok(())
}

/// No launch or handoff. A missing socket alone does not prove the owner stopped.
pub fn check_gui_owner() -> Result<bool, String> {
    let directory = data_dir()?;
    if !directory.exists() {
        return Ok(false);
    }
    let _gate = lock(&directory.join("lifecycle.lock"), Budget::exit(WAIT))?;
    match inspect(Budget::exit(EXCHANGE))? {
        Some(build) if build == build_info("core") => Ok(true),
        Some(_) => Err("后台版本已改变，请使用对应版本的应用".into()),
        None => {
            wait_stopped(&directory, Budget::exit(WAIT))?;
            Ok(false)
        }
    }
}

// Raw JSON intentionally decouples this stable handshake from ServiceState.
fn inspect(budget: Budget) -> Result<Option<BuildInfo>, String> {
    let status = match exchange(budget, json!({"type":"status"})) {
        Ok(value) => value,
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                || e.kind() == std::io::ErrorKind::ConnectionRefused =>
        {
            return Ok(None);
        }
        Err(e) => return Err(format!("无法连接 loppi 后台：{e}")),
    };
    require_type(&status, "status")?;
    let reply = exchange(budget, json!({"type":"lifecycle","action":"inspect"}))
        .map_err(|e| format!("无法检查 loppi 后台版本：{e}"))?;
    require_type(&reply, "lifecycle")?;
    let build = serde_json::from_value(reply["build"].clone())
        .map_err(|e| format!("无效的后台版本：{e}"))?;
    Ok(Some(build))
}

fn can_reuse(build: &BuildInfo, expected: &BuildInfo) -> Result<bool, String> {
    if build == expected {
        Ok(true)
    } else if newer(build, expected)? {
        Err("后台来自更新的 loppi，请打开已安装的最新版本".into())
    } else {
        Ok(false)
    }
}

fn ensure_current() -> Result<(), String> {
    let mut budget = Budget::start();
    let directory = data_dir()?;
    fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    crate::platform::set_mode(&directory, 0o700).map_err(|e| e.to_string())?;
    let _gate = lock(&directory.join("lifecycle.lock"), budget)?;
    let owner = inspect(budget)?;
    let expected = build_info("core");
    if let Some(build) = &owner
        && can_reuse(build, &expected)?
    {
        return Ok(());
    }
    // Validate the replacement before asking the running owner to leave.
    let binary = core_binary_path()?;
    let mut probe = crate::platform::command(&binary)
        .arg("--build-info")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let deadline = budget.until.min(Instant::now() + EXCHANGE);
    loop {
        match probe.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline && active().is_ok() => {
                thread::sleep(Duration::from_millis(10))
            }
            _ => {
                let _ = probe.kill();
                let _ = probe.wait();
                return Err("检查后台版本超时或已取消".into());
            }
        }
    }
    let output = probe.wait_with_output().map_err(|e| e.to_string())?;
    let bundled: BuildInfo = serde_json::from_slice(&output.stdout)
        .map_err(|_| "安装包后台版本无效，请重新安装完整的 loppi")?;
    if !output.status.success() || bundled != expected {
        return Err("安装包组件版本不一致，请重新安装完整的 loppi".into());
    }
    budget.remaining().map_err(|e| e.to_string())?;
    // A login item can take over while probing the binary. A late owner
    // goes through exactly the same reuse / no downgrade / handoff decision.
    let current = match inspect(budget)? {
        Some(build) => Some(build),
        None => owner_while_locked(&directory, budget)?,
    };
    let mode = if let Some(build) = current {
        if can_reuse(&build, &expected)? {
            return Ok(());
        }
        // Handoff does not record explicit exit. Once we ask the old owner
        // to leave, finish the transfer under the same deadline, even if
        // Quit arrives during its reply. The session write lease then lets
        // quit_gui_core verify and stop the replacement before any AppOpened.
        active()?;
        budget.phase = Phase::Handoff;
        let mode = stop(true, budget)?;
        wait_stopped(&directory, budget)?;
        Some(mode)
    } else {
        None
    };
    budget.remaining().map_err(|e| e.to_string())?;
    let mut command = crate::platform::command(binary);
    command.arg("serve");
    if let Some(mode) = mode {
        command.args(["--handoff", mode]);
    } else {
        command.arg("--on-demand");
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("无法启动新版 loppi 后台：{e}"))?;
    // Keep the local child handle until ownership is verified. Never
    // signal a PID obtained via the socket, a lock file or a previous run.
    wait_for_start(&mut child, budget, |exited| {
        // On-demand children exit successfully if another launcher won the race.
        let build = if exited {
            owner_while_locked(&directory, budget)?
        } else {
            inspect(budget)?
        };
        match build {
            Some(build) if build == expected => Ok(true),
            Some(_) => Err("另一个版本的 loppi 正在使用后台，请退出旧版应用后重试".into()),
            None => Ok(false),
        }
    })?;
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

// Only a launch with no known owner may join an independently starting Core.
// Handoff, quit and exit verification still require actual lock release.
fn owner_while_locked(directory: &Path, budget: Budget) -> Result<Option<BuildInfo>, String> {
    // A login item reserves core-start.lock before taking core.lock. Ordinary
    // Core children exit successfully during this window. Wait for the
    // reservation to settle, but never hold the gate across IPC or spawn.
    drop(lock(&directory.join("core-start.lock"), budget)?);
    let owner = lock_file(&directory.join("core.lock"))?;
    loop {
        budget.remaining().map_err(|e| e.to_string())?;
        match crate::platform::try_lock_exclusive(&owner) {
            Ok(()) => return Ok(None),
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.to_string()),
        }
        if let Some(build) = inspect(budget)? {
            return Ok(Some(build));
        }
        budget.pause()?;
    }
}

fn wait_for_start(
    child: &mut std::process::Child,
    budget: Budget,
    mut ready: impl FnMut(bool) -> Result<bool, String>,
) -> Result<(), String> {
    let result = loop {
        let exited = match child.try_wait() {
            Ok(Some(status)) if status.success() => true,
            Ok(Some(_)) => return Err("loppi 后台启动后提前结束".into()),
            Err(e) => break Err(e.to_string()),
            Ok(None) => false,
        };
        match ready(exited) {
            Ok(true) => return Ok(()),
            Err(reason) => break Err(reason),
            Ok(false) if exited => return Err("loppi 后台启动后提前结束".into()),
            Ok(false) => {}
        }
        if let Err(reason) = budget.pause() {
            break Err(reason);
        }
    };
    let _ = child.kill();
    child
        .wait()
        .map_err(|e| format!("未能确认启动进程已结束：{e}"))?;
    result
}

fn newer(running: &BuildInfo, bundled: &BuildInfo) -> Result<bool, String> {
    fn version(s: &str) -> Result<Vec<u32>, String> {
        s.split('.')
            .map(|v| v.parse().map_err(|_| "无法比较 loppi 版本".into()))
            .collect()
    }
    let a = version(&running.version)?;
    let b = version(&bundled.version)?;
    Ok(a > b || (a == b && running.built_at_epoch > bundled.built_at_epoch))
}

fn stop(handoff: bool, budget: Budget) -> Result<&'static str, String> {
    // Never resend a shutdown command if its acknowledgment was lost.
    let reply = exchange(
        Budget {
            until: budget.until.min(Instant::now() + EXCHANGE),
            ..budget
        },
        json!({"type":"lifecycle","action":if handoff {"handoff"} else {"quit"}}),
    )
    .map_err(|e| format!("loppi 后台尚未退出，请重试：{e}"))?;
    require_type(&reply, "lifecycle")?;
    let capture = reply["allow_capture"]
        .as_bool()
        .ok_or("后台未返回采集状态")?;
    let normal = reply["normal_run"].as_bool().ok_or("后台未返回运行状态")?;
    Ok(if capture {
        "capture"
    } else if normal {
        "normal"
    } else {
        "query"
    })
}

fn require_type(reply: &Value, expected: &str) -> Result<(), String> {
    if reply["type"] == expected {
        Ok(())
    } else {
        Err(format!(
            "loppi 后台返回异常：{}",
            reply["message"].as_str().unwrap_or("无效响应")
        ))
    }
}

fn exchange(budget: Budget, request: Value) -> io::Result<Value> {
    let id = Uuid::new_v4();
    let path = socket_path().map_err(io::Error::other)?;
    budget.remaining()?;
    #[cfg(unix)]
    let mut stream = UnixStream::connect(path)?;
    #[cfg(windows)]
    let mut stream = UnixStream::connect_until(
        &path,
        budget.until,
        (budget.phase == Phase::Startup).then_some(&STOPPING),
    )?;
    let timeout = budget.remaining()?;
    // A macOS socket may reject setsockopt after the peer has sent EOF.
    // Set this once, before writing, and check the shared cutoff on every read.
    #[cfg(unix)]
    let timeout = if budget.phase != Phase::Exit {
        timeout.min(Duration::from_millis(100))
    } else {
        timeout
    };
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(budget.remaining()?.min(EXCHANGE)))?;
    stream.write_all(&serde_json::to_vec(
        &json!({"version":PROTOCOL_VERSION,"id":id,"client":"gui","request":request}),
    )?)?;
    stream.shutdown(std::net::Shutdown::Write)?;
    // The listener is bound before recovery. Keep this single request alive
    // through recovery instead of queuing another status for every timeout.
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        budget.remaining()?;
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) if bytes.len() + n <= 1024 * 1024 => bytes.extend_from_slice(&chunk[..n]),
            Ok(_) => return Err(io::Error::other("lifecycle reply too large")),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            #[cfg(unix)]
            Err(e)
                if budget.phase != Phase::Exit
                    && matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
            {
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    let value: Value = serde_json::from_slice(&bytes)?;
    if value["id"] != id.to_string() {
        return Err(std::io::Error::other("lifecycle response ID mismatch"));
    }
    Ok(value)
}

fn lock_file(path: &Path) -> Result<File, String> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .map_err(|e| e.to_string())
}

fn lock(path: &Path, budget: Budget) -> Result<File, String> {
    let file = lock_file(path)?;
    loop {
        budget.remaining().map_err(|e| e.to_string())?;
        match crate::platform::try_lock_exclusive(&file) {
            Ok(()) => return Ok(file),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.to_string()),
        }
        budget.pause()?;
    }
}

fn wait_stopped(directory: &Path, budget: Budget) -> Result<(), String> {
    // The Core releases this only after capture children have joined and the
    // socket has been removed. Never unlink a live socket or kill a busy owner.
    let _owner = lock(&directory.join("core.lock"), budget)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn unconfirmed_children_are_reaped_on_timeout_cancel_and_bad_handshake() {
        for failure in [None, Some("cancelled"), Some("invalid handshake")] {
            for _ in 0..20 {
                let mut child = std::process::Command::new("/bin/sleep")
                    .arg("30")
                    .spawn()
                    .unwrap();
                let result =
                    wait_for_start(&mut child, Budget::exit(Duration::from_millis(5)), |_| {
                        match failure {
                            Some(reason) => Err(reason.into()),
                            None => Ok(false),
                        }
                    });
                assert!(result.is_err());
                assert!(child.try_wait().unwrap().is_some());
            }
        }
    }

    #[test]
    fn never_replace_a_newer_release_or_same_version_newer_build() {
        let base = build_info("core");
        let mut newer_build = base.clone();
        newer_build.built_at_epoch += 1;
        assert!(newer(&newer_build, &base).unwrap());
        newer_build.version = "9.0.0".into();
        newer_build.built_at_epoch = 0;
        assert!(newer(&newer_build, &base).unwrap());
        assert!(!newer(&base, &base).unwrap());
    }
}
