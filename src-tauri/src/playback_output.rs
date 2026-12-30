//! GUI audio renderer; Core owns media and capture/exclusion facts.
use serde::{Deserialize, Serialize};
#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Open,
    Resume {
        context: u64,
        epoch: u64,
    },
    Suspend {
        context: u64,
        epoch: u64,
    },
    Close {
        context: u64,
        epoch: u64,
    },
    Load {
        context: u64,
        epoch: u64,
        wav: String,
    },
    Schedule {
        context: u64,
        epoch: u64,
        buffer: u64,
        when: f64,
    },
    Remove {
        context: u64,
        epoch: u64,
        buffer: u64,
    },
}

impl Command {
    fn is_cleanup(&self) -> bool {
        matches!(
            self,
            Self::Remove { .. } | Self::Suspend { .. } | Self::Close { .. }
        )
    }
}

#[cfg(test)]
#[test]
fn lifecycle_barrier_allows_only_teardown() {
    for (kind, cleanup) in [
        ("open", false),
        ("resume", false),
        ("schedule", false),
        ("load", false),
        ("remove", true),
        ("close", true),
        ("suspend", true),
    ] {
        let mut value = serde_json::json!({"type":kind});
        if kind != "open" {
            value["context"] = 1.into();
            value["epoch"] = 1.into();
        }
        if matches!(kind, "schedule" | "remove") {
            value["buffer"] = 1.into();
        }
        if kind == "schedule" {
            value["when"] = 0.into();
        }
        if kind == "load" {
            value["wav"] = "".into();
        }
        let command: Command = serde_json::from_value(value).unwrap();
        assert_eq!(command.is_cleanup(), cleanup);
    }
}

#[cfg(target_os = "macos")]
#[path = "playback_macos.rs"]
mod backend;
#[cfg(windows)]
#[path = "playback_windows.rs"]
mod backend;
pub use backend::shutdown;

// Called from a blocking worker during exit or update, never while holding a Core lease.
// The native Mac backend deliberately ignores shutdown off the main thread.
pub fn stop_for_transition(app: &tauri::AppHandle) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let host = app.clone();
        app.run_on_main_thread(move || {
            if !crate::lifecycle::playback_allowed(&host) {
                shutdown();
                let _ = tx.send(());
            }
        })
        .map_err(|_| "无法停止回放，请重试")?;
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .map_err(|_| "停止回放超时，请重试")?;
    }
    #[cfg(windows)]
    {
        let _ = app;
        shutdown();
    }
    Ok(())
}
#[tauri::command]
pub async fn playback_output(
    app: tauri::AppHandle,
    command: Command,
) -> Result<serde_json::Value, String> {
    backend::playback_output(app, command).await
}
