use loppi_protocol::{CleanupMode, CleanupPreview, EventSources, Response};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

mod review;

const PREVIEW_TTL_MS: i64 = 3_600_000;

pub fn init(db: &Connection) -> Result<(), String> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS cleanup_previews (
      token TEXT PRIMARY KEY,from_ms INTEGER NOT NULL,to_ms INTEGER NOT NULL,
      source_mask INTEGER NOT NULL,mode TEXT NOT NULL,signature TEXT NOT NULL,
      created_ms INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS cleanup_jobs (
      token TEXT PRIMARY KEY,accepted_ms INTEGER NOT NULL,result_json TEXT
    );
    CREATE INDEX IF NOT EXISTS cleanup_jobs_pending ON cleanup_jobs(accepted_ms,token) WHERE result_json IS NULL;
    CREATE TABLE IF NOT EXISTS clear_ranges (
      id TEXT PRIMARY KEY,from_ms INTEGER NOT NULL,to_ms INTEGER NOT NULL,
      source_mask INTEGER NOT NULL,mode TEXT NOT NULL,
      committed_ms INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS clear_ranges_time ON clear_ranges(from_ms,to_ms);
    CREATE TABLE IF NOT EXISTS media_deletion_jobs (
      media_path TEXT PRIMARY KEY,created_ms INTEGER NOT NULL,
      completed_ms INTEGER,error_code TEXT
    );
    CREATE INDEX IF NOT EXISTS media_deletion_pending ON media_deletion_jobs(media_path)
      WHERE completed_ms IS NULL;",
    )
    .map_err(|error| error.to_string())?;
    crate::storage::migrate(
        db,
        "audio_recycle_physical_bytes_v1",
        "ALTER TABLE media_deletion_jobs ADD COLUMN recycle_bytes INTEGER NOT NULL DEFAULT 0;
         CREATE INDEX recycle_unlinks_pending ON media_deletion_jobs(created_ms)
           WHERE completed_ms IS NULL AND recycle_bytes>0;
         CREATE VIEW audio_capacity_usage AS
           SELECT audio_bytes+orphan_bytes+pending.bytes AS used_bytes,
                  pending.bytes AS pending_recycle_bytes, pending.failed_since_ms
             FROM storage_usage
             CROSS JOIN (SELECT coalesce(sum(recycle_bytes),0) AS bytes,
               min(CASE WHEN error_code IS NOT NULL THEN created_ms END) AS failed_since_ms
               FROM media_deletion_jobs WHERE completed_ms IS NULL AND recycle_bytes>0) pending
             WHERE storage_usage.id=1;",
    )
}

fn source_mask(sources: EventSources) -> i64 {
    match sources {
        EventSources::Microphone => 1,
        EventSources::System => 2,
        EventSources::Both => 3,
    }
}
fn mode_name(mode: CleanupMode) -> &'static str {
    match mode {
        CleanupMode::RawAudio => "raw_audio",
        CleanupMode::AllData => "all_data",
    }
}
fn parse_mode(value: &str) -> Result<CleanupMode, String> {
    match value {
        "raw_audio" => Ok(CleanupMode::RawAudio),
        "all_data" => Ok(CleanupMode::AllData),
        _ => Err("cleanup preview mode invalid".to_owned()),
    }
}

fn validate(start: i64, end: i64) -> Result<(), String> {
    if start < 0 || end <= start {
        Err("cleanup range invalid".to_owned())
    } else {
        Ok(())
    }
}

fn count(db: &Connection, sql: &str, start: i64, end: i64, mask: i64) -> Result<i64, String> {
    db.query_row(sql, params![start, end, mask], |r| r.get(0))
        .map_err(|error| error.to_string())
}

fn selection_signature(db: &Connection, start: i64, end: i64, mask: i64) -> Result<String, String> {
    // Preserve the exact signed rows (including already cleared blocks).
    // A short block overlapping the range must start near it. The disjoint
    // long-interval branch also covers arbitrarily long legacy recordings.
    let mut hasher = Sha256::new();
    for (tag, sql) in [
        (
            "audio",
            "SELECT id||'|'||coalesce(media_path,'')||'|'||bytes||'|'||
          retention_decision||'|'||analysis_state FROM audio_blocks
          WHERE rowid IN (
              SELECT rowid FROM audio_blocks INDEXED BY audio_blocks_started
                WHERE started_ms>=?1-60000 AND started_ms<?2 AND ended_ms>?1
              UNION ALL
              SELECT rowid FROM audio_blocks INDEXED BY recycle_long_audio
                WHERE ended_ms-started_ms>60000 AND ended_ms>?1 AND started_ms<?1-60000
          ) AND
          ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0)) ORDER BY id",
        ),
        (
            "coarse",
            "SELECT id||'|'||text FROM coarse_segments
          WHERE rowid IN (
              SELECT rowid FROM coarse_segments INDEXED BY coarse_segments_time
                WHERE started_ms>=?1-3600000 AND started_ms<?2 AND ended_ms>?1
              UNION ALL
              SELECT rowid FROM coarse_segments INDEXED BY coarse_segments_calendar_long
                WHERE ended_ms-started_ms>3600000 AND ended_ms>?1 AND started_ms<?1-3600000
          ) AND
          ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0)) ORDER BY id",
        ),
        (
            "precise",
            "SELECT id||'|'||text FROM precise_segments
          WHERE rowid IN (
              SELECT rowid FROM precise_segments INDEXED BY precise_segments_time
                WHERE started_ms>=?1-3600000 AND started_ms<?2 AND ended_ms>?1
              UNION ALL
              SELECT rowid FROM precise_segments INDEXED BY precise_detail_long
                WHERE ended_ms-started_ms>3600000 AND ended_ms>?1 AND started_ms<?1-3600000
          ) AND
          ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0)) ORDER BY id",
        ),
        (
            "correction",
            "SELECT id||'|'||text||'|'||state||'|'||revision FROM text_corrections
          WHERE started_ms<?2 AND ended_ms>?1 AND
          ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0)) ORDER BY id",
        ),
        (
            "voice",
            "SELECT id||'|'||person_id||'|'||coalesce(revoked_ms,0) FROM voice_samples
          WHERE started_ms<?2 AND ended_ms>?1 AND
          ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0)) ORDER BY id",
        ),
        (
            "enrollment",
            "SELECT id||'|'||state||'|'||updated_ms FROM voice_enrollments
          WHERE started_ms<?2 AND ended_ms>?1 AND
          ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0)) ORDER BY id",
        ),
        (
            "observation",
            "SELECT segment_id||'|'||state||'|'||updated_ms FROM voice_observations
          WHERE started_ms<?2 AND ended_ms>?1 AND
          ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0)) ORDER BY segment_id",
        ),
        (
            "binding",
            "SELECT id||'|'||person_id||'|'||state||'|'||updated_ms FROM speaker_bindings
          WHERE started_ms<?2 AND ended_ms>?1 AND
          ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0)) ORDER BY id",
        ),
        (
            "local_speaker",
            "SELECT a.segment_id||'|'||a.group_id||'|'||a.updated_ms
             FROM local_speaker_assignments a JOIN precise_segments p ON p.id=a.segment_id
             WHERE p.rowid IN (
              SELECT rowid FROM precise_segments INDEXED BY precise_segments_time
                WHERE started_ms>=?1-3600000 AND started_ms<?2 AND ended_ms>?1
              UNION ALL
              SELECT rowid FROM precise_segments INDEXED BY precise_detail_long
                WHERE ended_ms-started_ms>3600000 AND ended_ms>?1 AND started_ms<?1-3600000
          ) AND
             ((p.source='microphone' AND ?3&1!=0) OR (p.source='system' AND ?3&2!=0)) ORDER BY a.segment_id",
        ),
        (
            "event",
            "SELECT id||'|'||title||'|'||revision||'|'||coalesce(deleted_ms,0)
          FROM named_events WHERE started_ms<?2 AND ended_ms>?1 AND source_mask&?3!=0 ORDER BY id",
        ),
        (
            "task",
            "SELECT id||'|'||state||'|'||updated_ms FROM cloud_tasks
          WHERE started_ms<?2 AND ended_ms>?1 AND
          (source IS NULL OR (source='microphone' AND ?3&1!=0)
          OR (source='system' AND ?3&2!=0)) ORDER BY id",
        ),
        (
            "range",
            "SELECT id||'|'||revision||'|'||source_mask FROM manual_ranges
          WHERE started_ms<?2 AND ended_ms>?1 AND source_mask&?3!=0 ORDER BY id",
        ),
        (
            "moment",
            "SELECT id||'|'||kind||'|'||coalesce(text,'')||'|'||coalesce(media_path,'')||'|'||coalesce(ocr_text,'')
          FROM moments WHERE anchor_ms>=?1 AND anchor_ms<?2 AND ?3>=0 ORDER BY id",
        ),
		(
			"gap",
			"SELECT id||'|'||source||'|'||started_ms||'|'||coalesce(ended_ms,-1)||'|'||reason
			 FROM media_gaps WHERE started_ms<?2 AND coalesce(ended_ms,9223372036854775807)>?1
			 AND ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0)) ORDER BY id",
		),
    ] {
        let mut stmt = db.prepare(sql).map_err(|error| error.to_string())?;
        let rows = stmt
            .query_map(params![start, end, mask], |r| r.get::<_, String>(0))
            .map_err(|error| error.to_string())?;
        for row in rows {
            hasher.update(tag.as_bytes());
            hasher.update([0]);
            hasher.update(row.map_err(|error| error.to_string())?.as_bytes());
            hasher.update([0]);
        }
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn preview(
    db: &Connection,
    start: i64,
    end: i64,
    sources: EventSources,
    mode: CleanupMode,
    now: i64,
) -> Result<CleanupPreview, String> {
    preview_for(db, start, end, sources, mode, now, false)
}

pub fn desktop_preview(
    db: &Connection,
    start: i64,
    end: i64,
    sources: EventSources,
    mode: CleanupMode,
    now: i64,
) -> Result<CleanupPreview, String> {
    preview_for(db, start, end, sources, mode, now, true)
}

fn preview_for(
    db: &Connection,
    start: i64,
    end: i64,
    sources: EventSources,
    mode: CleanupMode,
    now: i64,
    desktop: bool,
) -> Result<CleanupPreview, String> {
    validate(start, end)?;
    let mask = source_mask(sources);
    let audio_blocks = count(
        db,
        "SELECT count(*) FROM audio_blocks WHERE media_path IS NOT NULL
      AND started_ms<?2 AND ended_ms>?1 AND
      ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0))",
        start,
        end,
        mask,
    )? as u64;
    let audio_bytes = count(
        db,
        "SELECT coalesce(sum(bytes),0) FROM audio_blocks WHERE media_path IS NOT NULL
      AND started_ms<?2 AND ended_ms>?1 AND
      ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0))",
        start,
        end,
        mask,
    )? as u64;
    let coarse_segments = count(
        db,
        "SELECT count(*) FROM coarse_segments
      WHERE started_ms<?2 AND ended_ms>?1 AND
      ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0))",
        start,
        end,
        mask,
    )? as u64;
    let precise_segments = count(
        db,
        "SELECT count(*) FROM precise_segments
      WHERE started_ms<?2 AND ended_ms>?1 AND
      ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0))",
        start,
        end,
        mask,
    )? as u64;
    let voice_samples = count(
        db,
        "SELECT count(*) FROM voice_samples WHERE revoked_ms IS NULL
      AND started_ms<?2 AND ended_ms>?1 AND
      ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0))",
        start,
        end,
        mask,
    )? as u64;
    let asr_tasks_awaiting_upload = count(
        db,
        "SELECT count(*) FROM cloud_tasks WHERE provider='asr' AND submit_attempts=0
         AND state IN ('pending','processing','failed') AND started_ms<?2 AND ended_ms>?1
         AND (source IS NULL OR (source='microphone' AND ?3&1!=0)
         OR (source='system' AND ?3&2!=0))",
        start,
        end,
        mask,
    )? as u64;
    let voice_extractions_awaiting_audio = count(
        db,
        "SELECT count(*) FROM (SELECT source,started_ms,ended_ms,state FROM voice_observations UNION ALL SELECT source,started_ms,ended_ms,state FROM voice_enrollments WHERE vector IS NULL) WHERE state IN ('pending','processing')
         AND started_ms<?2 AND ended_ms>?1 AND
         ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0))",
        start,
        end,
        mask,
    )? as u64;
    let event_mask = if mode == CleanupMode::AllData {
        3
    } else {
        mask
    };
    let affected_event_count = count(
        db,
        "SELECT count(*) FROM named_events WHERE deleted_ms IS NULL
      AND started_ms<?2 AND ended_ms>?1 AND source_mask&?3!=0",
        start,
        end,
        event_mask,
    )? as u64;
    let affected_events = {
        let mut stmt = db
            .prepare(
                "SELECT id FROM named_events WHERE deleted_ms IS NULL
          AND started_ms<?2 AND ended_ms>?1 AND source_mask&?3!=0
          ORDER BY started_ms LIMIT 100",
            )
            .map_err(|error| error.to_string())?;
        stmt.query_map(params![start, end, event_mask], |r| r.get::<_, String>(0))
            .map_err(|error| error.to_string())?
            .map(|row| {
                Uuid::parse_str(&row.map_err(|error| error.to_string())?)
                    .map_err(|error| error.to_string())
            })
            .collect::<Result<Vec<_>, _>>()?
    };
    let moment_count: u64 = db
        .query_row(
            "SELECT count(*) FROM moments WHERE anchor_ms>=?1 AND anchor_ms<?2",
            params![start, end],
            |row| row.get::<_, i64>(0),
        )
        .map_err(|error| error.to_string())? as u64;
    let screenshot_count: u64 = db.query_row(
        "SELECT count(*) FROM moments WHERE kind='screenshot' AND anchor_ms>=?1 AND anchor_ms<?2",
        params![start, end], |row| row.get::<_, i64>(0),
    ).map_err(|error| error.to_string())? as u64;
    let partial = count(
        db,
        "SELECT count(*) FROM (
      SELECT source,started_ms,ended_ms FROM coarse_segments UNION ALL
      SELECT source,started_ms,ended_ms FROM precise_segments)
      WHERE ((started_ms<?1 AND ended_ms>?1) OR (started_ms<?2 AND ended_ms>?2))
      AND ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0))",
        start,
        end,
        mask,
    )? > 0;
    let token = Uuid::new_v4();
    let mut signature = selection_signature(db, start, end, mask)?;
    let impact = if desktop {
        let (mut review, extra) = review::read(db, start, end, mask, mode, now)?;
        signature = format!("gui1:{signature}:{extra}");
        review.has_content |= audio_blocks + asr_tasks_awaiting_upload
            + voice_extractions_awaiting_audio > 0
            || (mode == CleanupMode::AllData
                && coarse_segments + precise_segments + voice_samples + moment_count > 0);
        Some(Box::new(review))
    } else {
        None
    };
    db.execute(
        "DELETE FROM cleanup_previews WHERE created_ms<?1
          AND NOT EXISTS(SELECT 1 FROM cleanup_jobs j WHERE j.token=cleanup_previews.token)",
        params![now - PREVIEW_TTL_MS],
    )
    .map_err(|error| error.to_string())?;
    db.execute(
        "INSERT INTO cleanup_previews VALUES (?1,?2,?3,?4,?5,?6,?7)",
        params![
            token.to_string(),
            start,
            end,
            mask,
            mode_name(mode),
            signature,
            now
        ],
    )
    .map_err(|error| error.to_string())?;
    Ok(CleanupPreview {
        token,
        mode,
        from_ms: start,
        to_ms: end,
        sources,
        audio_blocks,
        audio_bytes,
        coarse_segments,
        precise_segments,
        voice_samples,
        asr_tasks_awaiting_upload,
        voice_extractions_awaiting_audio,
        affected_event_count,
        affected_events,
        moment_count: if mode == CleanupMode::AllData {
            moment_count
        } else {
            0
        },
        screenshot_count: if mode == CleanupMode::AllData {
            screenshot_count
        } else {
            0
        },
        overlap_may_remove_whole_sentences: mode == CleanupMode::AllData && partial,
        voice_features_retained: mode == CleanupMode::RawAudio,
        impact,
    })
}

#[derive(Clone)]
pub struct PreviewScope {
    pub token: Uuid,
    pub start: i64,
    pub end: i64,
    pub mask: i64,
    pub mode: CleanupMode,
    pub signature: String,
}

/// A range is eligible only when the *whole* retained block is safe to
/// evict. Keep prospective ASR input until the candidate and the workflow
/// have made their decisions, even when there is no cloud task row yet.
pub(crate) type Recyclable = (String, PreviewScope, i64);

pub(crate) fn recyclable_by_id(
    db: &Connection,
    now: i64,
    id: &str,
) -> Result<Option<Recyclable>, String> {
    let mut stmt = db.prepare_cached("SELECT b.id,b.started_ms,b.ended_ms,CASE b.source WHEN 'microphone' THEN 1 ELSE 2 END,b.bytes
         FROM audio_blocks b
         WHERE b.media_path IS NOT NULL AND b.analysis_state='complete'
           AND b.retention_decision!='pending_vad_v2' AND b.ended_ms<?1
           AND b.id=?2
           AND NOT EXISTS(SELECT 1 FROM audio_blocks other INDEXED BY audio_blocks_source_time
             WHERE other.source=b.source AND other.media_path IS NOT NULL AND other.id!=b.id
             AND other.started_ms>=b.started_ms-60000 AND other.started_ms<b.ended_ms AND other.ended_ms>b.started_ms)
           AND NOT EXISTS(SELECT 1 FROM audio_blocks other INDEXED BY recycle_long_audio
             WHERE other.media_path IS NOT NULL AND other.ended_ms-other.started_ms>60000
             AND other.source=b.source AND other.id!=b.id AND other.started_ms<b.ended_ms
             AND other.ended_ms>b.started_ms)
           AND NOT EXISTS(SELECT 1 FROM coarse_jobs j INDEXED BY recycle_coarse WHERE j.source=b.source
             AND j.started_ms<b.ended_ms AND j.ended_ms>b.started_ms AND j.state IN ('pending','processing','failed'))
           AND NOT EXISTS(SELECT 1 FROM voice_observations v WHERE v.source=b.source
             AND v.started_ms<b.ended_ms AND v.ended_ms>b.started_ms AND v.state IN ('pending','processing'))
           AND NOT EXISTS(SELECT 1 FROM voice_enrollments v WHERE v.source=b.source
             AND v.started_ms<b.ended_ms AND v.ended_ms>b.started_ms AND v.vector IS NULL
             AND v.state IN ('pending','processing'))
           AND NOT EXISTS(SELECT 1 FROM cloud_tasks j WHERE j.provider='asr'
             AND (j.source=b.source OR j.source IS NULL) AND j.started_ms<b.ended_ms
             AND j.ended_ms>b.started_ms AND j.state IN ('pending','submitted','processing','failed'))
           AND NOT EXISTS(SELECT 1 FROM candidate_windows w INDEXED BY recycle_unfinished_candidates WHERE w.started_ms<b.ended_ms
             AND w.ended_ms>b.started_ms AND w.state!='complete')
           AND NOT EXISTS(SELECT 1 FROM named_events e
             LEFT JOIN event_asr_state a ON a.event_id=e.id
             LEFT JOIN event_workflow w ON w.event_id=e.id
             WHERE e.deleted_ms IS NULL AND e.started_ms<b.ended_ms AND e.ended_ms>b.started_ms
             AND e.source_mask & (CASE b.source WHEN 'microphone' THEN 1 ELSE 2 END)!=0
             AND coalesce(a.planned_version,'')!=printf('%d:%d:%d',e.source_mask,e.started_ms,e.ended_ms)
             AND (w.auto_asr IS NULL OR w.auto_asr=1 OR
                  coalesce(w.decided_version,'')!=printf('%d:%d:%d',e.source_mask,e.started_ms,e.ended_ms)))
           AND (b.speech_active=0 OR EXISTS(SELECT 1 FROM candidate_windows w
             WHERE w.started_ms<=b.started_ms AND w.ended_ms>=b.ended_ms AND w.state='complete')
             OR EXISTS(SELECT 1 FROM named_events e WHERE e.deleted_ms IS NULL
              AND e.started_ms<=b.started_ms AND e.ended_ms>=b.ended_ms
              AND e.source_mask & (CASE b.source WHEN 'microphone' THEN 1 ELSE 2 END)!=0))
         ").map_err(|e|e.to_string())?;
    let row: Option<(String, i64, i64, i64, i64)> = stmt
        .query_row(params![now.saturating_sub(60_000), id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .optional()
        .map_err(|e| e.to_string())?;
    row.map(|(id, start, end, mask, bytes)| {
        Ok((
            id,
            PreviewScope {
                token: Uuid::new_v4(),
                start,
                end,
                mask,
                mode: CleanupMode::RawAudio,
                signature: selection_signature(db, start, end, mask)?,
            },
            bytes,
        ))
    })
    .transpose()
}

#[cfg(test)]
pub fn recyclable_block(
    db: &Connection,
    now: i64,
    id: Option<&str>,
) -> Result<Option<Recyclable>, String> {
    if let Some(id) = id {
        return recyclable_by_id(db, now, id);
    }
    let mut scan = crate::recycling::Scan::default();
    while !scan.exhausted() {
        if let Some(candidate) = scan.next(db, now)? {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

pub fn record_recycling(
    tx: &Transaction<'_>,
    start: i64,
    end: i64,
    bytes: i64,
    media_path: &Path,
    now: i64,
) -> rusqlite::Result<()> {
    let path = loppi_protocol::platform::relative_key(media_path);
    let updated = tx.execute(
        "UPDATE media_deletion_jobs SET recycle_bytes=?1
         WHERE media_path=?2 AND completed_ms IS NULL",
        params![bytes, path],
    )?;
    if updated != 1 {
        return Err(rusqlite::Error::QueryReturnedNoRows);
    }
    tx.execute(
        "INSERT INTO audio_recycle_history(started_ms,ended_ms,committed_ms,bytes,media_path) VALUES(?1,?2,?3,?4,?5)",
        params![start, end, now, bytes, path],
    )?;
    tx.execute(
        "DELETE FROM audio_recycle_history WHERE id <=
         (SELECT id FROM audio_recycle_history ORDER BY id DESC LIMIT 1 OFFSET 128)",
        [],
    )?;
    Ok(())
}

pub fn verified_scope(
    db: &Connection,
    token: Uuid,
    confirmed_all: bool,
    now: i64,
) -> Result<PreviewScope, String> {
    let row: Option<(i64, i64, i64, String, String, i64)> = db
        .query_row(
            "SELECT from_ms,to_ms,source_mask,mode,signature,created_ms
       FROM cleanup_previews WHERE token=?1
         AND NOT EXISTS(SELECT 1 FROM cleanup_jobs j WHERE j.token=cleanup_previews.token)",
            params![token.to_string()],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .optional()
        .map_err(|error| error.to_string())?;
    let (start, end, mask, mode, signature, created) =
        row.ok_or_else(|| "cleanup preview expired".to_owned())?;
    let mode = parse_mode(&mode)?;
    if now - created > PREVIEW_TTL_MS
        || now < created
        || (mode == CleanupMode::AllData && !confirmed_all)
    {
        return Err("cleanup requires a fresh preview and extra all-data confirmation".to_owned());
    }
    // Desktop review covers additional effects. Keep the execution snapshot and
    // previously issued CLI previews on the original signature format.
    let signature = if let Some(desktop) = signature.strip_prefix("gui1:") {
        let (base, expected) = desktop.split_once(':').ok_or("cleanup preview invalid")?;
        let (_, current) = review::read(db, start, end, mask, mode, created)?;
        if expected != current {
            return Err(review::changes(expected, &current));
        }
        base.to_owned()
    } else {
        signature
    };
    if selection_signature(db, start, end, mask)? != signature {
        return Err("cleanup preview changed; review the current data again".to_owned());
    }
    Ok(PreviewScope {
        token,
        start,
        end,
        mask,
        mode,
        signature,
    })
}

/// Verify the reviewed preview and reserve its exact selection.
pub fn queue(
    tx: &Transaction<'_>,
    token: Uuid,
    confirmed_all: bool,
    now: i64,
) -> Result<(), String> {
    let key = token.to_string();
    if tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM cleanup_jobs WHERE token=?1)",
            [&key],
            |r| r.get::<_, bool>(0),
        )
        .map_err(|e| e.to_string())?
    {
        return Ok(());
    }
    verified_scope(tx, token, confirmed_all, now)?;
    tx.execute(
        "INSERT INTO cleanup_jobs VALUES(?1,?2,NULL)",
        params![key, now],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn preview_is_available(db: &Connection, token: Uuid, now: i64) -> Result<bool, String> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM cleanup_previews WHERE token=?1 AND created_ms BETWEEN ?2 AND ?3)",
        params![token.to_string(), now - PREVIEW_TTL_MS, now],
        |row| row.get(0),
    ).map_err(|e| e.to_string())
}

pub fn recorded_rejection(db: &Connection, token: Uuid) -> Result<Option<Box<Response>>, String> {
    // The native GUI submits this confirmation with the preview token as its
    // mutation ID and may lose the reply before learning the validation result.
    let receipt: Option<String> = db
        .query_row(
            "SELECT state_json FROM mutation_receipts WHERE request_id=?1
         AND json_extract(state_json,'$.type')='cleanup_result'
         AND json_extract(state_json,'$.accepted')=0",
            [token.to_string()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(receipt) = receipt else {
        return Ok(None);
    };
    match serde_json::from_str(&receipt).map_err(|e| e.to_string())? {
        Response::CleanupResult {
            accepted: false,
            result,
            ..
        } => Ok(result),
        _ => Err("invalid cleanup rejection receipt".into()),
    }
}

pub fn next_job(db: &Connection) -> Result<Option<Uuid>, String> {
    let token: Option<String> = db.query_row(
        "SELECT token FROM cleanup_jobs WHERE result_json IS NULL ORDER BY accepted_ms,token LIMIT 1", [], |r| r.get(0),
    ).optional().map_err(|e| e.to_string())?;
    token
        .map(|value| Uuid::parse_str(&value).map_err(|e| e.to_string()))
        .transpose()
}

pub fn queued_scope(db: &Connection, token: Uuid) -> Result<PreviewScope, String> {
    let (start, end, mask, mode): (i64, i64, i64, String) = db
        .query_row(
            "SELECT p.from_ms,p.to_ms,p.source_mask,p.mode FROM cleanup_previews p
         JOIN cleanup_jobs j USING(token) WHERE p.token=?1 AND j.result_json IS NULL",
            [token.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .map_err(|e| e.to_string())?;
    // The confirmed interval and sources are fixed. Results that landed while
    // waiting belong to that same selection. Apply still rechecks this execution snapshot.
    Ok(PreviewScope {
        token,
        start,
        end,
        mask,
        mode: parse_mode(&mode)?,
        signature: selection_signature(db, start, end, mask)?,
    })
}

pub fn finish_job(tx: &Transaction<'_>, token: Uuid, response: &Response) -> Result<(), String> {
    let key = token.to_string();
    let changed = tx
        .execute(
            "UPDATE cleanup_jobs SET result_json=?2 WHERE token=?1 AND result_json IS NULL",
            params![
                key,
                serde_json::to_string(response).map_err(|e| e.to_string())?
            ],
        )
        .map_err(|e| e.to_string())?;
    if changed != 1 {
        return Err("cleanup job no longer pending".into());
    }
    tx.execute("DELETE FROM cleanup_previews WHERE token=?1", [&key])
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn job_result(db: &Connection, token: Uuid) -> Result<Option<Option<Response>>, String> {
    let result: Option<Option<String>> = db
        .query_row(
            "SELECT result_json FROM cleanup_jobs WHERE token=?1",
            [token.to_string()],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    result
        .map(|value| {
            value
                .map(|json| serde_json::from_str(&json).map_err(|e| e.to_string()))
                .transpose()
        })
        .transpose()
}

#[derive(Clone)]
pub struct OriginalAudio {
    pub id: String,
    pub session_id: String,
    pub source: String,
    pub start: i64,
    pub end: i64,
    pub sample_start: i64,
    pub frames: usize,
    pub bytes: i64,
    pub path: PathBuf,
    pub speech_active: Option<i64>,
}

pub struct ReplacementAudio {
    pub id: Uuid,
    pub session_id: String,
    pub source: String,
    pub start: i64,
    pub end: i64,
    pub sample_start: i64,
    pub frames: usize,
    pub bytes: u64,
    pub path: PathBuf,
    pub speech_active: Option<i64>,
}

pub struct PreparedMedia {
    pub originals: Vec<OriginalAudio>,
    pub replacements: Vec<ReplacementAudio>,
}

fn source_selected(source: &str, mask: i64) -> bool {
    (source == "microphone" && mask & 1 != 0) || (source == "system" && mask & 2 != 0)
}

fn valid_media_path(path: &Path, source: &str) -> bool {
    let mut parts = path.components();
    parts.next().is_some_and(|part| part.as_os_str() == "media")
        && parts.next().is_some_and(|part| part.as_os_str() == source)
        && parts
            .next()
            .is_some_and(|part| part.as_os_str().to_string_lossy().ends_with(".opus"))
        && parts.next().is_none()
}

pub fn originals(db: &Connection, scope: &PreviewScope) -> Result<Vec<OriginalAudio>, String> {
    let mut stmt = db
        .prepare(
            "SELECT id,session_id,source,started_ms,ended_ms,sample_start,
      frames,bytes,media_path,speech_active FROM audio_blocks WHERE media_path IS NOT NULL
      AND rowid IN (
              SELECT rowid FROM audio_blocks INDEXED BY audio_blocks_started
                WHERE started_ms>=?1-60000 AND started_ms<?2 AND ended_ms>?1
              UNION ALL
              SELECT rowid FROM audio_blocks INDEXED BY recycle_long_audio
                WHERE ended_ms-started_ms>60000 AND ended_ms>?1 AND started_ms<?1-60000
          ) ORDER BY started_ms,id",
        )
        .map_err(|error| error.to_string())?;
    let rows = stmt
        .query_map(params![scope.start, scope.end], |r| {
            Ok(OriginalAudio {
                id: r.get(0)?,
                session_id: r.get(1)?,
                source: r.get(2)?,
                start: r.get(3)?,
                end: r.get(4)?,
                sample_start: r.get(5)?,
                frames: r.get::<_, i64>(6)? as usize,
                bytes: r.get(7)?,
                path: PathBuf::from(r.get::<_, String>(8)?),
                speech_active: r.get(9)?,
            })
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    let mut selected = Vec::new();
    for row in rows {
        if !source_selected(&row.source, scope.mask) {
            continue;
        }
        if !valid_media_path(&row.path, &row.source)
            || row.frames == 0
            || row.frames > 48_000 * 11
            || row.end <= row.start
            || row.bytes < 0
        {
            return Err("audio manifest is invalid".to_owned());
        }
        selected.push(row);
    }
    Ok(selected)
}

pub(crate) fn encode_part(
    directory: &Path,
    row: &OriginalAudio,
    pcm: &[f32],
    from: usize,
    to: usize,
) -> Result<ReplacementAudio, String> {
    if from >= to || to > pcm.len() {
        return Err("audio trim range invalid".to_owned());
    }
    let id = Uuid::new_v4();
    let relative = PathBuf::from("media")
        .join(&row.source)
        .join(format!("{id}.opus"));
    let media_dir = directory.join("media").join(&row.source);
    fs::create_dir_all(&media_dir).map_err(|error| error.to_string())?;
    let marker = media_dir.join(format!("{id}.cleanup-staged"));
    let marker_file = loppi_protocol::platform::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&marker)
        .map_err(|error| error.to_string())?;
    marker_file.sync_all().map_err(|error| error.to_string())?;
    loppi_protocol::platform::sync_directory(&media_dir).map_err(|error| error.to_string())?;
    let sealed = (|| {
        let mut block = crate::media::OpusBlock::create(&media_dir, id)?;
        block.push(&pcm[from..to])?;
        block.seal()
    })();
    let sealed = match sealed {
        Ok(sealed) => sealed,
        Err(error) => {
            let _ = fs::remove_file(media_dir.join(format!("{id}.pending")));
            let _ = fs::remove_file(media_dir.join(format!("{id}.opus")));
            let _ = fs::remove_file(&marker);
            return Err(error);
        }
    };
    let start = row.start + (from as i64 / 48);
    let end = if to == row.frames {
        row.end
    } else {
        row.start + (to as i64 / 48)
    };
    Ok(ReplacementAudio {
        id,
        session_id: row.session_id.clone(),
        source: row.source.clone(),
        start,
        end,
        sample_start: row.sample_start + from as i64,
        frames: to - from,
        bytes: sealed.bytes,
        path: relative,
        speech_active: row.speech_active,
    })
}

pub fn prepare_media(
    directory: &Path,
    scope: &PreviewScope,
    originals: Vec<OriginalAudio>,
) -> Result<PreparedMedia, String> {
    let mut prepared = PreparedMedia {
        originals,
        replacements: Vec::new(),
    };
    let result = (|| {
        for row in &prepared.originals {
            let cut_start = scope.start.max(row.start).min(row.end);
            let cut_end = scope.end.max(row.start).min(row.end);
            if cut_start <= row.start && cut_end >= row.end {
                continue;
            }
            let full = directory.join(&row.path);
            if fs::symlink_metadata(&full)
                .map_err(|error| error.to_string())?
                .file_type()
                .is_symlink()
            {
                return Err("audio file is a symlink".to_owned());
            }
            let pcm = crate::media::decode_block(&full, row.frames)?;
            let before = ((cut_start - row.start).max(0) as usize * 48).min(row.frames);
            let after = ((cut_end - row.start).max(0) as usize * 48).min(row.frames);
            if before > 0 {
                prepared
                    .replacements
                    .push(encode_part(directory, row, &pcm, 0, before)?);
            }
            if after < row.frames {
                prepared
                    .replacements
                    .push(encode_part(directory, row, &pcm, after, row.frames)?);
            }
        }
        Ok::<(), String>(())
    })();
    if let Err(error) = result {
        remove_prepared(directory, &prepared);
        return Err(error);
    }
    Ok(prepared)
}

pub fn remove_prepared(directory: &Path, prepared: &PreparedMedia) {
    for row in &prepared.replacements {
        let _ = fs::remove_file(directory.join(&row.path));
        let _ = fs::remove_file(staging_marker(directory, &row.path));
    }
}

fn staging_marker(directory: &Path, relative: &Path) -> PathBuf {
    let mut marker = directory.join(relative);
    marker.set_extension("cleanup-staged");
    marker
}

pub fn clear_staging_markers(directory: &Path, prepared: &PreparedMedia) {
    for row in &prepared.replacements {
        let _ = fs::remove_file(staging_marker(directory, &row.path));
    }
}

pub fn recover_staged_file(directory: &Path, marker: &Path, committed: bool) -> Result<(), String> {
    if !marker.starts_with(directory) || marker.extension().is_none_or(|e| e != "cleanup-staged") {
        return Err("invalid cleanup marker".into());
    }
    for extension in if committed {
        vec!["pending"]
    } else {
        vec!["pending", "opus"]
    } {
        match fs::remove_file(marker.with_extension(extension)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    match fs::remove_file(marker) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
pub fn recover_staging(db: &Connection, directory: &Path) -> Result<(), String> {
    for source in ["microphone", "system"] {
        let media_dir = directory.join("media").join(source);
        let entries = match fs::read_dir(&media_dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.to_string()),
        };
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            if !entry
                .file_type()
                .map_err(|error| error.to_string())?
                .is_file()
            {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".cleanup-staged") else {
                continue;
            };
            if Uuid::parse_str(id).is_err() {
                continue;
            }
            let relative = format!("media/{source}/{id}.opus");
            let committed: i64 = db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM audio_blocks WHERE media_path=?1)",
                    params![relative],
                    |r| r.get(0),
                )
                .map_err(|error| error.to_string())?;
            recover_staged_file(directory, &entry.path(), committed != 0)?;
            if committed == 0 {
                db.execute("DELETE FROM orphan_media WHERE media_path=?1", [relative])
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

pub fn apply(
    tx: &Transaction<'_>,
    scope: &PreviewScope,
    prepared: &PreparedMedia,
    now: i64,
) -> Result<(u64, u64), String> {
    if selection_signature(tx, scope.start, scope.end, scope.mask)? != scope.signature {
        return Err("cleanup preview changed; review again".to_owned());
    }
    let clear_id = Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO clear_ranges VALUES (?1,?2,?3,?4,?5,?6)",
        params![
            clear_id,
            scope.start,
            scope.end,
            scope.mask,
            mode_name(scope.mode),
            now
        ],
    )
    .map_err(|error| error.to_string())?;
    for row in &prepared.originals {
        let updated = tx
            .execute(
                "UPDATE audio_blocks SET media_path=NULL,bytes=0,
          retention_decision=?3,analysis_state='cleared',
          speech_active=CASE WHEN ?4='all_data' THEN 0 ELSE speech_active END
          WHERE id=?1 AND media_path=?2",
                params![
                    row.id,
                    loppi_protocol::platform::relative_key(&row.path),
                    mode_name(scope.mode),
                    mode_name(scope.mode)
                ],
            )
            .map_err(|error| error.to_string())?;
        if updated != 1 {
            return Err("audio manifest changed during cleanup".to_owned());
        }
        tx.execute(
            "INSERT OR IGNORE INTO media_deletion_jobs(media_path,created_ms) VALUES (?1,?2)",
            params![loppi_protocol::platform::relative_key(&row.path), now],
        )
        .map_err(|error| error.to_string())?;
    }
    // Both raw-media and all-data clearing invalidate in-flight recognition
    // derived from the selected audio. Publication rechecks this persistent state.
    tx.execute(
        "UPDATE coarse_jobs SET state='cancelled' WHERE started_ms<?2 AND ended_ms>?1
      AND ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0))",
        params![scope.start, scope.end, scope.mask],
    )
    .map_err(|e| e.to_string())?;
    if scope.mode == CleanupMode::AllData {
        crate::moments::clear_all_data(tx, scope.start, scope.end, now)?;
        crate::events::workflow::clear(tx, scope.start, scope.end, scope.mask, now)?;
        let gaps = {
            let mut statement = tx
                .prepare(
                    "SELECT id,source,started_ms,ended_ms,reason,tail_session_id,source_session_id FROM media_gaps
			 WHERE started_ms<?2 AND coalesce(ended_ms,9223372036854775807)>?1
			 AND ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0))",
                )
                .map_err(|error| error.to_string())?;
            statement
                .query_map(params![scope.start, scope.end, scope.mask], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, Option<String>>(6)?,
                    ))
                })
                .map_err(|error| error.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| error.to_string())?
        };
        for (id, source, start, maybe_end, reason, tail_session_id, source_session_id) in gaps {
            let end = maybe_end.unwrap_or(i64::MAX);
            tx.execute("DELETE FROM media_gaps WHERE id=?1", params![id])
                .map_err(|error| error.to_string())?;
            if start < scope.start {
                tx.execute(
                    "INSERT INTO media_gaps(id,source,started_ms,ended_ms,reason,tail_session_id,source_session_id) VALUES (?1,?2,?3,?4,?5,?6,?7)",
                    params![
                        Uuid::new_v4().to_string(),
                        source,
                        start,
                        scope.start,
                        reason,
                        tail_session_id,
                        source_session_id
                    ],
                )
                .map_err(|error| error.to_string())?;
            }
            if end > scope.end {
                let tail_start = if maybe_end.is_none() {
                    scope.end.min(now)
                } else {
                    scope.end
                };
                tx.execute(
                    "INSERT INTO media_gaps(id,source,started_ms,ended_ms,reason,tail_session_id,source_session_id) VALUES (?1,?2,?3,?4,?5,?6,?7)",
                    params![
                        Uuid::new_v4().to_string(),
                        source,
                        tail_start,
                        maybe_end,
                        reason,
                        tail_session_id,
                        source_session_id
                    ],
                )
                .map_err(|error| error.to_string())?;
            }
        }
        // A previous raw-audio clear leaves a speech-bearing manifest with no
        // file. Split its metadata at this selection, then retire the parent;
        // otherwise a later candidate scan could resurrect the erased voice.
        let mut stmt = tx
            .prepare(
                "SELECT id,session_id,source,started_ms,ended_ms,
          sample_start,frames,speech_active FROM audio_blocks
          WHERE media_path IS NULL AND retention_decision!='all_data'
          AND started_ms<?2 AND ended_ms>?1 AND
          ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0))",
            )
            .map_err(|error| error.to_string())?;
        let rows = stmt
            .query_map(params![scope.start, scope.end, scope.mask], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                    r.get::<_, Option<i64>>(7)?,
                ))
            })
            .map_err(|error| error.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        drop(stmt);
        for (id, session, source, start, end, sample_start, frames, speech) in rows {
            if end <= start || frames < 0 {
                return Err("audio metadata interval invalid".into());
            }
            let cut_start = scope.start.max(start).min(end);
            let cut_end = scope.end.max(start).min(end);
            let cut_start_frame = (cut_start - start) * frames / (end - start);
            let cut_end_frame = (cut_end - start) * frames / (end - start);
            for (a, b, offset, length) in [
                (start, cut_start, 0, cut_start_frame),
                (cut_end, end, cut_end_frame, frames - cut_end_frame),
            ] {
                if b > a && length > 0 {
                    tx.execute("INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,
                      sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active)
                      VALUES (?1,?2,?3,?4,?5,?6,?7,0,NULL,'raw_audio','cleared',?8)",
                      params![Uuid::new_v4().to_string(),session,source,a,b,
                        sample_start+offset,length,speech])
                      .map_err(|error|error.to_string())?;
                }
            }
            tx.execute(
                "UPDATE audio_blocks SET retention_decision='all_data',
              analysis_state='cleared',speech_active=0 WHERE id=?1",
                params![id],
            )
            .map_err(|error| error.to_string())?;
        }
    }
    for row in &prepared.replacements {
        tx.execute(
            "INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,
          sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active)
          VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,'retain','complete',?10)",
            params![
                row.id.to_string(),
                row.session_id,
                row.source,
                row.start,
                row.end,
                row.sample_start,
                row.frames as i64,
                row.bytes as i64,
                loppi_protocol::platform::relative_key(&row.path),
                row.speech_active
            ],
        )
        .map_err(|error| error.to_string())?;
    }
    let source_filter = "(source IS NULL OR (source='microphone' AND ?3&1!=0)
      OR (source='system' AND ?3&2!=0))";
    if scope.mode == CleanupMode::RawAudio {
        tx.execute("UPDATE voice_enrollments SET state='unavailable',error_code='audio_unavailable',updated_ms=?4 WHERE vector IS NULL AND state IN('pending','processing') AND started_ms<?2 AND ended_ms>?1 AND ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0))",params![scope.start,scope.end,scope.mask,now]).map_err(|e|e.to_string())?;
        tx.execute(
            &format!(
                "UPDATE cloud_tasks SET state='superseded',updated_ms=?4,
          error_code='audio_cleared' WHERE provider='asr' AND started_ms<?2
          AND ended_ms>?1 AND {source_filter}
          AND submit_attempts=0 AND state IN ('pending','processing','failed')"
            ),
            params![scope.start, scope.end, scope.mask, now],
        )
        .map_err(|error| error.to_string())?;
        tx.execute(
            "UPDATE voice_observations SET state='unavailable',error_code='audio_unavailable',
          updated_ms=?4 WHERE state IN ('pending','processing') AND started_ms<?2 AND ended_ms>?1
          AND ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0))",
            params![scope.start, scope.end, scope.mask, now],
        )
        .map_err(|error| error.to_string())?;
    } else {
        crate::events::reorganization::clear(tx, scope.start, scope.end, scope.mask, now)?;
        crate::events::invalidate_event_understanding(tx, scope.start, scope.end, scope.mask)?;
        // Text cleanup removes whole overlapping sentences, which can extend
        // beyond the requested interval and be evidence for a neighboring event.
        for table in ["coarse_segments", "precise_segments"] {
            tx.execute(
                &format!(
                    "UPDATE named_events SET summary=NULL,understanding_json=NULL WHERE (summary IS NOT NULL OR understanding_json IS NOT NULL)
                AND EXISTS(SELECT 1 FROM {table} s WHERE s.started_ms<?2 AND s.ended_ms>?1
                AND s.started_ms<named_events.ended_ms AND s.ended_ms>named_events.started_ms
                AND ((s.source='microphone' AND ?3&1!=0 AND named_events.source_mask&1!=0)
                  OR (s.source='system' AND ?3&2!=0 AND named_events.source_mask&2!=0)))"
                ),
                params![scope.start, scope.end, scope.mask],
            )
            .map_err(|error| error.to_string())?;
        }
        let affected_speaker_targets = {
            let mut stmt = tx
                .prepare(
                    "SELECT DISTINCT t.target_kind,t.target_id,t.target_version
                 FROM precise_segments p JOIN transcript_tasks t ON t.id=p.task_id AND p.started_ms>=t.started_ms AND p.ended_ms<=t.ended_ms
                 WHERE p.started_ms<?2 AND p.ended_ms>?1 AND
                 ((p.source='microphone' AND ?3&1!=0)
                   OR (p.source='system' AND ?3&2!=0))",
                )
                .map_err(|error| error.to_string())?;
            stmt.query_map(params![scope.start, scope.end, scope.mask], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(|error| error.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?
        };
        let affected_people = {
            let mut stmt = tx
                .prepare(
                    "SELECT DISTINCT person_id FROM (
              SELECT person_id,source,started_ms,ended_ms FROM speaker_bindings
              UNION ALL SELECT person_id,source,started_ms,ended_ms FROM voice_samples)
              WHERE started_ms<?2 AND ended_ms>?1 AND
              ((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0))",
                )
                .map_err(|error| error.to_string())?;
            stmt.query_map(params![scope.start, scope.end, scope.mask], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|error| error.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?
        };
        tx.execute(
            &format!(
                "UPDATE cloud_tasks SET state='superseded',updated_ms=?4,
          error_code='data_cleared'
          WHERE target_kind!='workflow' AND started_ms<?2 AND ended_ms>?1 AND {source_filter}
          AND state IN ('pending','processing','submitted','failed')"
            ),
            params![scope.start, scope.end, scope.mask, now],
        )
        .map_err(|error| error.to_string())?;
        for table in [
            "text_corrections",
            "speaker_bindings",
            "voice_samples",
            "voice_enrollments",
            "voice_observations",
            "precise_segments",
            "coarse_segments",
            "coarse_jobs",
        ] {
            let sql = format!(
                "DELETE FROM {table} WHERE started_ms<?2 AND ended_ms>?1
              AND ((source='microphone' AND ?3&1!=0)
                OR (source='system' AND ?3&2!=0))"
            );
            tx.execute(&sql, params![scope.start, scope.end, scope.mask])
                .map_err(|error| error.to_string())?;
        }
        for (kind, id, version) in affected_speaker_targets {
            crate::knowledge::rebuild_speaker_groups(tx, &kind, &id, &version, now)?;
        }
        tx.execute(
            "DELETE FROM speaker_groups WHERE NOT EXISTS (
               SELECT 1 FROM precise_segments p WHERE p.speaker_scope=speaker_groups.speaker_scope
                 AND p.speaker_label=speaker_groups.speaker_label)",
            [],
        )
        .map_err(|error| error.to_string())?;
        tx.execute(
            "DELETE FROM denied_matches WHERE NOT EXISTS (
          SELECT 1 FROM precise_segments p WHERE p.id=denied_matches.segment_id)",
            [],
        )
        .map_err(|error| error.to_string())?;
        for person_id in affected_people {
            let active_samples: i64 = tx
                .query_row(
                    "SELECT count(*) FROM voice_samples
              WHERE person_id=?1 AND revoked_ms IS NULL",
                    params![person_id],
                    |row| row.get(0),
                )
                .map_err(|error| error.to_string())?;
            if active_samples == 0 {
                tx.execute(
                    "UPDATE speaker_bindings SET state='revoked',current_segment_id=NULL,
                  updated_ms=?2 WHERE person_id=?1 AND origin='automatic' AND state='active'",
                    params![person_id, now],
                )
                .map_err(|error| error.to_string())?;
            }
            let active_bindings: i64 = tx
                .query_row(
                    "SELECT count(*) FROM speaker_bindings
              WHERE person_id=?1 AND state IN ('active','pending_review')",
                    params![person_id],
                    |row| row.get(0),
                )
                .map_err(|error| error.to_string())?;
            if active_samples == 0 && active_bindings == 0 {
                tx.execute("DELETE FROM voice_samples WHERE person_id=?1", [&person_id])
                    .map_err(|e| e.to_string())?;
                tx.execute(
                    "DELETE FROM speaker_bindings WHERE person_id=?1",
                    params![person_id],
                )
                .map_err(|error| error.to_string())?;
                tx.execute(
                    "DELETE FROM denied_matches WHERE person_id=?1",
                    params![person_id],
                )
                .map_err(|error| error.to_string())?;
                tx.execute("DELETE FROM people WHERE id=?1", params![person_id])
                    .map_err(|error| error.to_string())?;
            }
        }
        tx.execute(
            "UPDATE named_events SET deleted_ms=?4 WHERE deleted_ms IS NULL
          AND started_ms>=?1 AND ended_ms<=?2 AND source_mask&?3=source_mask",
            params![scope.start, scope.end, scope.mask, now],
        )
        .map_err(|error| error.to_string())?;
        tx.execute(
            "DELETE FROM event_candidate_links WHERE event_id IN (
          SELECT id FROM named_events WHERE deleted_ms IS NOT NULL)",
            [],
        )
        .map_err(|error| error.to_string())?;
        if scope.start == 0 && scope.end == i64::MAX && scope.mask == 3 {
            tx.execute("DELETE FROM voice_samples", [])
                .map_err(|error| error.to_string())?;
            tx.execute("DELETE FROM speaker_bindings", [])
                .map_err(|error| error.to_string())?;
            tx.execute("DELETE FROM people", [])
                .map_err(|error| error.to_string())?;
        }
        tx.execute(
            "UPDATE identity_state SET generation=generation+1 WHERE id=1",
            [],
        )
        .map_err(|error| error.to_string())?;
        crate::events::invalidate_cleared_candidates(tx, scope.start..scope.end, now, false)?;
        // Completed transcripts outside the selected interval retain their
        // original task version. The selected sentences are deleted above;
        // requeuing a whole event would upload material outside the user's
        // chosen range and could duplicate still-valid sentences.
        tx.execute(
            "UPDATE candidate_scan_state SET from_ms=min(from_ms,max(0,?1-1800000))
          WHERE id=1",
            params![scope.start],
        )
        .map_err(|error| error.to_string())?;
    }
    tx.execute(
        "DELETE FROM cleanup_previews WHERE token=?1",
        params![scope.token.to_string()],
    )
    .map_err(|error| error.to_string())?;
    let pending: i64 = tx
        .query_row(
            "SELECT count(*) FROM media_deletion_jobs
      WHERE completed_ms IS NULL",
            [],
            |r| r.get(0),
        )
        .map_err(|error| error.to_string())?;
    Ok((prepared.originals.len() as u64, pending as u64))
}

pub fn deletion_batch(db: &Connection, after: &str) -> Result<Vec<String>, String> {
    let mut stmt = db
        .prepare(
            "SELECT media_path FROM media_deletion_jobs
      WHERE completed_ms IS NULL AND media_path>?1 ORDER BY media_path LIMIT 32",
        )
        .map_err(|e| e.to_string())?;
    stmt.query_map(params![after], |r| r.get(0))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

pub fn delete_file(directory: &Path, job: &str) -> Result<bool, String> {
    let relative = Path::new(job);
    if !valid_media_path(relative, "microphone")
        && !valid_media_path(relative, "system")
        && !crate::moments::valid_screenshot_path(relative)
    {
        return Err("invalid pending media deletion path".into());
    }
    match fs::remove_file(directory.join(relative)) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
            ) =>
        {
            Err("deletion_denied".into())
        }
        Err(_) => Ok(false),
    }
}

#[cfg(test)]
pub fn finish_deletion(db: &Connection, job: &str, deleted: bool, now: i64) -> Result<(), String> {
    acknowledge_deletion(db, job, &Ok(deleted), now)
}

pub fn acknowledge_deletion(
    db: &Connection,
    job: &str,
    result: &Result<bool, String>,
    now: i64,
) -> Result<(), String> {
    let deleted = matches!(result, Ok(true));
    let error = match result {
        Ok(true) => None,
        Err(code) if code == "deletion_denied" => Some("deletion_denied"),
        _ => Some("unlink_failed"),
    };
    db.execute(
        "UPDATE media_deletion_jobs SET completed_ms=?2,error_code=?3
      WHERE media_path=?1 AND completed_ms IS NULL",
        params![job, if deleted { Some(now) } else { None }, error],
    )
    .map_err(|e| e.to_string())?;
    if deleted {
        db.execute("DELETE FROM orphan_media WHERE media_path=?1", params![job])
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
pub fn drain_deletions(db: &Connection, directory: &Path, now: i64) -> Result<u64, String> {
    let mut completed = 0;
    let mut after = String::new();
    loop {
        let jobs = deletion_batch(db, &after)?;
        if jobs.is_empty() {
            break;
        }
        after = jobs.last().unwrap().clone();
        for job in jobs {
            let deleted = delete_file(directory, &job)?;
            finish_deletion(db, &job, deleted, now)?;
            completed += u64::from(deleted);
        }
    }
    Ok(completed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_covers_legacy_long_and_cleared_media_across_the_short_boundary() {
        let store = crate::Store::new(Connection::open_in_memory().unwrap()).unwrap();
        let db = &store.db;
        db.execute_batch("INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active)
            VALUES ('long','a','microphone',0,90000,0,4320000,100,NULL,'retain_speech_v2','complete',1),
                   ('short','b','microphone',20000,80001,0,2880048,100,NULL,'retain_speech_v2','complete',1),
                   ('outside','c','microphone',0,80000,0,3840000,100,NULL,'retain_speech_v2','complete',1);
            INSERT INTO coarse_segments VALUES('segment','long','a','microphone',0,3610000,'first','fixture');").unwrap();
        let signature = || selection_signature(db, 80000, 85000, 1).unwrap();
        let a = signature();
        db.execute(
            "UPDATE audio_blocks SET bytes=bytes+1 WHERE id='outside'",
            [],
        )
        .unwrap();
        assert_eq!(a, signature());
        for id in ["long", "short"] {
            let before = signature();
            db.execute("UPDATE audio_blocks SET bytes=bytes+1 WHERE id=?1", [id])
                .unwrap();
            assert_ne!(before, signature());
        }
        let before = selection_signature(db, 3600001, 3600005, 1).unwrap();
        db.execute("UPDATE coarse_segments SET text='changed'", [])
            .unwrap();
        assert_ne!(
            before,
            selection_signature(db, 3600001, 3600005, 1).unwrap()
        );
    }

    #[test]
    fn recycling_preserves_candidate_input_before_asr_exists_and_selects_oldest_ready_block() {
        let store = crate::Store::new(Connection::open_in_memory().unwrap()).unwrap();
        store.db.execute_batch(
            "INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,
              frames,bytes,media_path,retention_decision,analysis_state,speech_active)
             VALUES ('waiting','s','microphone',0,5000,0,240000,100,'media/microphone/waiting.opus','retain_speech_v2','complete',1),
                    ('oldest-ready','s','microphone',5000,10000,240000,240000,100,'media/microphone/oldest.opus','retain_speech_v2','complete',1),
                    ('newer-ready','s','microphone',10000,15000,480000,240000,100,'media/microphone/newer.opus','retain_speech_v2','complete',1);
             INSERT INTO candidate_windows(id,started_ms,ended_ms,input_hash,state)
             VALUES ('waiting',0,1000,'1','complete'),('ready',5000,15000,'2','complete');",
        ).unwrap();
        assert!(
            recyclable_block(&store.db, 120_000, Some("waiting"))
                .unwrap()
                .is_none()
        );
        let (id, scope, bytes) = recyclable_block(&store.db, 120_000, None).unwrap().unwrap();
        assert_eq!(
            (id.as_str(), scope.start, scope.end, bytes),
            ("oldest-ready", 5000, 10000, 100)
        );
    }

    #[test]
    fn queued_scope_and_terminal_result_survive_restart_without_extending_the_selection() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("test.sqlite3");
        let mut store = crate::Store::new(Connection::open(&database).unwrap()).unwrap();
        let future_ending_event = crate::events::create_event(
            &mut store.db,
            500,
            3_900,
            "explicit selection",
            EventSources::Microphone,
            500,
        )
        .unwrap();
        let token = preview(
            &store.db,
            100,
            4_000,
            EventSources::Microphone,
            CleanupMode::AllData,
            1_000,
        )
        .unwrap()
        .token;
        assert!(preview_is_available(&store.db, token, 1_100).unwrap());
        assert!(job_result(&store.db, token).unwrap().is_none());
        let tx = store.db.transaction().unwrap();
        assert!(queue(&tx, token, false, 1_100).is_err());
        queue(&tx, token, true, 1_100).unwrap();
        queue(&tx, token, true, 1_200).unwrap();
        tx.commit().unwrap();
        drop(store);

        let mut store = crate::Store::new(Connection::open(&database).unwrap()).unwrap();
        let execution = 4_000_000;
        preview(
            &store.db,
            0,
            100,
            EventSources::Both,
            CleanupMode::RawAudio,
            execution,
        )
        .unwrap();
        assert_eq!(next_job(&store.db).unwrap(), Some(token));
        assert!(matches!(job_result(&store.db, token).unwrap(), Some(None)));
        assert!(verified_scope(&store.db, token, true, execution).is_err());
        // A provider result or delayed local write can arrive in the approved interval.
        store
            .db
            .execute_batch(
                "INSERT INTO coarse_segments VALUES
            ('late','b','s','microphone',1200,1300,'clear me','test'),
            ('new','b','s','microphone',4200,4300,'keep new','test'),
            ('other','b','s','system',500,600,'keep other source','test');",
            )
            .unwrap();
        let scope = queued_scope(&store.db, token).unwrap();
        assert_eq!((scope.start, scope.end, scope.mask), (100, 4_000, 1));
        let prepared = PreparedMedia {
            originals: vec![],
            replacements: vec![],
        };
        let tx = store.db.transaction().unwrap();
        let (cleared, pending) = apply(&tx, &scope, &prepared, execution).unwrap();
        finish_job(
            &tx,
            token,
            &Response::CleanupComplete {
                id: token,
                cleared_audio_blocks: cleared,
                physical_deletions_pending: pending,
            },
        )
        .unwrap();
        tx.commit().unwrap();

        drop(store);
        let mut store = crate::Store::new(Connection::open(&database).unwrap()).unwrap();
        assert_eq!(next_job(&store.db).unwrap(), None);
        assert!(matches!(
            job_result(&store.db, token).unwrap(),
            Some(Some(Response::CleanupComplete { .. }))
        ));
        let tx = store.db.transaction().unwrap();
        queue(&tx, token, true, execution).unwrap();
        tx.commit().unwrap();
        assert_eq!(next_job(&store.db).unwrap(), None);
        let remaining: String = store
            .db
            .query_row(
                "SELECT group_concat(id,',') FROM (SELECT id FROM coarse_segments ORDER BY id)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining, "new,other");
        assert!(crate::events::event_detail(&store.db, future_ending_event, 0, 10).is_err());
    }

    #[test]
    fn partial_cleanup_invalidates_summaries_using_a_removed_cross_boundary_sentence() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = crate::Store::new(Connection::open_in_memory().unwrap()).unwrap();
        store
            .db
            .execute(
                "INSERT INTO coarse_segments VALUES
            ('sentence','block','session','microphone',1000,10000,'页面布局讨论','test')",
                [],
            )
            .unwrap();
        let mic = crate::events::create_event(
            &mut store.db,
            1000,
            5000,
            "讨论",
            EventSources::Microphone,
            20000,
        )
        .unwrap();
        let other = crate::events::create_event(
            &mut store.db,
            1000,
            5000,
            "另一来源",
            EventSources::System,
            20000,
        )
        .unwrap();
        store
            .db
            .execute(
                "UPDATE named_events SET summary='原摘要',understanding_json='{}'",
                [],
            )
            .unwrap();
        let preview = preview(
            &store.db,
            6000,
            7000,
            EventSources::Microphone,
            CleanupMode::AllData,
            20000,
        )
        .unwrap();
        let scope = verified_scope(&store.db, preview.token, true, 20000).unwrap();
        let prepared = prepare_media(
            directory.path(),
            &scope,
            originals(&store.db, &scope).unwrap(),
        )
        .unwrap();
        let tx = store.db.transaction().unwrap();
        apply(&tx, &scope, &prepared, 20001).unwrap();
        tx.commit().unwrap();
        assert!(
            crate::events::event_detail(&store.db, mic, 0, 10)
                .unwrap()
                .summary
                .is_none()
        );
        for (id, retained) in [(mic, false), (other, true)] {
            let value: Option<String> = store
                .db
                .query_row(
                    "SELECT understanding_json FROM named_events WHERE id=?1",
                    [id.to_string()],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(value.is_some(), retained);
        }
        assert_eq!(
            crate::events::event_detail(&store.db, other, 0, 10)
                .unwrap()
                .summary
                .as_deref(),
            Some("原摘要")
        );
        assert_eq!(
            store
                .db
                .query_row::<i64, _, _>("SELECT count(*) FROM coarse_segments", [], |r| r.get(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn all_data_clear_trims_gap_history_without_erasing_other_source() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = crate::Store::new(Connection::open_in_memory().unwrap()).unwrap();
        for (id, source) in [("mic", "microphone"), ("sys", "system")] {
            store
                .db
                .execute(
                    "INSERT INTO media_gaps(id,source,started_ms,ended_ms,reason) VALUES (?1,?2,1000,5000,'source_failure')",
                    params![id, source],
                )
                .unwrap();
        }
        let preview = preview(
            &store.db,
            2000,
            4000,
            EventSources::Microphone,
            CleanupMode::AllData,
            10_000,
        )
        .unwrap();
        let scope = verified_scope(&store.db, preview.token, true, 10_000).unwrap();
        let prepared = prepare_media(
            directory.path(),
            &scope,
            originals(&store.db, &scope).unwrap(),
        )
        .unwrap();
        let tx = store.db.transaction().unwrap();
        apply(&tx, &scope, &prepared, 10_001).unwrap();
        tx.commit().unwrap();
        let gaps = crate::events::timeline_gaps(&store.db, 0, 6_000, 10_000).unwrap();
        assert!(
            gaps.iter()
                .any(|gap| gap.source == loppi_protocol::AudioSource::Microphone
                    && gap.started_ms == 1_000
                    && gap.ended_ms == 2_000)
        );
        assert!(
            gaps.iter()
                .any(|gap| gap.source == loppi_protocol::AudioSource::Microphone
                    && gap.started_ms == 4_000
                    && gap.ended_ms == 5_000)
        );
        assert!(
            gaps.iter()
                .any(|gap| gap.source == loppi_protocol::AudioSource::System
                    && gap.started_ms == 1_000
                    && gap.ended_ms == 5_000)
        );
        assert!(
            !gaps
                .iter()
                .any(|gap| gap.source == loppi_protocol::AudioSource::Microphone
                    && gap.started_ms < 4_000
                    && gap.ended_ms > 2_000)
        );
    }

    #[test]
    fn crash_before_cleanup_commit_removes_only_staged_audio() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::Store::new(Connection::open_in_memory().unwrap()).unwrap();
        let original = audio(&store.db, directory.path(), "microphone");
        let preview = preview(
            &store.db,
            500,
            1500,
            EventSources::Microphone,
            CleanupMode::RawAudio,
            10000,
        )
        .unwrap();
        let scope = verified_scope(&store.db, preview.token, false, 10000).unwrap();
        let prepared = prepare_media(
            directory.path(),
            &scope,
            originals(&store.db, &scope).unwrap(),
        )
        .unwrap();
        assert_eq!(prepared.replacements.len(), 2);
        let staged: Vec<_> = prepared
            .replacements
            .iter()
            .map(|row| directory.path().join(&row.path))
            .collect();
        assert!(staged.iter().all(|path| path.exists()));
        let pending = directory
            .path()
            .join("media/microphone")
            .join(format!("{}.pending", prepared.replacements[0].id));
        fs::write(&pending, b"unfinished").unwrap();
        recover_staging(&store.db, directory.path()).unwrap();
        assert!(staged.iter().all(|path| !path.exists()));
        assert!(!pending.exists());
        assert!(
            directory
                .path()
                .join(format!("media/microphone/{original}.opus"))
                .exists()
        );
    }

    #[test]
    fn restart_after_partial_cleanup_does_not_create_a_quota_pause() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = crate::Store::new(Connection::open_in_memory().unwrap()).unwrap();
        audio(&store.db, directory.path(), "microphone");
        let preview = preview(
            &store.db,
            500,
            1500,
            EventSources::Microphone,
            CleanupMode::RawAudio,
            10000,
        )
        .unwrap();
        let scope = verified_scope(&store.db, preview.token, false, 10000).unwrap();
        let prepared = prepare_media(
            directory.path(),
            &scope,
            originals(&store.db, &scope).unwrap(),
        )
        .unwrap();
        let tx = store.db.transaction().unwrap();
        apply(&tx, &scope, &prepared, 10001).unwrap();
        tx.commit().unwrap();
        clear_staging_markers(directory.path(), &prepared);
        let used = store.state().unwrap().audio_used_bytes;
        assert!(used > 0);
        store
            .db
            .execute(
                "UPDATE capture_guard SET audio_limit_bytes=?1",
                params![used as i64 + 1],
            )
            .unwrap();
        assert!(!deletion_batch(&store.db, "").unwrap().is_empty());
        // Recovery happens before the pending old file is physically removed.
        store.recover(directory.path()).unwrap();
        assert_eq!(store.state().unwrap().audio_used_bytes, used);
        assert!(!store.state().unwrap().storage_paused);
        assert_eq!(
            drain_deletions(&store.db, directory.path(), 10002).unwrap(),
            1
        );
        assert!(!store.state().unwrap().storage_paused);
        // This repair must never automatically clear an existing user/storage pause.
        store
            .db
            .execute_batch(
                "UPDATE service_state SET paused_intent=1;
          UPDATE capture_guard SET pause_reason='storage_limit'",
            )
            .unwrap();
        store.recover(directory.path()).unwrap();
        assert!(store.state().unwrap().paused_intent);
        assert!(store.state().unwrap().storage_paused);
    }

    #[test]
    fn failed_unlink_yields_and_missing_file_retry_is_idempotent() {
        let directory = tempfile::tempdir().unwrap();
        let db = crate::Store::new(Connection::open_in_memory().unwrap())
            .unwrap()
            .db;
        let bad = "media/microphone/00000000-0000-0000-0000-000000000001.opus";
        let good = "media/microphone/00000000-0000-0000-0000-000000000002.opus";
        fs::create_dir_all(directory.path().join(bad)).unwrap(); // remove_file must fail
        fs::write(directory.path().join(good), b"audio").unwrap();
        for path in [bad, good] {
            db.execute(
                "INSERT INTO media_deletion_jobs(media_path,created_ms) VALUES (?1,1)",
                [path],
            )
            .unwrap();
        }
        let batch = deletion_batch(&db, "").unwrap();
        assert_eq!(batch.len(), 2);
        let failed = delete_file(directory.path(), bad);
        // macOS can report EPERM for a directory and other platforms EISDIR.
        assert!(
            matches!(&failed, Ok(false))
                || failed.as_ref().err().map(String::as_str) == Some("deletion_denied")
        );
        acknowledge_deletion(&db, bad, &failed, 2).unwrap();
        let code:String=db.query_row("SELECT error_code FROM media_deletion_jobs WHERE media_path=?1 AND completed_ms IS NULL",[bad],|r|r.get(0)).unwrap();
        assert_eq!(
            code,
            if failed.is_err() {
                "deletion_denied"
            } else {
                "unlink_failed"
            }
        );
        assert!(delete_file(directory.path(), good).unwrap());
        // Crash between unlink and DB acknowledgement: replay still completes.
        assert!(delete_file(directory.path(), good).unwrap());
        finish_deletion(&db, good, true, 3).unwrap();
        assert!(deletion_batch(&db, good).unwrap().is_empty());
        assert_eq!(deletion_batch(&db, "").unwrap(), vec![bad.to_owned()]);
        fs::remove_dir(directory.path().join(bad)).unwrap();
        assert!(delete_file(directory.path(), bad).unwrap());
        finish_deletion(&db, bad, true, 4).unwrap();
        assert!(deletion_batch(&db, "").unwrap().is_empty());
        assert!(delete_file(directory.path(), "../outside.opus").is_err());
    }

    #[test]
    fn deletion_drain_clears_more_than_one_batch() {
        let directory = tempfile::tempdir().unwrap();
        let db = crate::Store::new(Connection::open_in_memory().unwrap())
            .unwrap()
            .db;
        let media_dir = directory.path().join("media/microphone");
        fs::create_dir_all(&media_dir).unwrap();
        for _ in 0..1001 {
            let id = Uuid::new_v4();
            fs::write(media_dir.join(format!("{id}.opus")), b"x").unwrap();
            db.execute(
                "INSERT INTO media_deletion_jobs(media_path,created_ms) VALUES (?1,1)",
                params![format!("media/microphone/{id}.opus")],
            )
            .unwrap();
        }
        assert_eq!(deletion_batch(&db, "").unwrap().len(), 32);
        assert_eq!(drain_deletions(&db, directory.path(), 2).unwrap(), 1001);
        assert_eq!(fs::read_dir(media_dir).unwrap().count(), 0);
    }

    pub(super) fn audio(db: &Connection, directory: &Path, source: &str) -> Uuid {
        let id = Uuid::new_v4();
        let media_dir = directory.join("media").join(source);
        let mut block = crate::media::OpusBlock::create(&media_dir, id).unwrap();
        let pcm = (0..96_000)
            .map(|sample| ((sample as f32) * 0.015).sin() * 0.1)
            .collect::<Vec<_>>();
        block.push(&pcm).unwrap();
        let sealed = block.seal().unwrap();
        db.execute(
            "INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,
          sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active)
          VALUES (?1,'session',?2,0,2000,0,96000,?3,?4,'retain','complete',1)",
            params![
                id.to_string(),
                source,
                sealed.bytes as i64,
                format!("media/{source}/{id}.opus")
            ],
        )
        .unwrap();
        id
    }

    #[test]
    fn partial_all_data_clear_trims_only_selected_source_and_removes_selected_text() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = crate::Store::new(Connection::open_in_memory().unwrap()).unwrap();
        let mic = audio(&store.db, directory.path(), "microphone");
        let sys = audio(&store.db, directory.path(), "system");
        store
            .db
            .execute(
                "INSERT INTO coarse_segments VALUES
          ('before','block','session','microphone',100,400,'before','test'),
          ('middle','block','session','microphone',700,900,'middle','test'),
          ('system','block','session','system',700,900,'other source','test')",
                [],
            )
            .unwrap();
        let event =
            crate::events::create_event(&mut store.db, 100, 2000, "讨论", EventSources::Both, 9999)
                .unwrap();
        store
            .db
            .execute(
                "UPDATE named_events SET summary='两路内容摘要',understanding_json='{}' WHERE id=?1",
                [event.to_string()],
            )
            .unwrap();
        let preview = preview(
            &store.db,
            500,
            1500,
            EventSources::Microphone,
            CleanupMode::AllData,
            10000,
        )
        .unwrap();
        assert_eq!(preview.audio_blocks, 1);
        assert!(verified_scope(&store.db, preview.token, false, 10000).is_err());
        let scope = verified_scope(&store.db, preview.token, true, 10000).unwrap();
        let originals = originals(&store.db, &scope).unwrap();
        let prepared = prepare_media(directory.path(), &scope, originals).unwrap();
        assert_eq!(prepared.replacements.len(), 2);
        let tx = store.db.transaction().unwrap();
        apply(&tx, &scope, &prepared, 10001).unwrap();
        tx.commit().unwrap();
        assert!(
            store
                .db
                .query_row::<Option<String>, _, _>(
                    "SELECT summary FROM named_events WHERE id=?1",
                    [event.to_string()],
                    |r| r.get(0)
                )
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .db
                .query_row::<Option<String>, _, _>(
                    "SELECT understanding_json FROM named_events WHERE id=?1",
                    [event.to_string()],
                    |r| r.get(0)
                )
                .unwrap()
                .is_none()
        );
        drain_deletions(&store.db, directory.path(), 10002).unwrap();
        let mic_path: Option<String> = store
            .db
            .query_row(
                "SELECT media_path FROM audio_blocks WHERE id=?1",
                params![mic.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(mic_path.is_none());
        let sys_path: String = store
            .db
            .query_row(
                "SELECT media_path FROM audio_blocks WHERE id=?1",
                params![sys.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(directory.path().join(sys_path).is_file());
        for part in &prepared.replacements {
            assert_eq!(part.frames, 24_000);
            assert_eq!(
                crate::media::decode_block(&directory.path().join(&part.path), part.frames)
                    .unwrap()
                    .len(),
                24_000
            );
        }
        let text: Vec<String> = {
            let mut stmt = store
                .db
                .prepare("SELECT text FROM coarse_segments ORDER BY text")
                .unwrap();
            stmt.query_map([], |row| row.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        assert_eq!(text, ["before", "other source"]);
        let old_file = directory
            .path()
            .join(format!("media/microphone/{mic}.opus"));
        assert!(!old_file.exists());
    }

    #[test]
    fn raw_audio_clear_preserves_text_and_marks_original_unplayable() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = crate::Store::new(Connection::open_in_memory().unwrap()).unwrap();
        let mic = audio(&store.db, directory.path(), "microphone");
        store
            .db
            .execute(
                "INSERT INTO coarse_segments VALUES
          ('middle','block','session','microphone',700,900,'keep me','test')",
                [],
            )
            .unwrap();
        let event = crate::events::create_event(
            &mut store.db,
            100,
            2000,
            "讨论",
            EventSources::Microphone,
            9999,
        )
        .unwrap();
        store
            .db
            .execute(
                "UPDATE named_events SET summary='保留摘要',understanding_json='{}' WHERE id=?1",
                [event.to_string()],
            )
            .unwrap();
        let preview = preview(
            &store.db,
            0,
            2000,
            EventSources::Microphone,
            CleanupMode::RawAudio,
            10000,
        )
        .unwrap();
        assert!(preview.voice_features_retained);
        let scope = verified_scope(&store.db, preview.token, false, 10000).unwrap();
        let prepared = prepare_media(
            directory.path(),
            &scope,
            originals(&store.db, &scope).unwrap(),
        )
        .unwrap();
        let tx = store.db.transaction().unwrap();
        apply(&tx, &scope, &prepared, 10001).unwrap();
        tx.commit().unwrap();
        assert_eq!(
            store
                .db
                .query_row::<Option<String>, _, _>(
                    "SELECT summary FROM named_events WHERE id=?1",
                    [event.to_string()],
                    |r| r.get(0)
                )
                .unwrap()
                .as_deref(),
            Some("保留摘要")
        );
        assert_eq!(
            store
                .db
                .query_row::<Option<String>, _, _>(
                    "SELECT understanding_json FROM named_events WHERE id=?1",
                    [event.to_string()],
                    |r| r.get(0)
                )
                .unwrap()
                .as_deref(),
            Some("{}")
        );
        let retained: i64 = store
            .db
            .query_row(
                "SELECT count(*) FROM coarse_segments WHERE text='keep me'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(retained, 1);
        let (path, decision): (Option<String>, String) = store
            .db
            .query_row(
                "SELECT media_path,retention_decision FROM audio_blocks WHERE id=?1",
                params![mic.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert!(path.is_none());
        assert_eq!(decision, "raw_audio");
    }

    #[test]
    fn all_data_clear_rejects_an_in_flight_asr_result() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = crate::Store::new(Connection::open_in_memory().unwrap()).unwrap();
        audio(&store.db, directory.path(), "microphone");
        let range = Uuid::new_v4();
        store
            .db
            .execute(
                "INSERT INTO manual_ranges VALUES (?1,0,2000,1,1)",
                params![range.to_string()],
            )
            .unwrap();
        let tx = store.db.transaction().unwrap();
        crate::events::queue_asr(
            &tx,
            "range",
            &range.to_string(),
            "1",
            0,
            2000,
            1,
            true,
            1000,
        )
        .unwrap();
        tx.commit().unwrap();
        let task_id: String = store
            .db
            .query_row("SELECT id FROM cloud_tasks LIMIT 1", [], |row| row.get(0))
            .unwrap();
        let task = crate::events::CloudTask {
            id: Uuid::parse_str(&task_id).unwrap(),
            provider: loppi_protocol::CloudProvider::Asr,
            target_kind: "range".into(),
            target_id: range.to_string(),
            target_version: "1".into(),
            model_id: "bigmodel".into(),
            start: 0,
            end: 2000,
            source: Some("microphone".into()),
            remote_id: Uuid::new_v4(),
            attempts: 1,
            submit_attempts: 1,
            updated_ms: 1000,
        };
        let preview = preview(
            &store.db,
            0,
            2000,
            EventSources::Microphone,
            CleanupMode::AllData,
            10000,
        )
        .unwrap();
        let scope = verified_scope(&store.db, preview.token, true, 10000).unwrap();
        let prepared = prepare_media(
            directory.path(),
            &scope,
            originals(&store.db, &scope).unwrap(),
        )
        .unwrap();
        let tx = store.db.transaction().unwrap();
        apply(&tx, &scope, &prepared, 10001).unwrap();
        tx.commit().unwrap();
        assert!(!crate::events::task_current(&store.db, &task).unwrap());
        let utterance = crate::cloud::AsrUtterance {
            words: None,
            start_ms: 500,
            end_ms: 1000,
            text: "should stay erased".into(),
            speaker: None,
        };
        assert_eq!(
            crate::events::publish_asr(&mut store.db, &task, &[utterance], 10002).unwrap(),
            0
        );
        let count: i64 = store
            .db
            .query_row("SELECT count(*) FROM precise_segments", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn raw_clear_keeps_an_already_submitted_non_audio_asr_result() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = crate::Store::new(Connection::open_in_memory().unwrap()).unwrap();
        audio(&store.db, directory.path(), "microphone");
        let range = Uuid::new_v4();
        store
            .db
            .execute(
                "INSERT INTO manual_ranges VALUES (?1,0,2000,1,1)",
                params![range.to_string()],
            )
            .unwrap();
        let tx = store.db.transaction().unwrap();
        crate::events::queue_asr(
            &tx,
            "range",
            &range.to_string(),
            "1",
            0,
            2000,
            1,
            true,
            1000,
        )
        .unwrap();
        tx.commit().unwrap();
        store
            .db
            .execute(
                "UPDATE cloud_tasks SET submit_attempts=1,state='submitted'",
                [],
            )
            .unwrap();
        let task_id: String = store
            .db
            .query_row("SELECT id FROM cloud_tasks LIMIT 1", [], |row| row.get(0))
            .unwrap();
        let task = crate::events::CloudTask {
            id: Uuid::parse_str(&task_id).unwrap(),
            provider: loppi_protocol::CloudProvider::Asr,
            target_kind: "range".into(),
            target_id: range.to_string(),
            target_version: "1".into(),
            model_id: "bigmodel".into(),
            start: 0,
            end: 2000,
            source: Some("microphone".into()),
            remote_id: Uuid::new_v4(),
            attempts: 1,
            submit_attempts: 1,
            updated_ms: 1000,
        };
        let preview = preview(
            &store.db,
            0,
            2000,
            EventSources::Microphone,
            CleanupMode::RawAudio,
            10000,
        )
        .unwrap();
        let scope = verified_scope(&store.db, preview.token, false, 10000).unwrap();
        let prepared = prepare_media(
            directory.path(),
            &scope,
            originals(&store.db, &scope).unwrap(),
        )
        .unwrap();
        let tx = store.db.transaction().unwrap();
        apply(&tx, &scope, &prepared, 10001).unwrap();
        tx.commit().unwrap();
        assert!(crate::events::task_current(&store.db, &task).unwrap());
        let utterance = crate::cloud::AsrUtterance {
            words: None,
            start_ms: 500,
            end_ms: 1000,
            text: "already submitted".into(),
            speaker: None,
        };
        assert_eq!(
            crate::events::publish_asr(&mut store.db, &task, &[utterance], 10002).unwrap(),
            1
        );
        let text: String = store
            .db
            .query_row("SELECT text FROM precise_segments", [], |row| row.get(0))
            .unwrap();
        assert_eq!(text, "already submitted");
    }

    #[test]
    fn raw_then_all_data_cannot_resurrect_speech_and_preserves_unselected_tails() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = crate::Store::new(Connection::open_in_memory().unwrap()).unwrap();
        audio(&store.db, directory.path(), "microphone");
        let raw = preview(
            &store.db,
            0,
            2000,
            EventSources::Microphone,
            CleanupMode::RawAudio,
            10_000,
        )
        .unwrap();
        let raw_scope = verified_scope(&store.db, raw.token, false, 10_000).unwrap();
        let raw_media = prepare_media(
            directory.path(),
            &raw_scope,
            originals(&store.db, &raw_scope).unwrap(),
        )
        .unwrap();
        let tx = store.db.transaction().unwrap();
        apply(&tx, &raw_scope, &raw_media, 10_001).unwrap();
        tx.commit().unwrap();
        let all = preview(
            &store.db,
            500,
            1500,
            EventSources::Microphone,
            CleanupMode::AllData,
            11_000,
        )
        .unwrap();
        let all_scope = verified_scope(&store.db, all.token, true, 11_000).unwrap();
        let all_media = prepare_media(
            directory.path(),
            &all_scope,
            originals(&store.db, &all_scope).unwrap(),
        )
        .unwrap();
        let tx = store.db.transaction().unwrap();
        apply(&tx, &all_scope, &all_media, 11_001).unwrap();
        tx.commit().unwrap();
        let intervals: Vec<(i64, i64)> = {
            let mut stmt = store
                .db
                .prepare(
                    "SELECT started_ms,ended_ms FROM audio_blocks
              WHERE speech_active=1 ORDER BY started_ms",
                )
                .unwrap();
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        assert_eq!(intervals, [(0, 500), (1500, 2000)]);
        crate::events::refresh_candidates(&mut store.db, 12_000, true).unwrap();
        let candidate_spans: Vec<(i64, i64)> = {
            let mut stmt = store
                .db
                .prepare(
                    "SELECT started_ms,ended_ms FROM candidate_windows
              ORDER BY started_ms",
                )
                .unwrap();
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        assert!(candidate_spans.iter().all(|(a, b)| *b <= 500 || *a >= 1500));
    }
}
