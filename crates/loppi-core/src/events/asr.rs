//! Event membership is mutable; a submitted recognition input never is.
use super::*;
use serde::{Deserialize, Serialize};

pub const VERSION: &str = "volc-event-silence-v4";
pub const WINDOW_MS: i64 = 20 * 60 * 1000;
const MAX_CONFIRMED_SILENCE_MS: i64 = 60 * 1000;
pub(super) const SETTLE_MS: i64 = 15 * 60 * 1000;
pub(super) const MISSING_GRACE_MS: i64 = 60_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Part {
    pub block_id: String,
    pub path: PathBuf,
    pub frames: usize,
    pub block_start: i64,
    pub start: i64,
    pub end: i64,
    pub offset: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Input {
    pub parts: Vec<Part>,
    pub duration_ms: i64,
}

pub fn init(db: &Connection) -> Result<(), String> {
    crate::storage::migrate(db, "event_asr_inputs_v1", "
        CREATE TABLE asr_inputs(task_id TEXT PRIMARY KEY REFERENCES cloud_tasks(id), specification TEXT NOT NULL);
        CREATE TABLE event_asr_state(event_id TEXT PRIMARY KEY REFERENCES named_events(id), planned_version TEXT);
        CREATE TABLE event_asr_refs(event_id TEXT NOT NULL REFERENCES named_events(id),task_id TEXT NOT NULL REFERENCES cloud_tasks(id),
          started_ms INTEGER NOT NULL,ended_ms INTEGER NOT NULL,PRIMARY KEY(event_id,task_id),CHECK(ended_ms>started_ms));
        CREATE INDEX event_asr_refs_task ON event_asr_refs(task_id);
        INSERT INTO event_asr_state SELECT id,printf('%d:%d:%d',source_mask,started_ms,ended_ms) FROM named_events WHERE deleted_ms IS NULL;
        INSERT INTO event_asr_refs SELECT e.id,t.id,max(e.started_ms,t.started_ms),min(e.ended_ms,t.ended_ms)
          FROM named_events e JOIN cloud_tasks t ON t.target_id=e.id AND t.target_kind='event' AND t.provider='asr'
          WHERE e.deleted_ms IS NULL AND t.state!='superseded' AND t.started_ms<e.ended_ms AND t.ended_ms>e.started_ms
          AND t.target_version=printf('%d:%d:%d',e.source_mask,e.started_ms,e.ended_ms);
        UPDATE event_asr_state SET planned_version=NULL WHERE event_id IN
          (SELECT r.event_id FROM event_asr_refs r JOIN cloud_tasks t ON t.id=r.task_id WHERE t.submit_attempts=0 AND t.state='pending');
        UPDATE cloud_tasks SET state='superseded' WHERE id IN
          (SELECT task_id FROM event_asr_refs) AND submit_attempts=0 AND state='pending';
        DELETE FROM event_asr_refs WHERE task_id IN(SELECT id FROM cloud_tasks WHERE state='superseded');
    ")?;
    // All content/identity readers see the current event membership while the
    // network worker and billing continue to use the original physical task.
    db.execute_batch("CREATE INDEX IF NOT EXISTS audio_blocks_analysis_failed_time
        ON audio_blocks(source,started_ms,ended_ms) WHERE retention_decision!='all_data'
          AND (analysis_state='failed' OR(analysis_state='pending' AND analysis_attempts>=3));
      DROP VIEW IF EXISTS transcript_tasks;
      CREATE VIEW transcript_tasks AS
      SELECT t.id,t.provider,'event' AS target_kind,e.id AS target_id,
        printf('%d:%d:%d',e.source_mask,e.started_ms,e.ended_ms) AS target_version,
        t.model_id,t.processor_version,max(r.started_ms,e.started_ms) AS started_ms,min(r.ended_ms,e.ended_ms) AS ended_ms,t.source,t.manual,t.state,
        t.attempts,t.submit_attempts,t.next_attempt_ms,t.remote_id,t.error_code,t.created_ms,t.updated_ms
      FROM event_asr_refs r JOIN named_events e ON e.id=r.event_id JOIN cloud_tasks t ON t.id=r.task_id
      WHERE e.deleted_ms IS NULL AND t.state!='superseded' AND r.started_ms<e.ended_ms AND r.ended_ms>e.started_ms
        AND ((t.source='microphone' AND e.source_mask&1!=0) OR(t.source='system' AND e.source_mask&2!=0))
      UNION ALL SELECT t.id,t.provider,t.target_kind,t.target_id,t.target_version,
        t.model_id,t.processor_version,t.started_ms,t.ended_ms,t.source,t.manual,t.state,
        t.attempts,t.submit_attempts,t.next_attempt_ms,t.remote_id,t.error_code,t.created_ms,t.updated_ms
      FROM cloud_tasks t WHERE t.target_kind!='event' OR NOT EXISTS
        (SELECT 1 FROM event_asr_state s WHERE s.event_id=t.target_id);")
        .map_err(|e|e.to_string())
}

pub fn input(db: &Connection, id: Uuid) -> Result<Option<Input>, String> {
    let value: Option<String> = db
        .query_row(
            "SELECT specification FROM asr_inputs WHERE task_id=?1",
            [id.to_string()],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    value
        .map(|v| serde_json::from_str(&v).map_err(|e| e.to_string()))
        .transpose()
}

/// A completed but unusable provider result cannot improve by querying its ID.
/// Keep uncertain transport failures on the original request instead.
pub fn rejected_result(error: &str) -> bool {
    // Retention-based publication rejection was removed. Query the original
    // result again instead of discarding usable text and charging for a rerun.
    if error == "provider_unmapped_timing_audio_coverage" {
        return false;
    }
    error == "provider_unmapped_timing"
        || error.starts_with("provider_unmapped_timing_")
        || error.starts_with("provider_invalid_utterance_")
        || matches!(
            error,
            "provider_invalid_timing"
                | "provider_invalid_utterance"
                | "provider_missing_utterances"
        )
}

pub(super) fn can_query_original(attempts: i64, error: Option<&str>) -> bool {
    attempts > 0
        && error != Some("provider_missing_submitted_task")
        && !error.is_some_and(rejected_result)
}

/// Explicitly replace only a failed physical request's current projections.
/// The original input, remote ID, usage and history remain immutable. Using the
/// current memberships handles split/merged events without rerunning siblings.
pub fn replan_failed(tx: &Transaction<'_>, id: Uuid, now: i64) -> Result<(), String> {
    replace_input(tx, id, now, true)
}

pub fn replan_unsent(db: &mut Connection, id: Uuid, now: i64) -> Result<(), String> {
    let tx = db.transaction().map_err(|e| e.to_string())?;
    replace_input(&tx, id, now, false)?;
    tx.commit().map_err(|e| e.to_string())
}

fn replace_input(tx: &Transaction<'_>, id: Uuid, now: i64, explicit: bool) -> Result<(), String> {
    let mut statement = tx.prepare("SELECT t.target_kind,t.target_id,t.target_version,t.started_ms,t.ended_ms,t.source,t.manual
        FROM transcript_tasks t WHERE t.id=?1 AND (?2 OR t.submit_attempts=0) AND (
          (t.target_kind='event' AND EXISTS(SELECT 1 FROM named_events e WHERE e.id=t.target_id
            AND e.deleted_ms IS NULL AND t.target_version=printf('%d:%d:%d',e.source_mask,e.started_ms,e.ended_ms)))
          OR (t.target_kind='range' AND EXISTS(SELECT 1 FROM manual_ranges m WHERE m.id=t.target_id
            AND t.target_version=cast(m.revision AS TEXT))))").map_err(|e| e.to_string())?;
    let targets = statement
        .query_map(params![id.to_string(), explicit], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, bool>(6)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    if targets.is_empty() {
        return Err("task is no longer current".into());
    }
    tx.execute(
        "UPDATE cloud_tasks SET state='superseded',updated_ms=?2 WHERE id=?1",
        params![id.to_string(), now],
    )
    .map_err(|e| e.to_string())?;
    let run = format!("{VERSION}:{}", Uuid::new_v4());
    for (kind, target, version, start, end, source, manual) in targets {
        let retained: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM audio_blocks WHERE source=?1 AND media_path IS NOT NULL
             AND started_ms<?3 AND ended_ms>?2)",
            params![source,start,end], |r| r.get(0),
        ).map_err(|e| e.to_string())?;
        if explicit && !retained {
            // Never commit half of a shared task's replacement.
            return Err("audio_unavailable".into());
        }
        // Zero new requests can mean a successful sibling already covers this
        // projection. Do not confuse new-work count with audio availability.
        plan(
            tx,
            &kind,
            &target,
            &version,
            start,
            end,
            source_bit(&source),
            explicit || manual,
            now,
            &run,
        )?;
    }
    Ok(())
}

// A task's wall-clock interval may include silence or gaps. Use the same
// clipped physical spans for planning and for retiring obsolete failures.
fn input_spans(db: &Connection, id: &str, a: i64, b: i64) -> Result<Vec<(i64, i64)>, String> {
    Ok(
        match input(db, Uuid::parse_str(id).map_err(|e| e.to_string())?)? {
            Some(spec) => spec
                .parts
                .iter()
                .map(|p| (p.start.max(a), p.end.min(b)))
                .filter(|(a, b)| b > a)
                .collect(),
            None => vec![(a, b)],
        },
    )
}

fn covers(spans: &[(i64, i64)], mut from: i64, to: i64) -> bool {
    for &(start, end) in spans {
        if start > from {
            break;
        }
        from = from.max(end);
        if from >= to {
            return true;
        }
    }
    false
}

pub(super) fn covered_failures(
    db: &Connection,
    kind: &str,
    id: &str,
    version: &str,
) -> Result<std::collections::HashSet<String>, String> {
    failures_covered_by(db, kind, id, version, false)
}

fn failures_covered_by(
    db: &Connection,
    kind: &str,
    id: &str,
    version: &str,
    include_retained_audio: bool,
) -> Result<std::collections::HashSet<String>, String> {
    let mut stmt = db
        .prepare(
            "SELECT id,source,started_ms,ended_ms,state FROM transcript_tasks
        WHERE target_kind=?1 AND target_id=?2 AND target_version=?3 AND provider='asr'
          AND state IN ('failed','complete') ORDER BY state='failed' DESC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![kind, id, version], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut failed = Vec::new();
    let mut complete = std::collections::HashMap::new();
    for row in rows {
        let (key, source, a, b, state) = row.map_err(|e| e.to_string())?;
        if state == "failed" {
            let parts = input_spans(db, &key, a, b)?;
            if include_retained_audio {
                // Audio on an already transcribed span cannot repair a missing tail.
                let mut blocks = db
                    .prepare(
                        "SELECT started_ms,ended_ms FROM audio_blocks
                    WHERE source=?1 AND media_path IS NOT NULL AND started_ms<?3 AND ended_ms>?2",
                    )
                    .map_err(|e| e.to_string())?;
                let spans = complete.entry(source.clone()).or_insert_with(Vec::new);
                for block in blocks
                    .query_map(params![source, a, b], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(|e| e.to_string())?
                {
                    spans.push(block.map_err(|e| e.to_string())?);
                }
            }
            failed.push((key, source, parts));
        } else if failed.is_empty() {
            break;
        } else {
            complete
                .entry(source)
                .or_insert_with(Vec::new)
                .extend(input_spans(db, &key, a, b)?);
        }
    }
    for spans in complete.values_mut() {
        spans.sort_unstable();
    }
    Ok(failed
        .into_iter()
        .filter_map(|(key, source, parts)| {
            let spans = complete.get(&source)?;
            (!parts.is_empty() && parts.iter().all(|&(a, b)| covers(spans, a, b))).then_some(key)
        })
        .collect())
}

pub(super) enum CoverageRepair {
    Retry(Uuid),
    Replace(Uuid, Option<(i64, i64)>),
}

pub(super) fn recoverable_coverage(
    db: &Connection,
    kind: &str,
    id: &str,
    version: &str,
) -> Result<Vec<CoverageRepair>, String> {
    let mut stmt = db.prepare(&format!(
        "WITH children AS (
           SELECT t.id,t.state,t.source,t.started_ms,t.ended_ms,t.submit_attempts,t.error_code,
              count(p.id) AS segment_count,
              max(trim(p.text,{TEXT_WHITESPACE})!='' OR trim({PRECISE_BODY},{TEXT_WHITESPACE})!='') AS physical_text,
              max(trim({PRECISE_BODY},{TEXT_WHITESPACE})!='')
                  FILTER(WHERE p.started_ms>=t.started_ms AND p.ended_ms<=t.ended_ms) AS has_text,
              min(p.started_ms) FILTER(WHERE p.started_ms>=t.started_ms AND p.ended_ms<=t.ended_ms) AS first_text,
              max(p.ended_ms) FILTER(WHERE p.started_ms>=t.started_ms AND p.ended_ms<=t.ended_ms) AS last_text,
              max(trim({PRECISE_BODY},{TEXT_WHITESPACE})!='')
                  FILTER(WHERE p.started_ms<t.started_ms AND p.ended_ms>t.started_ms) AS left_clip,
              max(trim({PRECISE_BODY},{TEXT_WHITESPACE})!='')
                  FILTER(WHERE p.ended_ms>t.ended_ms AND p.started_ms<t.ended_ms) AS right_clip
           FROM transcript_tasks t LEFT JOIN precise_segments p ON p.task_id=t.id
           WHERE t.target_kind=?1 AND t.target_id=?2 AND t.target_version=?3
             AND t.state IN ('failed','complete')
           GROUP BY t.id,t.started_ms,t.ended_ms
         ), repairs AS (
           SELECT *, coalesce(left_clip OR right_clip,0) AS clipped,
             CASE WHEN left_clip THEN first_text ELSE started_ms END AS keep_from,
             CASE WHEN right_clip THEN last_text ELSE ended_ms END AS keep_to
           FROM children
         )
         SELECT r.id,r.state='complete' AND r.clipped,r.keep_from,r.keep_to,
            r.state='failed',r.submit_attempts,r.error_code,
            EXISTS(SELECT 1 FROM audio_blocks b WHERE b.media_path IS NOT NULL AND b.source=r.source
              AND b.started_ms<r.ended_ms AND b.ended_ms>r.started_ms
              AND (NOT r.clipped OR r.first_text IS NULL OR b.started_ms<r.keep_from OR b.ended_ms>r.keep_to)),
            (r.state='complete' AND r.segment_count>0 AND NOT r.physical_text)
              OR (?1='event' AND (original.target_kind!='event' OR original.target_id!=?2
                    OR original.started_ms<r.started_ms OR original.ended_ms>r.ended_ms))
         FROM repairs r JOIN cloud_tasks original ON original.id=r.id
         -- A completed empty window already covers its audio. Offer to retry it
         -- only when the current scope has no visible transcript at all.
         -- Prefer reusing an empty task over replacing a physical result.
         WHERE (r.state='failed' OR ((r.segment_count=0 OR (NOT r.physical_text AND NOT EXISTS(
           SELECT 1 FROM children c JOIN audio_blocks b ON b.source=c.source AND b.media_path IS NOT NULL
             AND b.started_ms<c.ended_ms AND b.ended_ms>c.started_ms
             WHERE c.state='complete' AND c.segment_count=0)))
           AND NOT EXISTS(
           SELECT 1 FROM children WHERE state='complete' AND has_text
         )) OR (?1='event' AND r.clipped
           AND (r.first_text IS NULL OR NOT EXISTS(SELECT 1 FROM precise_segments p WHERE p.task_id=r.id
             AND p.started_ms<r.keep_to AND p.ended_ms>r.keep_from
             AND (p.started_ms<r.keep_from OR p.ended_ms>r.keep_to)))))
         ORDER BY r.id"
    )).map_err(|error| error.to_string())?;
    let rows = stmt
        .query_map(params![kind, id, version], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, bool>(1)?,
                row.get::<_, Option<i64>>(2)?
                    .zip(row.get::<_, Option<i64>>(3)?),
                row.get::<_, bool>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, bool>(7)?,
                row.get::<_, bool>(8)?,
            ))
        })
        .map_err(|error| error.to_string())?;
    let mut repairs = Vec::new();
    let mut covered = None;
    let mut repairable = None;
    for row in rows {
        let (key, clipped, keep, failed, attempts, error, retained, replace_input) =
            row.map_err(|error| error.to_string())?;
        let query_original = failed && can_query_original(attempts, error.as_deref());
        if failed {
            if covered.is_none() {
                covered = Some(covered_failures(db, kind, id, version)?);
            }
            if covered.as_ref().is_some_and(|set| set.contains(&key)) {
                continue;
            }
            if !query_original {
                if repairable.is_none() {
                    repairable = Some(failures_covered_by(db, kind, id, version, true)?);
                }
                if !repairable.as_ref().is_some_and(|set| set.contains(&key)) {
                    // Retrying a different track cannot make this workflow ready.
                    return Ok(Vec::new());
                }
            }
        } else if !retained {
            continue;
        }
        let task = Uuid::parse_str(&key).map_err(|error| error.to_string())?;
        // Requerying needs no audio. A fresh upload must stay within this
        // projection and cannot reset a shared owner's request or sentences.
        repairs.push(if clipped {
            CoverageRepair::Replace(task, keep)
        } else if !query_original
            && (replace_input
                || (kind == "event" && failed && error.as_deref().is_some_and(rejected_result)))
        {
            CoverageRepair::Replace(task, None)
        } else {
            CoverageRepair::Retry(task)
        });
    }
    Ok(repairs)
}

pub(super) fn replace_event_coverage(
    tx: &Transaction<'_>,
    event_id: &str,
    (start, end, mask): (i64, i64, i64),
    tasks: &[(Uuid, Option<(i64, i64)>)],
    now: i64,
) -> Result<(), String> {
    for (task, keep) in tasks {
        if let Some((from, to)) = keep {
            tx.execute(
                "UPDATE event_asr_refs SET started_ms=?3,ended_ms=?4 WHERE event_id=?1 AND task_id=?2",
                params![event_id, task.to_string(), from, to],
            )
        } else {
            tx.execute(
                "DELETE FROM event_asr_refs WHERE event_id=?1 AND task_id=?2",
                params![event_id, task.to_string()],
            )
        }
        .map_err(|error| error.to_string())?;
    }
    // The retained span keeps all previously visible text and its corrections.
    // The existing ASR planner submits only audio without a covering reference.
    plan_event(
        tx,
        event_id,
        &asr_version(mask, start, end),
        start,
        end,
        mask,
        true,
        now,
        &format!("{}:{}", VERSION, Uuid::new_v4()),
    )?;
    Ok(())
}

pub(super) fn precise_ready(
    db: &Connection,
    kind: &str,
    id: &str,
    version: &str,
    (start, end, mask): (i64, i64, i64),
) -> Result<bool, String> {
    let state = if kind == "event" {
        event_state(db, id, version)?
    } else {
        manual_range_state(
            db,
            id,
            version.parse::<i64>().map_err(|error| error.to_string())?,
        )?
    };
    if !matches!(state.as_str(), "transcribed" | "partial_transcript") {
        return Ok(false);
    }
    if state == "partial_transcript" && !recoverable_coverage(db, kind, id, version)?.is_empty() {
        return Ok(false);
    }
    usable_precise_text(db, kind, id, version, (start, end, mask))
}

pub(super) fn usable_precise_text(
    db: &Connection,
    kind: &str,
    id: &str,
    version: &str,
    (start, end, mask): (i64, i64, i64),
) -> Result<bool, String> {
    db.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM precise_segments p JOIN transcript_tasks t
           ON t.id=p.task_id AND p.started_ms>=t.started_ms AND p.ended_ms<=t.ended_ms
         WHERE t.target_kind=?1 AND t.target_id=?2 AND t.target_version=?3 AND t.state='complete'
           AND p.started_ms>=?4 AND p.ended_ms<=?5 AND trim({PRECISE_BODY},{TEXT_WHITESPACE})!=''
           AND ((p.source='microphone' AND ?6&1!=0) OR (p.source='system' AND ?6&2!=0)))"
        ),
        params![kind, id, version, start, end, mask],
        |row| row.get(0),
    )
    .map_err(|error| error.to_string())
}

pub fn schedule(
    tx: &Transaction<'_>,
    kind: &str,
    target: &str,
    version: &str,
    start: i64,
    end: i64,
    mask: i64,
    manual: bool,
    now: i64,
    processor: &str,
) -> Result<usize, String> {
    if kind == "event" {
        tx.execute("INSERT INTO event_asr_state(event_id,planned_version) VALUES(?1,NULL) ON CONFLICT(event_id) DO UPDATE SET planned_version=NULL",[target]).map_err(|e|e.to_string())?;
        // Keep historical membership even when a boundary temporarily excludes
        // it. The view clips current applicability; reverting must not repay.
        cancel_orphans(tx, now)?;
        if !manual {
            return Ok(0);
        }
    }
    if kind == "event" {
        return plan_event(
            tx, target, version, start, end, mask, manual, now, processor,
        );
    }
    plan(
        tx, kind, target, version, start, end, mask, manual, now, processor,
    )
}

pub(super) fn plan_event(
    tx: &Transaction<'_>,
    id: &str,
    version: &str,
    start: i64,
    end: i64,
    mask: i64,
    manual: bool,
    now: i64,
    processor: &str,
) -> Result<usize, String> {
    let count = plan(
        tx, "event", id, version, start, end, mask, manual, now, processor,
    )?;
    tx.execute(
        "UPDATE event_asr_state SET planned_version=?2 WHERE event_id=?1",
        params![id, version],
    )
    .map_err(|e| e.to_string())?;
    Ok(count)
}

/// Projection and scheduling must agree on the same next-event horizon.
/// Only work that can still advance delays planning; failures remain local facts.
pub fn settling_state(
    db: &Connection,
    id: &str,
    start: i64,
    end: i64,
    mask: i64,
) -> Result<Option<&'static str>, String> {
    let horizon:i64=db.query_row("SELECT min(?1,coalesce(min(started_ms),?1)) FROM named_events WHERE deleted_ms IS NULL AND id!=?2 AND started_ms>=?3 AND source_mask&?4=?4",params![end+SETTLE_MS,id,end,mask],|r|r.get(0)).map_err(|e|e.to_string())?;
    let busy: bool=db.query_row("SELECT EXISTS(SELECT 1 FROM audio_blocks b WHERE b.started_ms<?3 AND b.ended_ms>?2
          AND ((b.source='microphone' AND ?4&1!=0) OR (b.source='system' AND ?4&2!=0))
          AND (b.analysis_state IN('processing','sealing') OR (b.analysis_state='pending' AND b.analysis_attempts<3) OR (b.analysis_state='complete' AND b.retention_decision='pending_vad_v2')))
          OR EXISTS(SELECT 1 FROM coarse_jobs WHERE started_ms<?3 AND ended_ms>?2 AND state IN('pending','processing') AND ((source='microphone' AND ?4&1!=0) OR(source='system' AND ?4&2!=0)))
          OR EXISTS(SELECT 1 FROM candidate_windows WHERE started_ms<?3 AND ended_ms>?2 AND state IN('pending','processing'))
          OR EXISTS(SELECT 1 FROM coarse_segments c WHERE c.started_ms<?3 AND c.ended_ms>?5
             AND ((c.source='microphone' AND ?4&1!=0) OR (c.source='system' AND ?4&2!=0))
             AND NOT EXISTS(SELECT 1 FROM candidate_windows w WHERE w.state IN('complete','failed') AND w.error_code IS NOT 'data_cleared' AND w.started_ms<=c.started_ms AND w.ended_ms>=c.ended_ms)
             AND NOT EXISTS(SELECT 1 FROM named_events n WHERE n.deleted_ms IS NULL AND n.id!=?1
                AND n.started_ms<=c.started_ms AND n.ended_ms>=c.ended_ms
                AND ((c.source='microphone' AND n.source_mask&1!=0) OR (c.source='system' AND n.source_mask&2!=0))))",
          params![id,start,horizon,mask,end],|r|r.get(0)).map_err(|e|e.to_string())?;
    if !busy {
        return Ok(None);
    }
    Ok(Some("settling_asr"))
}

/// Terminal local failures are independent of cloud transcription progress.
/// Use the displayed interval, not the planner's next-event settling horizon.
pub fn local_analysis_failures(
    db: &Connection,
    start: i64,
    end: i64,
    mask: i64,
) -> Result<u32, String> {
    db.query_row(
        "SELECT (SELECT count(*) FROM audio_blocks INDEXED BY audio_blocks_analysis_failed_time WHERE started_ms<?2 AND ended_ms>?1
          AND retention_decision!='all_data'
          AND source IN (CASE WHEN ?3&1!=0 THEN 'microphone' END,CASE WHEN ?3&2!=0 THEN 'system' END)
          AND (analysis_state='failed' OR(analysis_state='pending' AND analysis_attempts>=3)))
          + (SELECT count(*) FROM coarse_jobs INDEXED BY coarse_jobs_failed_time WHERE started_ms<?2 AND ended_ms>?1 AND state='failed'
          AND source IN (CASE WHEN ?3&1!=0 THEN 'microphone' END,CASE WHEN ?3&2!=0 THEN 'system' END))",
        params![start, end, mask],
        |r| r.get(0),
    )
    .map_err(|e| e.to_string())
}

pub fn refresh(db: &mut Connection, now: i64) -> Result<(), String> {
    let tx = db.transaction().map_err(|e| e.to_string())?;
    workflow::judge_due(&tx, now)?;
    let cutover = super::recovery_cutover(&tx, loppi_protocol::CloudProvider::Asr)?;
    let events = {
        let mut stmt=tx.prepare("SELECT e.id,e.started_ms,e.ended_ms,e.source_mask FROM named_events e JOIN event_asr_state s ON s.event_id=e.id
        WHERE e.deleted_ms IS NULL AND coalesce(s.planned_version,'')!=printf('%d:%d:%d',e.source_mask,e.started_ms,e.ended_ms)
        AND (NOT EXISTS(SELECT 1 FROM event_workflow w WHERE w.event_id=e.id AND
        (w.auto_asr=0 OR coalesce(w.decided_version,'')<>printf('%d:%d:%d',e.source_mask,e.started_ms,e.ended_ms)))
        OR EXISTS(SELECT 1 FROM event_asr_refs r JOIN cloud_tasks t ON t.id=r.task_id
           WHERE r.event_id=e.id AND t.manual=1 AND t.state!='superseded'
             AND t.target_kind='event' AND t.target_id=e.id
             AND t.target_version=printf('%d:%d:%d',e.source_mask,e.started_ms,e.ended_ms)))
        AND (e.completed_ms IS NOT NULL OR e.ended_ms<=?1 OR EXISTS(SELECT 1 FROM named_events n WHERE n.deleted_ms IS NULL AND n.started_ms>=e.ended_ms AND n.started_ms<=?2 AND n.source_mask&e.source_mask=e.source_mask)) ORDER BY (?3 IS NOT NULL AND e.ended_ms>=?3) DESC,e.ended_ms").map_err(|e|e.to_string())?;
        stmt.query_map(params![now - SETTLE_MS, now, cutover], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?
    };
    let mut planned = 0;
    for (id, start, end, mask) in events {
        if completion::completed_at(&tx, &id)?.is_none()
            && settling_state(&tx, &id, start, end, mask)?.is_some()
        {
            continue;
        }
        planned += 1;
        let version = asr_version(mask, start, end);
        plan_event(&tx, &id, &version, start, end, mask, false, now, VERSION)?;
        if planned >= 32 {
            break;
        }
    }
    tx.commit().map_err(|e| e.to_string())
}

fn planned_spans(
    db: &Connection,
    kind: &str,
    target: &str,
    version: &str,
    source: &str,
) -> Result<Vec<(i64, i64)>, String> {
    let mut covered = Vec::new();
    let mut stmt=db.prepare("SELECT t.id,t.started_ms,t.ended_ms FROM transcript_tasks t WHERE provider='asr' AND target_kind=?1 AND target_id=?2 AND target_version=?3
           AND source=?4 AND state!='superseded' ORDER BY started_ms").map_err(|e|e.to_string())?;
    for row in stmt
        .query_map(params![kind, target, version, source], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?
    {
        let (id, a, b) = row.map_err(|e| e.to_string())?;
        covered.extend(input_spans(db, &id, a, b)?);
    }
    covered.sort_unstable();

    Ok(covered)
}

// An inherited range may be shorter than the new event. It grants read
// access to its text, never permission to submit the remainder.
pub(super) fn has_unplanned_audio(
    db: &Connection,
    id: &str,
    version: &str,
) -> Result<bool, String> {
    let mut stmt=db.prepare("SELECT b.source,max(e.started_ms,b.started_ms),min(e.ended_ms,b.ended_ms)
        FROM named_events e JOIN audio_blocks b INDEXED BY audio_blocks_source_end
          ON b.started_ms<e.ended_ms AND b.ended_ms>e.started_ms
        WHERE e.id=?1 AND b.media_path IS NOT NULL AND b.source IN (
          CASE WHEN e.source_mask&1!=0 THEN 'microphone' END, CASE WHEN e.source_mask&2!=0 THEN 'system' END)
        ORDER BY b.source,b.started_ms").map_err(|e|e.to_string())?;
    let blocks = stmt
        .query_map([id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut current = String::new();
    let mut spans = Vec::new();
    let mut index = 0;
    for block in blocks {
        let (source, a, b) = block.map_err(|e| e.to_string())?;
        if source != current {
            spans = planned_spans(db, "event", id, version, &source)?;
            current = source;
            index = 0;
        }
        while index < spans.len() && spans[index].1 <= a {
            index += 1;
        }
        if !covers(&spans[index..], a, b) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn plan(
    tx: &Transaction<'_>,
    kind: &str,
    target: &str,
    version: &str,
    start: i64,
    end: i64,
    mask: i64,
    manual: bool,
    now: i64,
    processor: &str,
) -> Result<usize, String> {
    let mut count = 0;
    for source in ["microphone", "system"] {
        if source_bit(source) & mask == 0 {
            continue;
        }
        let covered = planned_spans(tx, kind, target, version, source)?;
        let mut covered = covered.into_iter().peekable();
        let mut stmt=tx.prepare("SELECT id,started_ms,ended_ms,frames,media_path FROM audio_blocks WHERE source=?1 AND media_path IS NOT NULL AND started_ms<?3 AND ended_ms>?2 ORDER BY started_ms,id").map_err(|e|e.to_string())?;
        let blocks = stmt
            .query_map(params![source, start, end], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)? as usize,
                    r.get::<_, String>(4)?,
                ))
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        let mut parts: Vec<Part> = Vec::new();
        let mut duration = 0;
        let mut source_cursor = start;
        for (id, a, b, frames, path) in blocks {
            let mut from = a.max(start).max(source_cursor);
            let to = b.min(end);
            source_cursor = source_cursor.max(to);
            let mut spans = Vec::new();
            while from < to {
                let Some(&(covered_start, covered_end)) = covered.peek() else {
                    break;
                };
                if covered_start >= to {
                    break;
                }
                if covered_start > from {
                    spans.push((from, covered_start));
                }
                from = from.max(covered_end);
                if covered_end > to {
                    break; // This coverage can also intersect the next block.
                }
                covered.next();
            }
            if from < to {
                spans.push((from, to));
            }
            for (from, to) in spans {
                let gap = parts.last().map(|p| from - p.end).unwrap_or(0).max(0);
                // A synthetic separator does not make provider word timing
                // invertible: a single word can span multiple source runs.
                // Preserve the entire real pause. Only positively established
                // no-speech coverage may bridge a missing-media interval.
                let can_join = gap == 0 || confirmed_silence(tx, source, from - gap, from)?;
                let encoded_gap = gap;
                if !parts.is_empty()
                    && (!can_join || duration + encoded_gap + to - from > WINDOW_MS)
                {
                    save(
                        tx, kind, target, version, source, manual, now, processor, &parts, duration,
                    )?;
                    count += 1;
                    parts.clear();
                    duration = 0;
                }
                if !parts.is_empty() {
                    duration += encoded_gap;
                }
                parts.push(Part {
                    block_id: id.clone(),
                    path: PathBuf::from(&path),
                    frames,
                    block_start: a,
                    start: from,
                    end: to,
                    offset: duration,
                });
                duration += to - from;
            }
        }
        if !parts.is_empty() {
            save(
                tx, kind, target, version, source, manual, now, processor, &parts, duration,
            )?;
            count += 1;
        }
    }
    Ok(count)
}

fn confirmed_silence(db: &Connection, source: &str, start: i64, end: i64) -> Result<bool, String> {
    if end - start > MAX_CONFIRMED_SILENCE_MS {
        return Ok(false);
    }
    let forbidden: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM media_gaps WHERE source=?1
           AND started_ms<?3 AND coalesce(ended_ms,?3)>?2)
         OR EXISTS(SELECT 1 FROM clear_ranges WHERE from_ms<?3 AND to_ms>?2
           AND mode IN ('all_data','raw_audio')
           AND source_mask & ?4 != 0)",
            params![source, start, end, source_bit(source)],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if forbidden {
        return Ok(false);
    }
    // Millisecond timestamps are rounded independently, but source samples
    // identify an actual continuous boundary. Never bridge another session or
    // a missing sample just because its wall-clock gap looks small.
    if end - start <= 10 {
        return contiguous_clock_edge(db, source, start, end);
    }
    let mut stmt = db
        .prepare(
            "SELECT started_ms,ended_ms FROM audio_blocks WHERE source=?1
           AND started_ms<?3 AND ended_ms>?2
           AND media_path IS NULL
           AND retention_decision IN ('discard_no_speech_v2','discard_digital_silence_v1')
           ORDER BY started_ms,ended_ms",
        )
        .map_err(|e| e.to_string())?;
    let spans = stmt
        .query_map(params![source, start, end], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })
        .map_err(|e| e.to_string())?;
    let mut covered = start;
    for span in spans {
        let (a, b) = span.map_err(|e| e.to_string())?;
        if a > covered && !contiguous_clock_edge(db, source, covered, a)? {
            return Ok(false);
        }
        covered = covered.max(b);
        if covered >= end {
            return Ok(true);
        }
    }
    contiguous_clock_edge(db, source, covered, end)
}

fn contiguous_clock_edge(
    db: &Connection,
    source: &str,
    start: i64,
    end: i64,
) -> Result<bool, String> {
    if end <= start || end - start > 10 {
        return Ok(false);
    }
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM audio_blocks a JOIN audio_blocks b
         ON b.session_id=a.session_id AND b.sample_start=a.sample_start+a.frames
         WHERE a.source=?1 AND b.source=?1 AND a.ended_ms=?2 AND b.started_ms=?3)",
        params![source, start, end],
        |r| r.get(0),
    )
    .map_err(|e| e.to_string())
}

fn save(
    tx: &Transaction<'_>,
    kind: &str,
    target: &str,
    version: &str,
    source: &str,
    manual: bool,
    now: i64,
    processor: &str,
    parts: &[Part],
    duration: i64,
) -> Result<(), String> {
    let start = parts.first().ok_or("empty asr plan")?.start;
    let end = parts.last().unwrap().end;
    insert_task(
        tx,
        "asr",
        kind,
        target,
        version,
        start,
        end,
        Some(source),
        manual,
        now,
        processor,
    )?;
    let id:String=tx.query_row("SELECT id FROM cloud_tasks WHERE provider='asr' AND target_kind=?1 AND target_id=?2 AND target_version=?3 AND started_ms=?4 AND ended_ms=?5 AND source=?6 AND processor_version=?7",params![kind,target,version,start,end,source,processor],|r|r.get(0)).map_err(|e|e.to_string())?;
    let json = serde_json::to_string(&Input {
        parts: parts.to_vec(),
        duration_ms: duration,
    })
    .map_err(|e| e.to_string())?;
    tx.execute(
        "INSERT OR IGNORE INTO asr_inputs VALUES(?1,?2)",
        params![id, json],
    )
    .map_err(|e| e.to_string())?;
    if kind == "event" {
        tx.execute(
            "INSERT OR IGNORE INTO event_asr_refs VALUES(?1,?2,?3,?4)",
            params![target, id, start, end],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn inherit(tx: &Transaction<'_>, old: &str, new: &str) -> Result<(), String> {
    // Inherit the original recognition history, not the child's initial crop.
    // Current applicability is clipped by transcript_tasks. A later extension
    // can then reuse even a completed task wholly outside the initial child.
    tx.execute("INSERT INTO event_asr_refs SELECT ?2,r.task_id,r.started_ms,r.ended_ms
      FROM event_asr_refs r JOIN cloud_tasks t ON t.id=r.task_id WHERE r.event_id=?1 AND t.state!='superseded'
      ON CONFLICT(event_id,task_id) DO UPDATE SET started_ms=min(event_asr_refs.started_ms,excluded.started_ms),ended_ms=max(event_asr_refs.ended_ms,excluded.ended_ms)",params![old,new]).map_err(|e|e.to_string())?;
    Ok(())
}

/// Share existing physical recognition, including manual ranges, with a new event.
pub fn inherit_coverage(
    tx: &Transaction<'_>,
    event: &str,
    start: i64,
    end: i64,
    mask: i64,
) -> Result<(), String> {
    tx.execute("INSERT INTO event_asr_refs SELECT ?1,t.id,t.started_ms,t.ended_ms FROM transcript_tasks t WHERE t.provider='asr' AND t.state!='superseded' AND t.started_ms<?3 AND t.ended_ms>?2 AND ((t.source='microphone' AND ?4&1!=0) OR(t.source='system' AND ?4&2!=0)) AND (t.target_kind='event' OR(t.target_kind='range' AND EXISTS(SELECT 1 FROM manual_ranges m WHERE m.id=t.target_id AND t.target_version=cast(m.revision AS TEXT)))) ON CONFLICT(event_id,task_id) DO UPDATE SET started_ms=min(event_asr_refs.started_ms,excluded.started_ms),ended_ms=max(event_asr_refs.ended_ms,excluded.ended_ms)",params![event,start,end,mask]).map_err(|e|e.to_string())?;
    Ok(())
}

pub fn current(db: &Connection, task: &CloudTask) -> Result<Option<bool>, String> {
    if task.target_kind != "event" || task.provider != CloudProvider::Asr {
        return Ok(None);
    }
    let managed: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM event_asr_state WHERE event_id=?1)",
            [&task.target_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if !managed {
        return Ok(None);
    }
    let active: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM event_asr_refs r JOIN named_events e ON e.id=r.event_id
      WHERE r.task_id=?1 AND e.deleted_ms IS NULL AND r.started_ms<e.ended_ms AND r.ended_ms>e.started_ms
      AND ((?2='microphone' AND e.source_mask&1!=0) OR(?2='system' AND e.source_mask&2!=0)))",
            params![task.id.to_string(),task.source],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    Ok(Some(active))
}

/// Current event/range views authorize source samples. Physical inputs remain
/// immutable for remote queries and result mapping after the event is edited.
pub fn upload_allowed(
    db: &Connection,
    task: &CloudTask,
    input: Option<&Input>,
) -> Result<bool, String> {
    let Some(source) = task.source.as_deref() else {
        return Ok(false);
    };
    let mask = source_bit(source);
    let cleared: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM clear_ranges c JOIN cloud_tasks t ON t.id=?1
           WHERE c.source_mask&?2!=0 AND c.committed_ms>=t.created_ms
             AND c.from_ms<t.ended_ms AND c.to_ms>t.started_ms)",
            params![task.id.to_string(), mask],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if cleared {
        return Ok(false);
    }
    let mut stmt = db.prepare(
        "SELECT max(t.started_ms,coalesce(e.started_ms,m.started_ms)),
                min(t.ended_ms,coalesce(e.ended_ms,m.ended_ms))
           FROM transcript_tasks t
           LEFT JOIN named_events e ON t.target_kind='event' AND e.id=t.target_id
                AND e.deleted_ms IS NULL AND t.target_version=printf('%d:%d:%d',e.source_mask,e.started_ms,e.ended_ms)
           LEFT JOIN manual_ranges m ON t.target_kind='range' AND m.id=t.target_id
                AND t.target_version=cast(m.revision AS TEXT)
           WHERE t.id=?1 AND coalesce(e.source_mask,m.source_mask,0)&?2!=0
           ORDER BY 1,2",
    ).map_err(|e| e.to_string())?;
    let spans = stmt
        .query_map(params![task.id.to_string(), mask], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(match input {
        Some(input) => {
            !input.parts.is_empty() && input.parts.iter().all(|p| covers(&spans, p.start, p.end))
        }
        None => covers(&spans, task.start, task.end),
    })
}

/// A provider Missing response only describes the connection that queried it.
pub fn can_send_after_missing(
    db: &Connection,
    task: &CloudTask,
    connection: &str,
    now: i64,
) -> Result<bool, String> {
    if task.submit_attempts == 0 {
        return Ok(true);
    }
    if now.saturating_sub(task.updated_ms) < MISSING_GRACE_MS {
        return Ok(false);
    }
    if !crate::usage::recorded_asr_submission(db, task.id, task.remote_id, connection)? {
        return Err("asr_submit_account_unverified".into());
    }
    if task.submit_attempts >= 2 {
        return Err("provider_missing_submitted_task".into());
    }
    Ok(true)
}

/// Cleanup can replace a physical block without changing the selected samples.
/// Resolve those immutable source-clock ranges against the current media owner;
/// the persisted upload clock and the result mapping never change.
pub fn resolve_media(input: &Input, media: &[AudioPart]) -> Result<Input, String> {
    let mut parts = Vec::new();
    for original in &input.parts {
        let mut cursor = original.start;
        for block in media {
            let a = cursor.max(block.start);
            let b = original.end.min(block.end);
            if b <= a {
                continue;
            }
            if a > cursor + 10 {
                return Err("ASR source audio unavailable".into());
            }
            parts.push(Part {
                block_id: original.block_id.clone(),
                path: block.path.clone(),
                frames: block.frames,
                block_start: block.start,
                start: a,
                end: b,
                offset: original.offset + a - original.start,
            });
            cursor = b;
            if cursor >= original.end {
                break;
            }
        }
        if cursor + 10 < original.end {
            return Err("ASR source audio unavailable".into());
        }
    }
    Ok(Input {
        parts,
        duration_ms: input.duration_ms,
    })
}

pub fn assemble(directory: &Path, input: &Input) -> Result<Vec<u8>, String> {
    if input.duration_ms <= 0 || input.duration_ms > WINDOW_MS {
        return Err("ASR task duration invalid".into());
    }
    let scratch = tempfile::Builder::new()
        .prefix(".asr-ogg-")
        .rand_bytes(12)
        .tempdir_in(directory)
        .map_err(|e| e.to_string())?;
    let mut encoded = crate::media::OpusBlock::create(scratch.path(), Uuid::new_v4())?;
    // At most one ten-second slab and one original block are decoded at once.
    let mut chunk = 0;
    while chunk < input.duration_ms {
        let end = (chunk + 10_000).min(input.duration_ms);
        let mut pcm = vec![0.0; ((end - chunk) * 48) as usize];
        for part in &input.parts {
            let a = part.offset.max(chunk);
            let b = (part.offset + part.end - part.start).min(end);
            if b <= a {
                continue;
            }
            if part.path.components().count() != 3
                || part
                    .path
                    .components()
                    .next()
                    .is_none_or(|c| c.as_os_str() != "media")
                || part.path.extension().is_none_or(|e| e != "opus")
                || part.frames == 0
                || part.frames > 48_000 * 11
            {
                return Err("invalid media manifest".into());
            }
            let audio = crate::media::decode_block(&directory.join(&part.path), part.frames)?;
            let offset = ((part.start - part.block_start + a - part.offset) * 48) as usize;
            let n = ((b - a) * 48) as usize;
            let dst = ((a - chunk) * 48) as usize;
            if offset + n > audio.len() {
                return Err("ASR source audio unavailable".into());
            }
            pcm[dst..dst + n].copy_from_slice(&audio[offset..offset + n]);
        }
        for frame in pcm.chunks(960) {
            encoded.push(frame)?;
        }
        chunk = end;
    }
    let file = encoded.seal()?;
    if file.bytes > 10_000_000 {
        return Err("asr_audio_size".into());
    }
    std::fs::read(file.path).map_err(|e| e.to_string())
}

// A run is a linear part of the request clock, including ordinary short pauses.
fn runs(input: &Input) -> Vec<(i64, i64, i64)> {
    let mut output: Vec<(i64, i64, i64)> = Vec::new();
    for p in &input.parts {
        let delta = p.start - p.offset;
        if let Some(last) = output.last_mut() {
            if (last.2 - delta).abs() <= 10 {
                last.1 = p.offset + p.end - p.start;
                continue;
            }
        }
        output.push((p.offset, p.offset + p.end - p.start, delta));
    }
    output
}

pub fn map(
    input: &Input,
    items: &[crate::cloud::AsrUtterance],
) -> Result<Vec<crate::cloud::AsrUtterance>, String> {
    let runs = runs(input);
    let mut output = Vec::new();
    for item in items {
        if item.start_ms < 0 || item.end_ms > input.duration_ms || item.end_ms <= item.start_ms {
            return Err("provider_invalid_timing".into());
        }
        if let Some(&(_, _, delta)) = runs
            .iter()
            .find(|&&(a, b, _)| item.start_ms >= a && item.end_ms <= b)
        {
            let mut mapped = item.clone();
            mapped.start_ms += delta;
            mapped.end_ms += delta;
            output.push(mapped);
            continue;
        }
        let words = item
            .words
            .as_ref()
            .and_then(serde_json::Value::as_array)
            .ok_or("provider_unmapped_timing_words_missing")?;
        let mut cursor = 0;
        let mut fragments: Vec<(usize, i64, i64, i64)> = Vec::new();
        for word in words {
            let text = word["text"]
                .as_str()
                .ok_or("provider_unmapped_timing_word_text_missing")?;
            if text.is_empty() {
                return Err("provider_unmapped_timing_word_text_empty".into());
            }
            let offset = item.text[cursor..]
                .find(text)
                .map(|p| p + cursor)
                .ok_or("provider_unmapped_timing_text_alignment")?;
            if item.text[cursor..offset].chars().any(char::is_alphanumeric) {
                return Err("provider_unmapped_timing_text_gap".into());
            }
            cursor = offset + text.len();
            let a = word["start_time"]
                .as_i64()
                .ok_or("provider_unmapped_timing_word_start_missing")?;
            let b = word["end_time"]
                .as_i64()
                .ok_or("provider_unmapped_timing_word_end_missing")?;
            if a == -1 && b == -1 && !text.chars().any(char::is_alphanumeric) {
                continue;
            }
            if a < item.start_ms || b > item.end_ms || b <= a {
                return Err("provider_unmapped_timing_word_bounds".into());
            }
            let &(rstart, rend, delta) = runs
                .iter()
                .find(|&&(x, y, _)| a >= x && b <= y)
                .ok_or("provider_unmapped_timing_word_in_separator")?;
            let _ = (rstart, rend);
            if let Some(last) = fragments.last_mut() {
                if a + delta < last.2 {
                    return Err("provider_unmapped_timing_word_order".into());
                }
                if delta == last.3 {
                    last.2 = b + delta;
                    continue;
                }
            }
            fragments.push((offset, a + delta, b + delta, delta));
        }
        if fragments.is_empty() || item.text[cursor..].chars().any(char::is_alphanumeric) {
            return Err("provider_unmapped_timing_text_incomplete".into());
        }
        // Validate the original envelope too: bad leading/trailing timing is
        // not repaired by clipping to otherwise plausible word timestamps.
        let first = runs
            .iter()
            .find(|&&(a, b, _)| item.start_ms >= a && item.start_ms < b)
            .ok_or("provider_unmapped_timing_start_in_separator")?;
        let last = runs
            .iter()
            .find(|&&(a, b, _)| item.end_ms > a && item.end_ms <= b)
            .ok_or("provider_unmapped_timing_end_in_separator")?;
        if first.2 != fragments[0].3 || last.2 != fragments.last().unwrap().3 {
            return Err("provider_unmapped_timing_envelope_mismatch".into());
        }
        fragments[0].0 = 0;
        for (i, &(offset, a, b, _)) in fragments.iter().enumerate() {
            let to = fragments.get(i + 1).map(|v| v.0).unwrap_or(item.text.len());
            output.push(crate::cloud::AsrUtterance {
                start_ms: a,
                end_ms: b,
                text: item.text[offset..to].to_owned(),
                speaker: item.speaker.clone(),
                words: None,
            });
        }
    }
    Ok(output)
}

/// Only obsolete ownership is cancelled. A cropped completed input is retained
/// so restoring its boundary can reuse it without another paid request.
const ORPHAN: &str = "provider='asr' AND target_kind='event'
      AND state IN('pending','processing','submitted','failed') AND EXISTS(SELECT 1 FROM event_asr_state WHERE event_id=cloud_tasks.target_id)
      AND NOT EXISTS(SELECT 1 FROM event_asr_refs r JOIN named_events e ON e.id=r.event_id WHERE r.task_id=cloud_tasks.id
        AND e.deleted_ms IS NULL AND r.started_ms<e.ended_ms AND r.ended_ms>e.started_ms
        AND ((cloud_tasks.source='microphone' AND e.source_mask&1!=0) OR(cloud_tasks.source='system' AND e.source_mask&2!=0)))";

pub fn cancel_orphans(tx: &Transaction<'_>, now: i64) -> Result<(), String> {
    tx.execute(
        &format!("UPDATE cloud_tasks SET state='superseded',updated_ms=?1 WHERE {ORPHAN}"),
        [now],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(super) fn cancel_orphans_for_event(
    tx: &Transaction<'_>,
    event: &str,
    now: i64,
) -> Result<(), String> {
    // Start with this event's references, including inherited inputs, rather
    // than walking every historical recognition task on an interactive delete.
    tx.execute(
        &format!("UPDATE cloud_tasks SET state='superseded',updated_ms=?1 WHERE id IN (
            SELECT id FROM event_asr_refs a CROSS JOIN cloud_tasks ON cloud_tasks.id=a.task_id
             WHERE a.event_id=?2 AND {ORPHAN})"),
        params![now, event],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests;
