//! Local diagnostic timings survive a failed Core launch. No synchronous IPC or
//! disk access from the WebView, no free text and no business state.
use loppi_protocol::platform::{NOFOLLOW, OpenOptions};
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
    sync::{OnceLock, mpsc},
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const LIMIT: u64 = 128 * 1024;
const FIRST_MINUTE: u64 = 60_000;

struct Trace {
    start: Instant,
    sender: mpsc::SyncSender<Sample>,
}
static TRACE: OnceLock<Trace> = OnceLock::new();

struct Sample {
    phase: &'static str,
    at: u64,
    elapsed_ms: u64,
    web_ms: Option<u64>,
    request: Option<Uuid>,
}

#[derive(Serialize, Deserialize)]
struct Record {
    boot: Uuid,
    update: Option<Uuid>,
    version: String,
    phase: String,
    at: u64,
    elapsed_ms: u64,
    web_ms: Option<u64>,
    request: Option<Uuid>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn init(start: Instant) {
    let (sender, receiver) = mpsc::sync_channel::<Sample>(64);
    if TRACE.set(Trace { start, sender }).is_err() {
        return;
    }
    // Logging is best effort. A full queue, IO error or missing directory
    // cannot make launching, activating, or leaving the app fail.
    let _ = std::thread::Builder::new()
        .name("startup-log".into())
        .spawn(move || {
            let Ok(dir) = loppi_protocol::data_dir() else {
                return;
            };
            let dir = dir.join("logs");
            if fs::create_dir_all(&dir).is_err()
                || !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir())
            {
                return;
            }
            let path = dir.join("startup.jsonl");
            let boot = Uuid::new_v4();
            let mut update = previous_update(&path, now());
            for s in receiver {
                match s.phase {
                    "update_requested" => update = Some(Uuid::new_v4()),
                    "shutdown_requested" => update = None,
                    _ => {}
                }
                let row = Record {
                    boot,
                    update,
                    version: env!("CARGO_PKG_VERSION").into(),
                    phase: s.phase.into(),
                    at: s.at,
                    elapsed_ms: s.elapsed_ms,
                    web_ms: s.web_ms,
                    request: s.request,
                };
                let _ = append(&path, &row);
                if s.phase == "update_failed" {
                    update = None
                }
            }
        });
    mark("gui_start");
}

// Correlate successive attempts only as a diagnostic hint. Never use a file
// from a previous run to select a version, change behavior or activate capture.
fn previous_update(path: &Path, at: u64) -> Option<Uuid> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(NOFOLLOW)
        .open(path)
        .ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT + 1024 {
        return None;
    }
    let mut bytes = Vec::new();
    f.take(LIMIT + 1024).read_to_end(&mut bytes).ok()?;
    for line in bytes.rsplit(|b| *b == b'\n').filter(|b| !b.is_empty()) {
        let row: Record = serde_json::from_slice(line).ok()?;
        if at.checked_sub(row.at)? > 300_000 {
            return None;
        }
        match row.phase.as_str() {
            "install_begin" | "restart" => return row.update,
            "gui_start" | "update_failed" | "update_requested" => return None,
            _ => {}
        }
    }
    None
}

fn append(path: &Path, row: &Record) -> io::Result<()> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if !meta.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        if meta.len() >= LIMIT {
            let previous = path.with_extension("1.jsonl");
            let _ = fs::remove_file(&previous);
            fs::rename(path, previous)?;
        }
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(NOFOLLOW)
        .open(path)?;
    let mut bytes = serde_json::to_vec(row)?;
    bytes.push(b'\n');
    file.write_all(&bytes)
}

fn sample(phase: &'static str, web_ms: Option<u64>, request: Option<Uuid>, startup_only: bool) {
    if let Some(trace) = TRACE.get() {
        let elapsed_ms = trace.start.elapsed().as_millis() as u64;
        if startup_only && elapsed_ms > FIRST_MINUTE {
            return;
        }
        let _ = trace.sender.try_send(Sample {
            phase,
            at: now(),
            elapsed_ms,
            web_ms,
            request,
        });
    }
}
pub fn mark(phase: &'static str) {
    sample(phase, None, None, false)
}
pub fn activation(id: Uuid, ok: bool) {
    sample(
        if ok {
            "activation_reply"
        } else {
            "activation_error"
        },
        None,
        Some(id),
        true,
    )
}

fn web_phase(name: &str) -> Option<&'static str> {
    [
        "shell",
        "timeline_request",
        "timeline_error",
        "timeline_retry",
        "timeline_stale",
        "timeline_ready",
        "timeline_recovered",
        "visible",
        "hidden",
        "focus",
        "blur",
    ]
    .into_iter()
    .find(|p| *p == name)
}

#[tauri::command]
pub fn startup_trace(window: tauri::WebviewWindow, phase: String, elapsed_ms: u64) {
    if window.label() == "main"
        && elapsed_ms <= FIRST_MINUTE
        && let Some(name) = web_phase(&phase)
    {
        sample(name, Some(elapsed_ms), None, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_renderer_content_or_stale_update_identity() {
        assert!(web_phase("text from user").is_none());
        assert_eq!(web_phase("timeline_ready"), Some("timeline_ready"));
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("startup.jsonl");
        let mut row = Record {
            boot: Uuid::new_v4(),
            update: Some(Uuid::new_v4()),
            version: "1".into(),
            phase: "install_begin".into(),
            at: 100,
            elapsed_ms: 50,
            web_ms: None,
            request: None,
        };
        append(&p, &row).unwrap();
        assert_eq!(previous_update(&p, 101), row.update);
        assert!(previous_update(&p, 99).is_none());
        assert!(previous_update(&p, 300_101).is_none());
        row.phase = "update_failed".into();
        append(&p, &row).unwrap();
        assert!(previous_update(&p, 101).is_none());
        fs::write(&p, vec![0; LIMIT as usize]).unwrap();
        append(&p, &row).unwrap();
        assert!(p.with_extension("1.jsonl").is_file());
        assert!(fs::metadata(p).unwrap().len() < 1024);
    }
}
