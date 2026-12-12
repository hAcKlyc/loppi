use loppi_protocol::platform::OpenOptions;
use loppi_protocol::{ClientKind, LogContext, LogEvent, LogLevel, LogRecord};
#[cfg(test)]
use loppi_protocol::{LogFilter, LogWindow};
use std::fs::{self, File};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub(crate) use loppi_protocol::log_files::valid_event;
use loppi_protocol::log_files::{ARCHIVES, LOG_BYTES, log_path};

pub struct UniLogs {
    directory: PathBuf,
    file: Option<File>,
    run_id: Uuid,
    started: Instant,
    vad_counts: [u64; 3],
    summary_since: Instant,
}

impl UniLogs {
    pub fn open(data_directory: &Path, run_id: Uuid) -> Result<Self, String> {
        let directory = data_directory.join("logs");
        fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        loppi_protocol::platform::set_mode(&directory, 0o700).map_err(|error| error.to_string())?;
        let file = Self::open_file(&directory)?;
        Ok(Self {
            directory,
            file: Some(file),
            run_id,
            started: Instant::now(),
            vad_counts: [0; 3],
            summary_since: Instant::now(),
        })
    }

    fn open_file(directory: &Path) -> Result<File, String> {
        let path = log_path(directory, 0);
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .custom_flags(loppi_protocol::platform::NOFOLLOW)
            .open(&path)
            .map_err(|error| error.to_string())?;
        if !file
            .metadata()
            .map_err(|error| error.to_string())?
            .file_type()
            .is_file()
        {
            return Err("diagnostic log path is not a regular file".to_owned());
        }
        loppi_protocol::platform::set_mode(&path, 0o600).map_err(|error| error.to_string())?;
        Ok(file)
    }

    pub fn emit(&mut self, client: ClientKind, request_id: Uuid, event: LogEvent) -> bool {
        if !valid_event(&event) {
            return false;
        }
        if self.summary_since.elapsed().as_secs() >= 60 {
            self.flush_summary();
        }
        if event.component == "speech"
            && event.event == "vad_complete"
            && matches!(event.level, LogLevel::Info)
        {
            let index = match event.context.as_ref().and_then(|c| c.source) {
                Some(loppi_protocol::AudioSource::Microphone) => 0,
                Some(loppi_protocol::AudioSource::System) => 1,
                None => 2,
            };
            self.vad_counts[index] += 1;
            return true;
        }
        self.try_emit(client, request_id, event).is_ok()
    }

    pub fn flush_summary(&mut self) -> bool {
        let counts = std::mem::take(&mut self.vad_counts);
        for (index, count) in counts.into_iter().enumerate().filter(|(_, n)| *n > 0) {
            let mut event = LogEvent::simple("speech", LogLevel::Info, "vad_completed_summary");
            event.duration_ms = Some(self.summary_since.elapsed().as_millis() as u64);
            event.context = Some(LogContext {
                count: Some(count),
                source: [
                    Some(loppi_protocol::AudioSource::Microphone),
                    Some(loppi_protocol::AudioSource::System),
                    None,
                ][index],
                ..Default::default()
            });
            if self
                .try_emit(ClientKind::Core, Uuid::new_v4(), event)
                .is_err()
            {
                self.vad_counts[index] = count;
            }
        }
        self.summary_since = Instant::now();
        self.vad_counts == [0; 3]
    }

    fn try_emit(
        &mut self,
        client: ClientKind,
        request_id: Uuid,
        event: LogEvent,
    ) -> Result<(), String> {
        let record = LogRecord {
            timestamp_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|error| error.to_string())?
                .as_millis() as u64,
            run_id: self.run_id,
            elapsed_ms: self.started.elapsed().as_millis() as u64,
            client,
            request_id,
            event,
        };
        let mut encoded = serde_json::to_vec(&record).map_err(|error| error.to_string())?;
        encoded.push(b'\n');
        if self.file.is_none() {
            self.file = Some(Self::open_file(&self.directory)?);
        }
        if self
            .file
            .as_ref()
            .unwrap()
            .metadata()
            .map_err(|e| e.to_string())?
            .len()
            + encoded.len() as u64
            > LOG_BYTES
        {
            self.rotate()?;
        }
        let result = self.file.as_mut().unwrap().write_all(&encoded);
        if result.is_err() {
            self.file = None;
        }
        result.map_err(|error| error.to_string())
    }

    fn rotate(&mut self) -> Result<(), String> {
        for archive in (1..=ARCHIVES).rev() {
            let previous = log_path(&self.directory, archive - 1);
            let next = log_path(&self.directory, archive);
            if previous.exists() {
                loppi_protocol::platform::rename(previous, next)
                    .map_err(|error| error.to_string())?;
            }
        }
        // The old handle now denotes an archive, even if opening the new
        // active file fails. A retry must reopen, not rotate the archive.
        self.file = None;
        self.file = Some(Self::open_file(&self.directory)?);
        Ok(())
    }

    #[cfg(test)]
    pub fn read(&self, filter: &LogFilter) -> Result<Vec<LogRecord>, String> {
        Ok(self.window(filter)?.entries)
    }

    #[cfg(test)]
    pub fn window(&self, filter: &LogFilter) -> Result<LogWindow, String> {
        loppi_protocol::log_files::read_window(self.directory.parent().unwrap(), filter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loppi_protocol::LogLevel;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn rotation_keeps_a_fixed_budget_and_skips_bad_archives() {
        let root = tempfile::tempdir().unwrap();
        let mut logs = UniLogs::open(root.path(), Uuid::new_v4()).unwrap();
        for _ in 0..ARCHIVES + 2 {
            // The log writer only has append rights on Windows. Size the
            // fixture through a separate handle that can change the file length.
            OpenOptions::new()
                .write(true)
                .open(log_path(&logs.directory, 0))
                .unwrap()
                .set_len(LOG_BYTES)
                .unwrap();
            assert!(logs.emit(
                ClientKind::Core,
                Uuid::new_v4(),
                LogEvent::simple("core", LogLevel::Info, "recovered")
            ));
        }
        let files = fs::read_dir(&logs.directory)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(files.len(), ARCHIVES + 1);
        assert!(
            files
                .iter()
                .all(|item| item.metadata().unwrap().len() <= LOG_BYTES)
        );
        fs::write(log_path(&logs.directory, ARCHIVES), [0xffu8, b'\n']).unwrap();
        let window = logs.window(&LogFilter::default()).unwrap();
        assert!(!window.entries.is_empty());
        assert!(window.malformed_lines > 0);
    }

    #[test]
    fn log_filter_and_validation_exclude_free_text() {
        let directory = tempfile::tempdir().unwrap();
        let mut logs = UniLogs::open(directory.path(), Uuid::new_v4()).unwrap();
        let id = Uuid::new_v4();
        logs.emit(
            ClientKind::Cli,
            id,
            LogEvent::simple("ipc", LogLevel::Info, "request"),
        );
        logs.emit(
            ClientKind::Gui,
            id,
            LogEvent::simple("ipc", LogLevel::Error, "private transcript"),
        );
        let filter = LogFilter {
            component: Some("ipc".to_owned()),
            level: Some(LogLevel::Info),
            correlation_id: None,
            limit: Some(10),
            ..Default::default()
        };
        let found = logs.read(&filter).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].event.event, "request");
    }

    #[test]
    fn correlation_connects_gui_and_core_without_personal_content() {
        let directory = tempfile::tempdir().unwrap();
        let mut logs = UniLogs::open(directory.path(), Uuid::new_v4()).unwrap();
        let id = Uuid::new_v4();
        let mut gui = LogEvent::simple("gui", LogLevel::Info, "opened");
        gui.correlation_id = Some(id);
        logs.emit(ClientKind::Gui, id, gui);
        let mut core = LogEvent::simple("ipc", LogLevel::Info, "client_event_received");
        core.correlation_id = Some(id);
        logs.emit(ClientKind::Core, id, core);
        let entries = logs
            .read(&LogFilter {
                correlation_id: Some(id),
                ..LogFilter::default()
            })
            .unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].request_id, entries[1].request_id);
        let bytes = fs::read(directory.path().join("logs/loppi.jsonl")).unwrap();
        assert!(!String::from_utf8(bytes).unwrap().contains("null"));
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(directory.path().join("logs/loppi.jsonl"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    #[test]
    fn summaries_do_not_hide_failures_and_filters_report_truncation() {
        let directory = tempfile::tempdir().unwrap();
        let mut logs = UniLogs::open(directory.path(), Uuid::new_v4()).unwrap();
        let job = Uuid::new_v4();
        for _ in 0..700 {
            logs.emit(
                ClientKind::Core,
                job,
                LogEvent::simple("speech", LogLevel::Info, "vad_complete"),
            );
        }
        for _ in 0..3 {
            let mut failed = LogEvent::simple("speech", LogLevel::Warn, "vad_failed");
            failed.job_id = Some(job);
            failed.error_code = Some("local_analysis_publish_invalid_region".into());
            logs.emit(ClientKind::Core, job, failed);
        }
        logs.flush_summary();
        let window = logs
            .window(&LogFilter {
                limit: Some(500),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(window.entries.len(), 4);
        assert_eq!(
            window.entries[3].event.context.as_ref().unwrap().count,
            Some(700)
        );
        assert_eq!(window.failure_counts.values().sum::<usize>(), 3);
        let window = logs
            .window(&LogFilter {
                job_id: Some(job),
                limit: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert!(window.truncated);
        assert_eq!(window.matched, 3);
        assert_eq!(window.entries.len(), 1);
        assert_eq!(window.failure_counts.values().sum::<usize>(), 3);
        let time = window.entries[0].timestamp_ms;
        let window = logs
            .window(&LogFilter {
                to_ms: Some(time),
                ..Default::default()
            })
            .unwrap();
        assert!(window.entries.iter().all(|r| r.timestamp_ms < time));
        let window = logs
            .window(&LogFilter {
                event_id: Some(Uuid::new_v4()),
                related_job_ids: Some(vec![job]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(window.matched, 3);
    }

    #[test]
    fn old_logs_parse_but_private_or_malformed_lines_are_not_exported() {
        let directory = tempfile::tempdir().unwrap();
        let logs = UniLogs::open(directory.path(), Uuid::new_v4()).unwrap();
        let id = Uuid::new_v4();
        let good = serde_json::json!({"timestamp_ms":42,"run_id":id,"elapsed_ms":0,"client":"core","request_id":id,"component":"speech","level":"warn","event":"coarse_failed","error_code":"failed"});
        let mut private = good.clone();
        private["error_code"] = serde_json::json!("/private/secret");
        fs::write(
            directory.path().join("logs/loppi.jsonl"),
            format!("{good}\n{private}\ninvalid\n"),
        )
        .unwrap();
        let window = logs.window(&LogFilter::default()).unwrap();
        assert_eq!(window.matched, 1);
        assert_eq!(window.malformed_lines, 2);
        assert_eq!(window.retained_from_ms, Some(42));
        assert!(!serde_json::to_string(&window).unwrap().contains("private"));
    }
}
