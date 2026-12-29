//! Project the destructive effects before a desktop submission. Only fingerprints,
//! never titles, labels or result bodies, are persisted alongside the preview.
use super::*;
use loppi_protocol::{
    AudioSource, CleanupBoundary, CleanupEvent, CleanupImpact, CleanupPerson, CleanupRun,
};

const SOURCE: &str = "((source='microphone' AND ?3&1!=0) OR (source='system' AND ?3&2!=0))";

pub(super) fn changes(previous: &str, current: &str) -> String {
    let changed = ["tasks", "workflows", "labels", "summaries", "people"]
        .into_iter()
        .zip(previous.split(':').zip(current.split(':')))
        .filter_map(|(kind, (old, new))| (old != new).then_some(kind))
        .collect::<Vec<_>>();
    format!("cleanup preview changed: {}", changed.join(","))
}

fn digest(h: &mut Sha256, value: &str) {
    h.update((value.len() as u64).to_le_bytes());
    h.update(value.as_bytes());
}

pub(super) fn read(
    db: &Connection,
    start: i64,
    end: i64,
    mask: i64,
    mode: CleanupMode,
    created_ms: i64,
) -> Result<(CleanupImpact, String), String> {
    let all = mode == CleanupMode::AllData;
    let mut tasks = Sha256::new();
    let mut workflows = Sha256::new();
    let mut tags = Sha256::new();
    let mut summaries = Sha256::new();
    let mut people = Sha256::new();
    let mut impact = CleanupImpact {
        created_ms,
        has_content: false,
        coarse_jobs: 0,
        cloud_jobs: 0,
        corrections: 0,
        speaker_bindings: 0,
        people: vec![],
        notes: 0,
        events: vec![],
        runs: vec![],
        boundaries: vec![],
    };
    let args = params![start, end, mask];
    let mut stmt = db.prepare(&format!(
        "SELECT json_array(id,state,source,started_ms,ended_ms) FROM coarse_jobs
         WHERE state IN('pending','processing') AND started_ms<?2 AND ended_ms>?1 AND {SOURCE} ORDER BY id"
    )).map_err(|e|e.to_string())?;
    for row in stmt
        .query_map(args, |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?
    {
        digest(&mut tasks, &row.map_err(|e| e.to_string())?);
        impact.coarse_jobs += 1;
    }
    let mut stmt = db
        .prepare(&format!(
            "SELECT json_array(id,provider,state,submit_attempts,updated_ms) FROM cloud_tasks
         WHERE target_kind!='workflow' AND started_ms<?2 AND ended_ms>?1
         AND (source IS NULL OR {SOURCE}) AND state IN ('pending','processing','submitted','failed')
         AND (?4 OR (provider='asr' AND submit_attempts=0 AND state!='submitted')) ORDER BY id"
        ))
        .map_err(|e| e.to_string())?;
    for row in stmt
        .query_map(params![start, end, mask, all], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?
    {
        digest(&mut tasks, &row.map_err(|e| e.to_string())?);
        impact.cloud_jobs += 1;
    }
    let mut first = start;
    let mut last = end;
    if all {
        let affected = |table: &str| {
            count(
                db,
                &format!(
                    "SELECT count(*) FROM {table} WHERE started_ms<?2 AND ended_ms>?1 AND {SOURCE}"
                ),
                start,
                end,
                mask,
            )
        };
        impact.corrections = affected("text_corrections")? as u64;
        impact.speaker_bindings = affected("speaker_bindings")? as u64;
        impact.people = identity_losses(db, start, end, mask, &mut people)?;
        impact.has_content |= !impact.people.is_empty();
        impact.notes = db.query_row("SELECT count(*) FROM moments WHERE anchor_ms>=?1 AND anchor_ms<?2 AND kind='comment'",
            params![start,end], |r|r.get::<_, i64>(0)).map_err(|e| e.to_string())? as u64;
        // Use the stored run interval and sources, even if its event has since
        // moved or been removed. A range run does not require a named event.
        let mut stmt = db.prepare(
            "SELECT r.id,r.event_id,coalesce(e.title,'自定时段'),r.name,r.completed_ms IS NOT NULL,
                r.started_ms,r.ended_ms,json_array(r.id,r.event_id,r.strategy_id,r.name,r.started_ms,
                r.ended_ms,r.source_mask,r.created_ms,r.input_hash,r.input_error,r.cancelled,r.completed_ms),r.body
             FROM workflow_runs r LEFT JOIN named_events e ON e.id=r.event_id
             WHERE r.started_ms<?2 AND r.ended_ms>?1 AND r.source_mask&?3!=0
             ORDER BY r.started_ms,r.created_ms,r.id"
        ).map_err(|e|e.to_string())?;
        let rows = stmt
            .query_map(args, |r| {
                digest(&mut workflows, &r.get::<_, String>(7)?);
                digest(
                    &mut workflows,
                    r.get::<_, Option<String>>(8)?
                        .as_deref()
                        .unwrap_or_default(),
                );
                Ok(CleanupRun {
                    id: r.get(0)?,
                    event_id: r.get(1)?,
                    title: r.get(2)?,
                    name: r.get(3)?,
                    completed: r.get(4)?,
                    started_ms: r.get(5)?,
                    ended_ms: r.get(6)?,
                })
            })
            .map_err(|e| e.to_string())?;
        impact.runs = rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?;
        let mut stmt = db
            .prepare(&format!(
                "SELECT source,started_ms,ended_ms,precise,id FROM (
                SELECT source,started_ms,ended_ms,0 AS precise,id FROM coarse_segments UNION ALL
                SELECT source,started_ms,ended_ms,1 AS precise,id FROM precise_segments)
             WHERE started_ms<?2 AND ended_ms>?1 AND (started_ms<?1 OR ended_ms>?2)
             AND {SOURCE} ORDER BY started_ms,ended_ms,source,precise,id"
            ))
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(args, |r| {
                Ok(CleanupBoundary {
                    id: r.get(4)?,
                    source: if r.get::<_, String>(0)? == "microphone" {
                        AudioSource::Microphone
                    } else {
                        AudioSource::System
                    },
                    started_ms: r.get(1)?,
                    ended_ms: r.get(2)?,
                    precise: r.get(3)?,
                })
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let boundary = row.map_err(|e| e.to_string())?;
            first = first.min(boundary.started_ms);
            last = last.max(boundary.ended_ms);
            impact.boundaries.push(boundary);
        }
        digest(
            &mut summaries,
            &serde_json::to_string(&impact.boundaries).map_err(|e| e.to_string())?,
        );
    }
    let labels = crate::events::workflow::DISPLAY_LABELS;
    let sql = format!(
        "SELECT e.id,e.title,e.started_ms,e.ended_ms,e.source_mask,e.summary,e.understanding_json,
                CASE WHEN ?6 AND e.source_mask&?3!=0 AND e.started_ms<?2 AND e.ended_ms>?1 THEN {labels} END
           FROM named_events e LEFT JOIN event_workflow w ON e.id=w.event_id
          WHERE e.deleted_ms IS NULL AND e.started_ms<?5 AND e.ended_ms>?4
            AND (e.source_mask&?3!=0 OR (?6 AND EXISTS(
                 SELECT 1 FROM moments WHERE anchor_ms>=max(?1,e.started_ms) AND anchor_ms<min(?2,e.ended_ms))))
          ORDER BY e.started_ms,e.id"
    );
    let mut stmt = db.prepare(&sql).map_err(|e| e.to_string())?;
    let mut rows = stmt
        .query(params![start, end, mask, first, last, all])
        .map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let read = |i| row.get::<_, i64>(i).map_err(|e| e.to_string());
        let text = |i| row.get::<_, Option<String>>(i).map_err(|e| e.to_string());
        let (a, b, source) = (read(2)?, read(3)?, read(4)?);
        let adjacent = a >= end || b <= start;
        let direct = !adjacent && source & mask != 0;
        let summary = text(5)?;
        let understanding = text(6)?;
        let summary_invalidated = all
            && (summary.is_some() || understanding.is_some())
            && (direct
                || impact.boundaries.iter().any(|s| {
                    let selected = if s.source == AudioSource::Microphone {
                        1
                    } else {
                        2
                    };
                    s.started_ms < b && s.ended_ms > a && selected & source != 0
                }));
        if adjacent && !summary_invalidated {
            continue;
        }
        let id: String = row.get(0).map_err(|e| e.to_string())?;
        if summary_invalidated {
            digest(&mut summaries, &id);
            digest(&mut summaries, &summary.unwrap_or_default());
            digest(&mut summaries, &understanding.unwrap_or_default());
        }
        let labels = if let Some(doc) = text(7)? {
            digest(&mut tags, &id);
            digest(&mut tags, &doc);
            serde_json::from_str(&doc).map_err(|e| e.to_string())?
        } else {
            vec![]
        };
        let removed = all && a >= start && b <= end && source & mask == source;
        impact.has_content |= removed || summary_invalidated || !labels.is_empty();
        impact.events.push(CleanupEvent {
            id,
            title: row.get(1).map_err(|e| e.to_string())?,
            removed,
            summary_invalidated,
            adjacent,
            labels,
        });
    }
    impact.has_content |=
        impact.corrections + impact.speaker_bindings + impact.coarse_jobs + impact.cloud_jobs > 0
            || !impact.runs.is_empty();
    let extra = format!(
        "{:x}:{:x}:{:x}:{:x}:{:x}",
        tasks.finalize(),
        workflows.finalize(),
        tags.finalize(),
        summaries.finalize(),
        people.finalize()
    );
    Ok((impact, extra))
}

#[cfg(test)]
mod tests;

// Mirror apply's person pruning after deletion and speaker-group rebuilding.
// Include the IDs of the surviving evidence, not just the resulting counts:
// a different automatic match in another recording also requires a new review.
fn identity_losses(
    db: &Connection,
    start: i64,
    end: i64,
    mask: i64,
    fingerprint: &mut Sha256,
) -> Result<Vec<CleanupPerson>, String> {
    let selected = format!("started_ms<?2 AND ended_ms>?1 AND {SOURCE}");
    let sql = format!(
        "WITH affected AS (
            SELECT person_id FROM voice_samples WHERE {selected}
            UNION SELECT person_id FROM speaker_bindings WHERE {selected}
        ), remaining_samples AS (
            SELECT person_id,id FROM voice_samples
            WHERE revoked_ms IS NULL AND NOT ({selected}) AND person_id IN (SELECT person_id FROM affected)
        ), targets AS (
            SELECT DISTINCT t.target_kind,t.target_id,t.target_version FROM transcript_tasks t
            JOIN (SELECT * FROM precise_segments WHERE {selected}) p ON p.task_id=t.id
            WHERE p.started_ms>=t.started_ms AND p.ended_ms<=t.ended_ms
        ), rebuilt AS (
            SELECT p.id FROM (SELECT * FROM precise_segments WHERE NOT ({selected})) p
            JOIN transcript_tasks t ON p.task_id=t.id AND p.started_ms>=t.started_ms AND p.ended_ms<=t.ended_ms
            JOIN targets x USING(target_kind,target_id,target_version)
        ), remaining_bindings AS (
            SELECT *,origin='automatic' AND state='active' AND current_segment_id IN (SELECT id FROM rebuilt)
              AND NOT EXISTS(SELECT 1 FROM voice_historical_bindings h WHERE h.binding_id=speaker_bindings.id) AS rebuilt
            FROM speaker_bindings WHERE NOT ({selected})
        ), records AS (
            SELECT person_id,0 AS kind,id,0 AS auto_loss,0 AS retained,0 AS history,
                json_array(id) AS identity FROM remaining_samples
            UNION ALL
            SELECT person_id,1,id,origin='automatic' AND state='active'
                AND (coalesce(rebuilt,0) OR person_id NOT IN (SELECT person_id FROM remaining_samples)),
                state='pending_review' OR (origin='manual' AND state='active'),state='revoked',
                json_array(id,current_segment_id,original_segment_id,source,started_ms,ended_ms,origin,state,updated_ms,rebuilt)
            FROM remaining_bindings WHERE rebuilt OR person_id IN (SELECT person_id FROM affected)
        )
        SELECT p.id,p.display_name,p.updated_ms,a.person_id IS NOT NULL,r.kind,r.id,r.auto_loss,r.retained,r.history,r.identity
        FROM people p LEFT JOIN affected a ON p.id=a.person_id LEFT JOIN records r ON p.id=r.person_id
        WHERE a.person_id IS NOT NULL OR r.kind=1 ORDER BY p.id,r.kind,r.id"
    );
    let mut stmt = db.prepare(&sql).map_err(|e| e.to_string())?;
    let mut rows = stmt
        .query(params![start, end, mask])
        .map_err(|e| e.to_string())?;
    let mut losses: Vec<CleanupPerson> = vec![];
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let value = |idx| row.get::<_, String>(idx).map_err(|e| e.to_string());
        let flag = |idx| row.get::<_, bool>(idx).map_err(|e| e.to_string());
        let id = value(0)?;
        if losses.last().is_none_or(|p| p.id != id) {
            let name = value(1)?;
            digest(fingerprint, &id);
            digest(fingerprint, &name);
            digest(
                fingerprint,
                &row.get::<_, i64>(2).map_err(|e| e.to_string())?.to_string(),
            );
            losses.push(CleanupPerson {
                id,
                name,
                removed: flag(3)?,
                outside_bindings: 0,
                outside_history: 0,
            });
        }
        let Some(kind) = row.get::<_, Option<i64>>(4).map_err(|e| e.to_string())? else {
            continue;
        };
        let person = losses.last_mut().unwrap();
        digest(fingerprint, &kind.to_string());
        digest(fingerprint, &value(9)?);
        if kind == 0 || flag(7)? {
            person.removed = false;
        }
        if flag(6)? {
            person.outside_bindings += 1;
        }
        if flag(8)? {
            person.outside_history += 1;
        }
    }
    losses.retain_mut(|person| {
        if !person.removed {
            person.outside_history = 0;
        }
        person.removed || person.outside_bindings > 0
    });
    Ok(losses)
}
