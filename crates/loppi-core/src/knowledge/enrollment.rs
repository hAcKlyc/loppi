//! Enrollment requires an explicit selection of manually
//! attributed speech. Core owns the evidence and rechecks it at publication.
use super::*;

const MIN_VOICED_MS: i64 = 3_000;
const TARGET_MS: i64 = 6_000;
const MAX_COMBINED_MS: i64 = 12_000;
const MAX_GAP_MS: i64 = 1_500;
const PER_SCENE: usize = 3;
const MAX_EXTRACT_PER_SCENE: usize = 12;
const PER_PERSON: usize = 24;
const DUPLICATE_SIMILARITY: f32 = 0.96;

#[derive(Clone, Copy, Debug)]
pub struct VoiceQuality {
    pub voiced_ms: i64,
    pub score: i64,
}

pub fn enrollment_quality(pcm: &[f32]) -> Option<VoiceQuality> {
    quality(pcm, MIN_VOICED_MS)
}

/// Queries already have a stricter two-recording support check. Preserve the
/// model's short-utterance range without admitting short registration clips.
pub fn query_quality(pcm: &[f32]) -> Option<VoiceQuality> {
    quality(pcm, 2_000)
}

fn quality(pcm: &[f32], min_ms: i64) -> Option<VoiceQuality> {
    if pcm.is_empty() || pcm.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let clipped = pcm.iter().filter(|v| v.abs() >= 0.98).count();
    if clipped * 100 > pcm.len() {
        return None;
    }
    let frames = pcm.as_chunks::<160>().0;
    let total = frames.len();
    let mut voiced = 0;
    let mut powers = Vec::with_capacity(total / 10);
    let mut sum = 0.;
    for (i, frame) in frames.iter().enumerate() {
        let power = frame.iter().map(|v| v * v).sum::<f32>() / 160.;
        if power >= 0.005 * 0.005 {
            voiced += 1;
        }
        sum += power;
        if i % 10 == 9 {
            powers.push(sum);
            sum = 0.;
        }
    }
    let voiced_ms = voiced as i64 * 10;
    if voiced_ms < min_ms || voiced * 100 < total * 65 {
        return None;
    }
    // Stationary noise can have enough energy to pass every 10 ms frame.
    // Require about 6 dB of change across full 100 ms windows. Unlike a
    // max/min check this is insensitive to isolated clicks or clipped edges.
    // This is a quality proxy, not a speech or overlap classifier.
    powers.sort_unstable_by(f32::total_cmp);
    if powers[powers.len() * 9 / 10] < 4. * powers[powers.len() / 10] {
        return None;
    }
    Some(VoiceQuality {
        voiced_ms,
        score: voiced_ms.min(10_000) * voiced as i64 / total.max(1) as i64,
    })
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct EnrollmentPart {
    pub segment_id: Uuid,
    binding_id: String,
    pub start: i64,
    pub end: i64,
}

#[derive(Clone, Debug)]
pub struct EnrollmentWork {
    pub id: Uuid,
    person: Uuid,
    pub source: String,
    bucket: String,
    pub parts: Vec<EnrollmentPart>,
}

pub fn init(db: &Connection) -> Result<(), String> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS voice_enrollment_requests(
      id TEXT PRIMARY KEY, person_id TEXT NOT NULL REFERENCES people(id) ON DELETE CASCADE,
      parts_json TEXT NOT NULL, created_ms INTEGER NOT NULL);
      CREATE INDEX IF NOT EXISTS voice_enrollment_requests_person ON voice_enrollment_requests(person_id);
      CREATE TABLE IF NOT EXISTS voice_observation_quality(
      segment_id TEXT PRIMARY KEY, voiced_ms INTEGER NOT NULL, score INTEGER NOT NULL);
      CREATE TABLE IF NOT EXISTS voice_sample_quality(
      sample_id TEXT PRIMARY KEY, bucket TEXT NOT NULL, score INTEGER NOT NULL);
      CREATE TABLE IF NOT EXISTS voice_sample_parts(
      sample_id TEXT NOT NULL, segment_id TEXT NOT NULL, binding_id TEXT NOT NULL,
      PRIMARY KEY(sample_id,segment_id));
      CREATE INDEX IF NOT EXISTS voice_sample_parts_segment ON voice_sample_parts(segment_id);
      CREATE INDEX IF NOT EXISTS voice_sample_parts_binding ON voice_sample_parts(binding_id);
      CREATE TABLE IF NOT EXISTS voice_enrollments(
      id TEXT PRIMARY KEY, person_id TEXT NOT NULL, source TEXT NOT NULL,
      bucket TEXT NOT NULL, started_ms INTEGER NOT NULL, ended_ms INTEGER NOT NULL,
      state TEXT NOT NULL CHECK(state IN ('pending','processing','complete','unavailable','stale')),
      error_code TEXT, attempts INTEGER NOT NULL DEFAULT 0,
      available_ms INTEGER NOT NULL DEFAULT 0, updated_ms INTEGER NOT NULL,
      vector BLOB, score INTEGER);
      CREATE INDEX IF NOT EXISTS voice_enrollments_person ON voice_enrollments(person_id,state);
      CREATE INDEX IF NOT EXISTS voice_enrollments_pending ON voice_enrollments(state,available_ms);
      CREATE INDEX IF NOT EXISTS voice_enrollments_ready ON voice_enrollments(updated_ms,score DESC,id)
        WHERE state='pending' AND vector IS NOT NULL;
      CREATE TABLE IF NOT EXISTS voice_enrollment_parts(
      job_id TEXT NOT NULL, segment_id TEXT NOT NULL, binding_id TEXT NOT NULL,
      started_ms INTEGER NOT NULL, ended_ms INTEGER NOT NULL,
      PRIMARY KEY(job_id,segment_id));
      CREATE INDEX IF NOT EXISTS voice_enrollment_parts_binding ON voice_enrollment_parts(binding_id);
      CREATE INDEX IF NOT EXISTS voice_enrollment_parts_segment ON voice_enrollment_parts(segment_id);
      CREATE TRIGGER IF NOT EXISTS enrollment_binding_update AFTER UPDATE ON speaker_bindings
      WHEN old.origin='manual' AND old.state='active' AND
        (new.state!='active' OR new.person_id!=old.person_id OR new.origin!='manual'
         OR new.current_segment_id IS NOT old.current_segment_id) BEGIN
        UPDATE voice_samples SET revoked_ms=new.updated_ms WHERE revoked_ms IS NULL AND
          id IN(SELECT sample_id FROM voice_sample_parts WHERE binding_id=old.id);
        UPDATE voice_enrollments SET state='stale',error_code='identity_changed',updated_ms=new.updated_ms
          WHERE state IN('pending','processing') AND id IN
          (SELECT job_id FROM voice_enrollment_parts WHERE binding_id=old.id);
        UPDATE identity_state SET generation=generation+1 WHERE id=1;
      END;
      CREATE TRIGGER IF NOT EXISTS enrollment_binding_delete AFTER DELETE ON speaker_bindings BEGIN
        UPDATE voice_samples SET revoked_ms=old.updated_ms WHERE revoked_ms IS NULL AND
          id IN(SELECT sample_id FROM voice_sample_parts WHERE binding_id=old.id);
        UPDATE voice_enrollments SET state='stale',error_code='identity_changed'
          WHERE state IN('pending','processing') AND id IN
          (SELECT job_id FROM voice_enrollment_parts WHERE binding_id=old.id);
        UPDATE identity_state SET generation=generation+1 WHERE id=1;
      END;
      CREATE TRIGGER IF NOT EXISTS enrollment_segment_delete AFTER DELETE ON precise_segments BEGIN
        UPDATE voice_samples SET revoked_ms=created_ms WHERE revoked_ms IS NULL AND id IN
          (SELECT sample_id FROM voice_sample_parts WHERE segment_id=old.id);
        DELETE FROM voice_enrollments WHERE id IN
          (SELECT job_id FROM voice_enrollment_parts WHERE segment_id=old.id);
        DELETE FROM voice_observation_quality WHERE segment_id=old.id;
        UPDATE identity_state SET generation=generation+1 WHERE id=1;
      END;
      CREATE TRIGGER IF NOT EXISTS enrollment_job_delete AFTER DELETE ON voice_enrollments BEGIN
        DELETE FROM voice_enrollment_parts WHERE job_id=old.id;
      END;
      CREATE TRIGGER IF NOT EXISTS enrollment_request_person_delete AFTER DELETE ON people BEGIN
        DELETE FROM voice_enrollment_requests WHERE person_id=old.id;
      END;
      CREATE TRIGGER IF NOT EXISTS enrollment_person_delete AFTER DELETE ON people BEGIN
        DELETE FROM voice_enrollments WHERE person_id=old.id;
      END;") .map_err(|e| e.to_string())?;
    // Replace the v0.1.32 trigger once. Removing an already
    // revoked template never changes the active gallery.
    crate::storage::migrate(
        db,
        "voice_active_sample_delete_v1",
        "DROP TRIGGER IF EXISTS enrollment_sample_delete;
         CREATE TRIGGER enrollment_sample_delete AFTER DELETE ON voice_samples BEGIN
           DELETE FROM voice_sample_quality WHERE sample_id=old.id;
           DELETE FROM voice_sample_parts WHERE sample_id=old.id;
           UPDATE identity_state SET generation=generation+1 WHERE id=1 AND old.revoked_ms IS NULL;
         END;",
    )
}

// Casting the bound text in these per-segment lookups preserves the column
// indexes and keeps SQLite from recompiling the cached plan on each bind.
fn bucket(db: &Connection, segment: Uuid) -> Result<String, String> {
    let parts: (String, String, String) = db
        .prepare_cached(
            "SELECT t.target_kind,t.target_id,t.target_version
             FROM precise_segments p JOIN transcript_tasks t ON t.id=p.task_id
             AND p.started_ms>=t.started_ms AND p.ended_ms<=t.ended_ms WHERE p.id=CAST(?1 AS TEXT)",
        )
        .map_err(|e| e.to_string())?
        .query_row([segment.to_string()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(|e| e.to_string())?;
    serde_json::to_string(&parts).map_err(|e| e.to_string())
}

fn evidence(
    db: &Connection,
    index: Option<&mut SceneSpeech>,
    segment: Uuid,
    person: Uuid,
) -> Result<Option<(EnrollmentPart, String)>, String> {
    let Some((source, start, end)) = visible_segment(db, segment)? else {
        return Ok(None);
    };
    let binding: Option<String> = db
        .prepare_cached(
            "SELECT id FROM speaker_bindings WHERE current_segment_id=?1
             AND person_id=?2 AND origin='manual' AND state='active'",
        )
        .map_err(|e| e.to_string())?
        .query_row(params![segment.to_string(), person.to_string()], |r| {
            r.get(0)
        })
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(binding) = binding else {
        return Ok(None);
    };
    if scene_has_other_segment(db, index, segment, None, start, end)? {
        return Ok(None);
    }
    Ok(Some((
        EnrollmentPart {
            segment_id: segment,
            binding_id: binding,
            start,
            end,
        },
        source,
    )))
}

fn current_group(db: &Connection, segment: Uuid) -> Result<Option<String>, String> {
    db.prepare_cached(
        "SELECT group_id FROM precise_group_membership WHERE segment_id=CAST(?1 AS TEXT)",
    )
    .map_err(|e| e.to_string())?
    .query_row([segment.to_string()], |r| r.get::<_, Option<String>>(0))
    .optional()
    .map(Option::flatten)
    .map_err(|e| e.to_string())
}

// The decoder deliberately omits the pauses between selected utterances.
// Check the whole span separately so missing audio cannot pass for silence.
fn retained_span(db: &Connection, source: &str, start: i64, end: i64) -> Result<bool, String> {
    let mask = match source {
        "microphone" => 1,
        "system" => 2,
        _ => return Ok(false),
    };
    let cleared: bool = db
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM clear_ranges
             WHERE source_mask & ?1 != 0 AND mode IN ('raw_audio','all_data')
             AND from_ms<?3 AND min(to_ms,committed_ms)>?2 AND from_ms<committed_ms)",
        )
        .map_err(|e| e.to_string())?
        .query_row(params![mask, start, end], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    Ok(!cleared && crate::events::contiguous_enrollment_audio(db, source, start, end)?)
}

// Only required until extraction completes. Clearing raw audio afterwards
// preserves an already extracted candidate awaiting library screening.
fn composite_audio_available(db: &Connection, work: &EnrollmentWork) -> Result<bool, String> {
    match work.parts.as_slice() {
        [] => Ok(false),
        [_] => Ok(true), // Single utterances are covered by voice_manifest.
        [first, .., last] => retained_span(db, &work.source, first.start, last.end),
    }
}

fn evidence_current(db: &Connection, work: &EnrollmentWork) -> Result<bool, String> {
    let mut shared_group = None;
    for part in &work.parts {
        let Some((current, source)) = evidence(db, None, part.segment_id, work.person)? else {
            return Ok(false);
        };
        if work.parts.len() > 1 {
            let Some(group) = current_group(db, part.segment_id)? else {
                return Ok(false);
            };
            if shared_group
                .as_ref()
                .is_some_and(|expected| expected != &group)
            {
                return Ok(false);
            }
            shared_group = Some(group);
        }
        if current.binding_id != part.binding_id
            || current.start != part.start
            || current.end != part.end
            || bucket(db, part.segment_id)? != work.bucket
            || source != work.source
        {
            return Ok(false);
        }
    }
    for pair in work.parts.windows(2) {
        if intervening_segment(db, None, &pair[0], &pair[1])? {
            return Ok(false);
        }
    }
    Ok(!work.parts.is_empty())
}

/// Explicit enrollment never depends on a retained query embedding. Extract
/// the selected audio again under the enrollment quality rules.
pub(super) fn add_explicit(
    tx: &Transaction<'_>,
    segment: Uuid,
    person: Uuid,
    now: i64,
) -> Result<(), String> {
    let work =
        single_candidate(tx, None, segment, person)?.ok_or("no eligible clean speaker sample")?;
    if tx.query_row("SELECT EXISTS(SELECT 1 FROM voice_sample_parts x JOIN voice_samples s ON x.sample_id=s.id
        WHERE x.binding_id=?1 AND s.revoked_ms IS NULL)", [&work.parts[0].binding_id], |r|r.get::<_,bool>(0)).map_err(|e|e.to_string())?
        || !queue_candidate(tx, &work, now)? {
        return Err("no eligible clean speaker sample".to_owned());
    }
    Ok(())
}

fn single_candidate(
    db: &Connection,
    index: Option<&mut SceneSpeech>,
    segment: Uuid,
    person: Uuid,
) -> Result<Option<EnrollmentWork>, String> {
    let Some((part, source)) = evidence(db, index, segment, person)? else {
        return Ok(None);
    };
    if !(MIN_VOICED_MS..=15_000).contains(&(part.end - part.start)) {
        return Ok(None);
    }
    Ok(Some(EnrollmentWork {
        id: Uuid::nil(),
        person,
        source,
        bucket: bucket(db, segment)?,
        parts: vec![part],
    }))
}

struct Sample {
    id: String,
    source: String,
    start: i64,
    end: i64,
    bucket: String,
    score: i64,
    vector: Vec<f32>,
}
fn samples(db: &Connection, person: Uuid, model: &str) -> Result<Vec<Sample>, String> {
    let mut stmt=db.prepare("SELECT s.id,s.source,s.started_ms,s.ended_ms,q.bucket,q.score,s.vector
      FROM voice_samples s JOIN voice_sample_quality q ON q.sample_id=s.id
      WHERE s.person_id=?1 AND s.model_version=?2 AND s.revoked_ms IS NULL ORDER BY q.score DESC,s.created_ms,s.id").map_err(|e|e.to_string())?;
    let rows = stmt
        .query_map(params![person.to_string(), model], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, Vec<u8>>(6)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    rows.into_iter()
        .map(|(id, source, start, end, bucket, score, vector)| {
            Ok(Sample {
                id,
                source,
                start,
                end,
                bucket,
                score,
                vector: decode_vector(&vector)?,
            })
        })
        .collect()
}
fn similarity(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn admit(
    tx: &Transaction<'_>,
    work: &EnrollmentWork,
    bytes: &[u8],
    score: i64,
    now: i64,
) -> Result<bool, String> {
    if !evidence_current(tx, work)? {
        return Ok(false);
    }
    let vector = decode_vector(bytes)?;
    // Do not silently restore an evicted sample from the same human confirmation.
    // Implicit old jobs cannot preempt a fresh explicit selection.
    for part in &work.parts {
        let seen: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM voice_sample_parts p
          JOIN voice_samples s ON s.id=p.sample_id
          JOIN voice_enrollments e ON e.id=s.id
          WHERE p.binding_id=?1 AND s.person_id=?2)",
                params![part.binding_id, work.person.to_string()],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if seen {
            return Ok(false);
        }
    }
    let existing = samples(tx, work.person, VOICE_MODEL_VERSION)?;
    let own = existing
        .iter()
        .map(|s| similarity(&s.vector, &vector))
        .fold(-1.0_f32, f32::max);
    if !existing.is_empty() && own < PERSON_MATCH_MIN {
        return Ok(false);
    }
    let start = work.parts.first().ok_or("empty enrollment")?.start;
    let end = work.parts.last().unwrap().end;
    let mut remove = std::collections::HashSet::new();
    for sample in &existing {
        let duplicate = similarity(&sample.vector, &vector) >= DUPLICATE_SIMILARITY
            || (sample.source == work.source && sample.start < end && sample.end > start);
        if duplicate {
            if sample.score >= score {
                return Ok(false);
            }
            remove.insert(sample.id.clone());
        }
    }
    let scene: Vec<_> = existing
        .iter()
        .filter(|s| s.source == work.source && s.bucket == work.bucket && !remove.contains(&s.id))
        .collect();
    if scene.len() >= PER_SCENE {
        let worst = scene.last().unwrap();
        if worst.score >= score {
            return Ok(false);
        }
        remove.insert(worst.id.clone());
    }
    let remaining: Vec<_> = existing
        .iter()
        .filter(|s| !remove.contains(&s.id))
        .collect();
    if remaining.len() >= PER_PERSON {
        let worst = remaining.last().unwrap();
        if worst.score >= score {
            return Ok(false);
        }
        remove.insert(worst.id.clone());
    }
    let id = work.id.to_string();
    tx.execute(
        "INSERT INTO voice_samples VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,NULL)",
        params![
            id,
            work.person.to_string(),
            work.parts[0].segment_id.to_string(),
            work.source,
            start,
            end,
            bytes,
            VOICE_MODEL_VERSION,
            now
        ],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "INSERT INTO voice_sample_quality VALUES(?1,?2,?3)",
        params![id, work.bucket, score],
    )
    .map_err(|e| e.to_string())?;
    for part in &work.parts {
        tx.execute(
            "INSERT INTO voice_sample_parts VALUES(?1,?2,?3)",
            params![id, part.segment_id.to_string(), part.binding_id],
        )
        .map_err(|e| e.to_string())?;
    }
    // Insert first so replacing the only sample never looks like removal
    // of the person's entire gallery to the history trigger.
    for id in remove {
        tx.execute(
            "UPDATE voice_samples SET revoked_ms=?2 WHERE id=?1",
            params![id, now],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.execute(
        "UPDATE identity_state SET generation=generation+1 WHERE id=1",
        [],
    )
    .map_err(|e| e.to_string())?;
    Ok(true)
}

/// Only the explicitly selected group participates. Never borrow a neighbor
/// when a cloud speaker label happens to repeat outside this selection.
fn plan_short_samples(
    tx: &Connection,
    mut index: Option<&mut SceneSpeech>,
    ids: &[Uuid],
    person: Uuid,
) -> Result<Vec<EnrollmentWork>, String> {
    let mut candidates = Vec::new();
    for id in ids {
        let Some((part, source)) = evidence(tx, index.as_deref_mut(), *id, person)? else {
            continue;
        };
        if !(400..MIN_VOICED_MS).contains(&(part.end - part.start)) {
            continue;
        }
        let Some(group) = current_group(tx, *id)? else {
            continue;
        };
        candidates.push((source, bucket(tx, *id)?, group, part));
    }
    candidates.sort_by(|a, b| {
        (&a.0, &a.1, a.3.start, a.3.segment_id).cmp(&(&b.0, &b.1, b.3.start, b.3.segment_id))
    });
    let mut chunks: Vec<EnrollmentWork> = Vec::new();
    let mut current: Option<(String, EnrollmentWork)> = None;
    for (source, bucket, group, part) in candidates {
        let follows = if let Some((old_group, work)) = &current {
            let last = work.parts.last().unwrap();
            let sum: i64 = work.parts.iter().map(|p| p.end - p.start).sum();
            let gap = part.start - last.end;
            old_group == &group
                && work.source == source
                && work.bucket == bucket
                && (0..=MAX_GAP_MS).contains(&gap)
                && sum + part.end - part.start <= MAX_COMBINED_MS
                && work.parts.len() < 12
                && !intervening_segment(tx, index.as_deref_mut(), last, &part)?
                && retained_span(tx, &source, work.parts[0].start, part.end)?
        } else {
            false
        };
        if !follows {
            if let Some((_, work)) = current.take() {
                chunks.push(work);
            }
            current = Some((
                group,
                EnrollmentWork {
                    id: Uuid::nil(),
                    person,
                    source,
                    bucket,
                    parts: Vec::new(),
                },
            ));
        }
        let work = &mut current.as_mut().unwrap().1;
        work.parts.push(part);
        if work.parts.iter().map(|p| p.end - p.start).sum::<i64>() >= TARGET_MS {
            chunks.push(current.take().unwrap().1);
        }
    }
    if let Some((_, work)) = current {
        chunks.push(work);
    }
    chunks.retain(|w| {
        w.parts.len() > 1 && w.parts.iter().map(|p| p.end - p.start).sum::<i64>() >= MIN_VOICED_MS
    });
    chunks.sort_by_key(|w| std::cmp::Reverse(w.parts.iter().map(|p| p.end - p.start).sum::<i64>()));
    Ok(chunks)
}

fn queue_candidate(tx: &Transaction<'_>, work: &EnrollmentWork, now: i64) -> Result<bool, String> {
    let mut hash = Sha256::new();
    // New explicit requests cannot collide with an old inferred job for this binding.
    hash.update(b"explicit-sample-v1");
    hash.update(work.person.as_bytes());
    hash.update(serde_json::to_vec(&work.parts).map_err(|e| e.to_string())?);
    let digest = hash.finalize();
    let id = Uuid::from_slice(&digest[..16])
        .map_err(|e| e.to_string())?
        .to_string();
    let inserted = tx
        .execute(
            "INSERT OR IGNORE INTO voice_enrollments
      (id,person_id,source,bucket,started_ms,ended_ms,state,updated_ms)
      VALUES(?1,?2,?3,?4,?5,?6,'pending',?7)",
            params![
                id,
                work.person.to_string(),
                work.source,
                work.bucket,
                work.parts[0].start,
                work.parts.last().unwrap().end,
                now,
            ],
        )
        .map_err(|e| e.to_string())?;
    if inserted != 0 {
        for part in &work.parts {
            tx.execute(
                "INSERT INTO voice_enrollment_parts VALUES(?1,?2,?3,?4,?5)",
                params![
                    id,
                    part.segment_id.to_string(),
                    part.binding_id,
                    part.start,
                    part.end
                ],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(inserted != 0)
}

fn read_work(
    db: &Connection,
    id: &str,
    person: &str,
    source: String,
    bucket: String,
) -> Result<EnrollmentWork, String> {
    let mut stmt=db.prepare("SELECT segment_id,binding_id,started_ms,ended_ms FROM voice_enrollment_parts WHERE job_id=?1 ORDER BY started_ms,segment_id").map_err(|e|e.to_string())?;
    let parts = stmt
        .query_map([id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .map(|r| {
            let (segment, binding_id, start, end) = r.map_err(|e| e.to_string())?;
            Ok(EnrollmentPart {
                segment_id: Uuid::parse_str(&segment).map_err(|e| e.to_string())?,
                binding_id,
                start,
                end,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(EnrollmentWork {
        id: Uuid::parse_str(id).map_err(|e| e.to_string())?,
        person: Uuid::parse_str(person).map_err(|e| e.to_string())?,
        source,
        bucket,
        parts,
    })
}

pub struct EnrollmentInput {
    pub matching: MatchInput,
    pub person: String,
    work: EnrollmentWork,
    score: i64,
}
/// Small snapshot only. Global scoring reuses VoiceMatcher outside the Store lock.
pub fn prepare_enrollment(db: &Connection) -> Result<Option<EnrollmentInput>, String> {
    let row: Option<(String, String, String, String, Vec<u8>, i64)> = db
        .query_row(
            "SELECT id,person_id,source,bucket,vector,score FROM voice_enrollments
      WHERE state='pending' AND vector IS NOT NULL ORDER BY updated_ms,score DESC,id LIMIT 1",
            [],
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
        .map_err(|e| e.to_string())?;
    let Some((id, person, source, bucket, bytes, score)) = row else {
        return Ok(None);
    };
    let generation = db
        .query_row(
            "SELECT generation FROM identity_state WHERE id=1",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let work = read_work(db, &id, &person, source, bucket)?;
    Ok(Some(EnrollmentInput {
        work,
        person,
        score,
        matching: MatchInput {
            generation,
            id,
            bytes,
            model: VOICE_MODEL_VERSION.into(),
            denied: Default::default(),
        },
    }))
}

pub fn publish_enrollment(
    db: &mut Connection,
    input: &EnrollmentInput,
    allowed: bool,
    now: i64,
) -> Result<bool, String> {
    let tx = db.transaction().map_err(|e| e.to_string())?;
    let current:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM voice_enrollments WHERE id=?1 AND state='pending' AND vector=?2 AND score=?3)
      AND (SELECT generation FROM identity_state WHERE id=1)=?4",params![input.matching.id,input.matching.bytes,input.score,input.matching.generation],|r|r.get(0)).map_err(|e|e.to_string())?;
    if !current {
        return Ok(false);
    }
    let valid = evidence_current(&tx, &input.work)?;
    let added =
        valid && allowed && admit(&tx, &input.work, &input.matching.bytes, input.score, now)?;
    tx.execute(
        "UPDATE voice_enrollments SET state=?2,error_code=?3,updated_ms=?4,vector=NULL WHERE id=?1",
        params![
            input.matching.id,
            if valid { "complete" } else { "stale" },
            if added {
                None
            } else {
                Some(if valid {
                    "sample_not_selected"
                } else {
                    "identity_changed"
                })
            },
            now
        ],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(true)
}

#[cfg(test)]
pub(super) fn drain_enrollment(db: &mut Connection, now: i64) -> Result<(), String> {
    while let Some(plan) = prepare_request(db)? {
        publish_request(db, &plan, now)?;
    }
    let mut matcher = VoiceMatcher::default();
    while let Some(input) = prepare_enrollment(db)? {
        let allowed = matcher.allows_enrollment(&input.matching, &input.person, |after| {
            match_sample_page(db, &input.matching, after)
        })?;
        publish_enrollment(db, &input, allowed, now)?;
    }
    Ok(())
}

fn intervening_segment(
    db: &Connection,
    index: Option<&mut SceneSpeech>,
    a: &EnrollmentPart,
    b: &EnrollmentPart,
) -> Result<bool, String> {
    scene_has_other_segment(db, index, a.segment_id, Some(b.segment_id), a.end, b.start)
}

// Only a preparation snapshot may reuse these intervals. Publication rechecks
// each piece against the current database, including other tasks in the scene.
type SceneSpeech = std::collections::HashMap<(String, String, String, String), Vec<SpeechInterval>>;
struct SpeechInterval {
    id: String,
    start: i64,
    end: i64,
    max_end: i64,
}
fn scene_has_other_segment(
    db: &Connection,
    mut index: Option<&mut SceneSpeech>,
    seed: Uuid,
    other_endpoint: Option<Uuid>,
    start: i64,
    end: i64,
) -> Result<bool, String> {
    let seed = seed.to_string();
    let details: Option<(String, String, i64, i64)> = db
        .prepare_cached(
            "SELECT task_id,source,started_ms,ended_ms FROM precise_segments WHERE id=?1",
        )
        .map_err(|e| e.to_string())?
        .query_row([&seed], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((task, source, seed_start, seed_end)) = details else {
        return Ok(false);
    };

    // Bind the seed task and each scene separately so both lookups can push
    // their indexed keys through the compound transcript_tasks view.
    let mut scenes = db
        .prepare_cached(
            "SELECT target_kind,target_id,target_version FROM transcript_tasks
             WHERE id=CAST(?1 AS TEXT) AND started_ms<=?2 AND ended_ms>=?3",
        )
        .map_err(|e| e.to_string())?;
    let mut rows = scenes
        .query(params![task, seed_start, seed_end])
        .map_err(|e| e.to_string())?;
    let mut search = db
        .prepare_cached(
            "SELECT p.id,p.started_ms,p.ended_ms FROM transcript_tasks t
           CROSS JOIN precise_segments p INDEXED BY precise_segments_task_time ON p.task_id=t.id
             AND p.started_ms>=t.started_ms AND p.ended_ms<=t.ended_ms
           WHERE t.provider='asr' AND t.state='complete'
             AND t.target_kind=CAST(?1 AS TEXT) AND t.target_id=CAST(?2 AS TEXT)
             AND t.target_version=CAST(?3 AS TEXT)
             AND p.source=CAST(?4 AS TEXT) AND p.started_ms<?6 AND p.ended_ms>?5",
        )
        .map_err(|e| e.to_string())?;
    let endpoint = other_endpoint.map(|id| id.to_string());
    while let Some(scene) = rows.next().map_err(|e| e.to_string())? {
        let kind: String = scene.get(0).map_err(|e| e.to_string())?;
        let target: String = scene.get(1).map_err(|e| e.to_string())?;
        let version: String = scene.get(2).map_err(|e| e.to_string())?;
        let is_other = |id: &str| id != seed && Some(id) != endpoint.as_deref();
        let Some(index) = index.as_deref_mut() else {
            let mut nearby = search
                .query(params![kind, target, version, source, start, end])
                .map_err(|e| e.to_string())?;
            while let Some(row) = nearby.next().map_err(|e| e.to_string())? {
                if is_other(&row.get::<_, String>(0).map_err(|e| e.to_string())?) {
                    return Ok(true);
                }
            }
            continue;
        };
        use std::collections::hash_map::Entry;
        let spans = match index.entry((kind, target, version, source.clone())) {
            Entry::Occupied(o) => o.into_mut(),
            Entry::Vacant(v) => {
                let (kind, target, version, source) = v.key();
                let mut spans = search
                    .query_map(
                        params![kind, target, version, source, i64::MIN, i64::MAX],
                        |r| {
                            Ok(SpeechInterval {
                                id: r.get(0)?,
                                start: r.get(1)?,
                                end: r.get(2)?,
                                max_end: i64::MIN,
                            })
                        },
                    )
                    .map_err(|e| e.to_string())?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| e.to_string())?;
                spans.sort_unstable_by_key(|s| s.start);
                let mut latest = i64::MIN;
                for s in &mut spans {
                    latest = latest.max(s.end);
                    s.max_end = latest;
                }
                v.insert(spans)
            }
        };
        // A long utterance may overlap several shorter ones. Stop only when
        // the whole earlier prefix has ended, not at the first short neighbor.
        let cutoff = spans.partition_point(|s| s.start < end);
        if spans[..cutoff]
            .iter()
            .rev()
            .take_while(|s| s.max_end > start)
            .any(|s| s.end > start && is_other(&s.id))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn take(db: &mut Connection, now: i64) -> Result<Option<EnrollmentWork>, String> {
    let tx = db.transaction().map_err(|e| e.to_string())?;
    let row: Option<(String, String, String, String)> = tx
        .query_row(
            "SELECT id,person_id,source,bucket FROM voice_enrollments
      WHERE state='pending' AND vector IS NULL AND available_ms<=?1 ORDER BY updated_ms,
      (SELECT sum(ended_ms-started_ms) FROM voice_enrollment_parts WHERE job_id=voice_enrollments.id) DESC,id LIMIT 1",
            [now],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((id, person, source, bucket)) = row else {
        return Ok(None);
    };
    let work = read_work(&tx, &id, &person, source, bucket)?;
    let (state, error) = if !evidence_current(&tx, &work)? {
        ("stale", Some("identity_changed"))
    } else if !composite_audio_available(&tx, &work)? {
        ("unavailable", Some("audio_unavailable"))
    } else {
        ("processing", None)
    };
    tx.execute(
        "UPDATE voice_enrollments SET state=?2,error_code=?3,updated_ms=?4 WHERE id=?1",
        params![id, state, error, now],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok((state == "processing").then_some(work))
}
pub fn publish(
    db: &mut Connection,
    work: &EnrollmentWork,
    bytes: &[u8],
    quality: Option<VoiceQuality>,
    now: i64,
) -> Result<(), String> {
    let tx = db.transaction().map_err(|e| e.to_string())?;
    let active: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM voice_enrollments WHERE id=?1 AND state='processing')",
            [work.id.to_string()],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if !active {
        return Ok(());
    }
    let valid = evidence_current(&tx, work)?;
    if valid && !composite_audio_available(&tx, work)? {
        fail(&tx, work.id, "audio_unavailable", now)?;
        return tx.commit().map_err(|e| e.to_string());
    }
    let eligible = quality.filter(|q| q.voiced_ms >= MIN_VOICED_MS);
    tx.execute("UPDATE voice_enrollments SET state=?2,error_code=?3,updated_ms=?4,vector=?5,score=?6 WHERE id=?1",
      params![work.id.to_string(),if !valid{"stale"}else if eligible.is_some(){"pending"}else{"unavailable"},
      if !valid{Some("identity_changed")}else if eligible.is_none(){Some("audio_quality")}else{None},now,
      if valid && eligible.is_some(){Some(bytes)}else{None},eligible.map(|q|q.score)]).map_err(|e|e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}
pub fn fail(db: &Connection, id: Uuid, error: &str, now: i64) -> Result<(), String> {
    let transient = matches!(
        error,
        "worker_failed" | "worker_timeout" | "resource_deferred"
    );
    db.execute("UPDATE voice_enrollments SET state=CASE WHEN ?4 AND (attempts<3 OR ?5) THEN 'pending' ELSE 'unavailable' END,
      attempts=attempts+CASE WHEN ?5 THEN 0 ELSE 1 END,available_ms=?3+min(300000,5000*(1<<min(attempts,6))),error_code=?2,updated_ms=?3
      WHERE id=?1 AND state='processing'",params![id.to_string(),error,now,transient,error=="resource_deferred"]).map_err(|e|e.to_string())?;
    Ok(())
}
pub(super) fn migrate_samples(db: &Connection) -> Result<(), String> {
    let done: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM core_migrations WHERE name='voice_enrollment_v1')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if done {
        return Ok(());
    }
    let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
    let rows = {
        let mut stmt=tx.prepare("SELECT id,person_id,segment_id,model_version,ended_ms-started_ms FROM voice_samples WHERE revoked_ms IS NULL ORDER BY created_ms,id").map_err(|e|e.to_string())?;
        stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?
    };
    let mut identities = std::collections::HashSet::new();
    for (id, person, segment, model, duration) in rows {
        let person_id = Uuid::parse_str(&person).map_err(|e| e.to_string())?;
        let segment_id = Uuid::parse_str(&segment).map_err(|e| e.to_string())?;
        if let Some((part, _)) = evidence(&tx, None, segment_id, person_id)? {
            tx.execute(
                "INSERT OR IGNORE INTO voice_sample_parts VALUES(?1,?2,?3)",
                params![id, segment, part.binding_id],
            )
            .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT OR IGNORE INTO voice_sample_quality VALUES(?1,?2,?3)",
                params![id, bucket(&tx, segment_id)?, duration.clamp(0, 10_000)],
            )
            .map_err(|e| e.to_string())?;
            identities.insert((person_id, model));
        } else {
            tx.execute(
                "UPDATE voice_samples SET revoked_ms=created_ms WHERE id=?1",
                [id],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    for (person, model) in identities {
        let all = samples(&tx, person, &model)?;
        let mut kept: Vec<&Sample> = Vec::new();
        for sample in &all {
            let duplicate = kept.iter().any(|s| {
                similarity(&s.vector, &sample.vector) >= DUPLICATE_SIMILARITY
                    || (s.source == sample.source && s.start < sample.end && s.end > sample.start)
            });
            let scene = kept
                .iter()
                .filter(|s| s.source == sample.source && s.bucket == sample.bucket)
                .count();
            if duplicate || scene >= PER_SCENE || kept.len() >= PER_PERSON {
                tx.execute(
                    "UPDATE voice_samples SET revoked_ms=created_ms WHERE id=?1",
                    [&sample.id],
                )
                .map_err(|e| e.to_string())?;
            } else {
                kept.push(sample);
            }
        }
    }
    tx.execute(
        "UPDATE identity_state SET generation=generation+1 WHERE id=1",
        [],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "INSERT INTO core_migrations VALUES('voice_enrollment_v1')",
        [],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests;

pub fn request(tx: &Transaction<'_>, ids: &[Uuid], person: Uuid, now: i64) -> Result<(), String> {
    let mut parts = Vec::with_capacity(ids.len());
    let person = person.to_string();
    let mut current = tx
        .prepare_cached(
            "SELECT id FROM speaker_bindings WHERE current_segment_id=?1
         AND person_id=?2 AND state='active' AND origin='manual'",
        )
        .map_err(|e| e.to_string())?;
    for id in ids {
        let binding: String = current
            .query_row(params![id.to_string(), person], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        parts.push((*id, binding));
    }
    tx.execute(
        "INSERT INTO voice_enrollment_requests VALUES(?1,?2,?3,?4)",
        params![
            Uuid::new_v4().to_string(),
            person,
            serde_json::to_string(&parts).map_err(|e| e.to_string())?,
            now
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub struct RequestPlan {
    id: String,
    person: Uuid,
    candidates: Vec<EnrollmentWork>,
}

pub fn prepare_request(db: &Connection) -> Result<Option<RequestPlan>, String> {
    let row: Option<(String, String, String)> = db
        .query_row(
            "SELECT id,person_id,parts_json
      FROM voice_enrollment_requests ORDER BY created_ms,id LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((id, person, json)) = row else {
        return Ok(None);
    };
    let person = Uuid::parse_str(&person).map_err(|e| e.to_string())?;
    let parts: Vec<(Uuid, String)> = serde_json::from_str(&json).map_err(|e| e.to_string())?;
    let mut singles = Vec::new();
    let mut short = Vec::new();
    let person_id = person.to_string();
    let mut current = db
        .prepare_cached(
            "SELECT p.started_ms,p.ended_ms FROM speaker_bindings b
             JOIN precise_segments p ON p.id=b.current_segment_id
             WHERE b.id=CAST(?1 AS TEXT) AND b.current_segment_id=CAST(?2 AS TEXT)
             AND b.person_id=CAST(?3 AS TEXT)
             AND b.state='active' AND b.origin='manual'",
        )
        .map_err(|e| e.to_string())?;
    for (segment, binding) in &parts {
        let active: Option<(i64, i64)> = current
            .query_row(params![binding, segment.to_string(), person_id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some((start, end)) = active {
            let duration = end.saturating_sub(start);
            if (400..MIN_VOICED_MS).contains(&duration) {
                short.push((start, *segment));
            } else if (MIN_VOICED_MS..=15_000).contains(&duration) {
                singles.push((std::cmp::Reverse(duration), start, *segment));
            }
        }
    }
    let mut index = (parts.len() > 1).then(SceneSpeech::new);
    // A composite needs a neighbor. Even the longest eligible short segment
    // plus the maximum gap cannot bridge a larger start-to-start distance.
    // This only discards isolated rows. All speech (including discarded rows)
    // still participates in the interruption checks for the remaining pairs.
    short.sort_unstable();
    let mut nearby = Vec::new();
    for (i, &(start, segment)) in short.iter().enumerate() {
        if (i > 0 && start.saturating_sub(short[i - 1].0) < MIN_VOICED_MS + MAX_GAP_MS)
            || short
                .get(i + 1)
                .is_some_and(|next| next.0.saturating_sub(start) < MIN_VOICED_MS + MAX_GAP_MS)
        {
            nearby.push(segment);
        }
    }
    // A large meeting can contain hundreds of sentences. Limit inference
    // across both kinds of work, preferring uninterrupted single utterances.
    let mut candidates = Vec::new();
    let mut counts = std::collections::HashMap::new();
    let mut include = |work: EnrollmentWork| {
        let key = (work.source.clone(), work.bucket.clone());
        let count = counts.entry(key).or_insert(0);
        if *count < MAX_EXTRACT_PER_SCENE {
            *count += 1;
            candidates.push(work);
        }
    };
    singles.sort_unstable();
    for (_, _, segment) in singles {
        if let Some(work) = single_candidate(db, index.as_mut(), segment, person)? {
            include(work);
        }
    }
    for work in plan_short_samples(db, index.as_mut(), &nearby, person)? {
        include(work);
    }
    Ok(Some(RequestPlan {
        id,
        person,
        candidates,
    }))
}

pub fn publish_request(db: &mut Connection, plan: &RequestPlan, now: i64) -> Result<(), String> {
    let tx = db.transaction().map_err(|e| e.to_string())?;
    let exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM voice_enrollment_requests WHERE id=?1 AND person_id=?2)",
            params![plan.id, plan.person.to_string()],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if !exists {
        return Ok(());
    }
    for work in &plan.candidates {
        if evidence_current(&tx, work)? && composite_audio_available(&tx, work)? {
            queue_candidate(&tx, work, now)?;
        }
    }
    tx.execute(
        "DELETE FROM voice_enrollment_requests WHERE id=?1",
        [&plan.id],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}
