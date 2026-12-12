use crate::platform::OpenOptions;
use crate::{LogEvent, LogFilter, LogLevel, LogRecord, LogWindow};
use std::io::{BufRead, BufReader, Read};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

pub const LOG_BYTES: u64 = 4 * 1024 * 1024;
pub const ARCHIVES: usize = 4;

pub fn log_path(directory: &Path, archive: usize) -> PathBuf {
    if archive == 0 {
        directory.join("loppi.jsonl")
    } else {
        directory.join(format!("loppi.{archive:02}.jsonl"))
    }
}

/// Read the files present at observation time. A concurrent rotation or a
/// damaged archive must never prevent the remaining files from being queried.
pub fn read_window(data_directory: &Path, filter: &LogFilter) -> Result<LogWindow, String> {
    let directory = data_directory.join("logs");
    let archive_stamps = || {
        (1..=ARCHIVES)
            .map(|archive| {
                std::fs::symlink_metadata(log_path(&directory, archive))
                    .ok()
                    .map(|metadata| {
                        (
                            metadata.len(),
                            metadata.created().ok(),
                            metadata.modified().ok(),
                        )
                    })
            })
            .collect::<Vec<_>>()
    };
    let before = archive_stamps();
    let mut window = LogWindow::default();
    let mut found = false;
    for archive in (0..=ARCHIVES).rev() {
        match read_matching(&log_path(&directory, archive), filter, &mut window) {
            Ok(present) => found |= present,
            Err(_) => window.unavailable_files += 1,
        }
    }
    if !found {
        return Err("no readable loppi logs in the local data directory".to_owned());
    }
    window.rotation_observed = before != archive_stamps();
    window.truncated = window.rotation_observed || window.matched > window.entries.len();
    Ok(window)
}

fn read_matching(path: &Path, filter: &LogFilter, window: &mut LogWindow) -> Result<bool, String> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(crate::platform::NOFOLLOW)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.to_string()),
    };
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.file_type().is_file() || metadata.len() > LOG_BYTES {
        return Err("diagnostic log archive is not a bounded regular file".into());
    }
    let mut buffer = BufReader::new(file.take(metadata.len()));
    let mut line = Vec::new();
    while buffer
        .read_until(b'\n', &mut line)
        .map_err(|e| e.to_string())?
        != 0
    {
        let parsed = serde_json::from_slice::<LogRecord>(&line);
        line.clear();
        let record = match parsed {
            Ok(record) if valid_event(&record.event) => record,
            _ => {
                window.malformed_lines += 1;
                continue;
            }
        };
        window.retained_from_ms = Some(
            window
                .retained_from_ms
                .map_or(record.timestamp_ms, |t| t.min(record.timestamp_ms)),
        );
        window.retained_to_ms = Some(
            window
                .retained_to_ms
                .map_or(record.timestamp_ms, |t| t.max(record.timestamp_ms)),
        );
        if filter
            .component
            .as_ref()
            .is_some_and(|v| *v != record.event.component)
            || filter.level.is_some_and(|v| v != record.event.level)
            || filter
                .correlation_id
                .is_some_and(|v| record.event.correlation_id != Some(v))
            || filter
                .job_id
                .is_some_and(|v| record.event.job_id != Some(v))
            || filter.event_id.is_some_and(|v| {
                record.event.event_id != Some(v)
                    && !filter
                        .related_job_ids
                        .as_ref()
                        .is_some_and(|ids| record.event.job_id.is_some_and(|j| ids.contains(&j)))
            })
            || filter
                .capture_span_id
                .is_some_and(|v| record.event.capture_span_id != Some(v))
            || filter.from_ms.is_some_and(|v| record.timestamp_ms < v)
            || filter.to_ms.is_some_and(|v| record.timestamp_ms >= v)
        {
            continue;
        }
        window.matched += 1;
        if matches!(record.event.level, LogLevel::Warn | LogLevel::Error) {
            let key = format!(
                "{}.{}.{}",
                record.event.component,
                record.event.event,
                record.event.error_code.as_deref().unwrap_or("none")
            );
            if window.failure_counts.contains_key(&key) || window.failure_counts.len() < 128 {
                *window.failure_counts.entry(key).or_default() += 1;
            } else {
                window.failure_groups_truncated = true;
            }
        }
        let limit = filter.limit.unwrap_or(100).min(500);
        if limit > 0 {
            window.entries.push(record);
            if window.entries.len() > limit {
                window.entries.remove(0);
            }
        }
    }
    Ok(true)
}

pub fn valid_event(event: &LogEvent) -> bool {
    fn token(value: &str) -> bool {
        !value.is_empty()
            && value.len() <= 80
            && value.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'.' || byte == b'_'
            })
    }
    token(&event.component)
        && token(&event.event)
        && event.error_code.as_deref().is_none_or(token)
        && event.context.as_ref().is_none_or(|c| {
            c.command.as_deref().is_none_or(token) && c.cause.as_deref().is_none_or(token)
        })
        && event.build.as_ref().is_none_or(|b| {
            matches!(b.component.as_str(), "core" | "cli" | "gui" | "worker")
                && b.git_sha.len() <= 64
                && b.git_sha.bytes().all(|c| c.is_ascii_alphanumeric())
                && b.version.len() <= 32
                && b.version.bytes().all(|c| c.is_ascii_digit() || c == b'.')
        })
}
