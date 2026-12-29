//! Score the cached gallery, then verify that at least one good reference
//! for the winner is distinct from the query and clears the same thresholds.
use super::*;

impl VoiceMatcher {
    pub fn identify(
        &mut self,
        db: &Connection,
        input: &MatchInput,
    ) -> Result<Option<String>, String> {
        let eligible: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM voice_observation_quality q WHERE q.segment_id=?1
             AND q.voiced_ms>=2000 AND q.score>0) AND NOT EXISTS(
             SELECT 1 FROM speaker_bindings b WHERE current_segment_id=?1
             AND state='active' AND (origin='manual' OR EXISTS(
               SELECT 1 FROM voice_historical_bindings h WHERE h.binding_id=b.id)))",
                [&input.id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if !eligible || input.model != VOICE_MODEL_VERSION {
            return Ok(None);
        }
        let Some((person, runner)) =
            self.contender(input, |after| match_sample_page(db, input, after))?
        else {
            return Ok(None);
        };
        let query = decode_vector(&input.bytes)?;
        let mut stmt = db
            .prepare_cached(
                "SELECT s.vector
             FROM voice_samples s JOIN voice_sample_quality q ON q.sample_id=s.id
             JOIN voice_observations o ON o.segment_id=?1
             WHERE s.person_id=?2 AND s.revoked_ms IS NULL AND s.model_version=?3
             AND q.score>0 AND (s.ended_ms<=o.started_ms OR s.started_ms>=o.ended_ms)",
            )
            .map_err(|e| e.to_string())?;
        let mut rows = stmt
            .query(params![input.id, person, input.model])
            .map_err(|e| e.to_string())?;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let bytes: Vec<u8> = row.get(0).map_err(|e| e.to_string())?;
            let sample = decode_vector(&bytes)?;
            let score: f32 = sample.iter().zip(&query).map(|(a, b)| a * b).sum();
            if score >= PERSON_MATCH_MIN
                && runner.is_none_or(|other| score - other >= PERSON_MATCH_MARGIN)
            {
                return Ok(Some(person));
            }
        }
        Ok(None)
    }

    pub fn refresh_generation(&mut self, db: &Connection) -> Result<(), String> {
        if let Some((cached, _)) = self.key.as_ref() {
            let current: i64 = db
                .query_row(
                    "SELECT generation FROM identity_state WHERE id=1",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            if *cached != current {
                self.clear();
            }
        }
        Ok(())
    }
}

/// Only explicit enrollment work needs an embedding when the gallery is empty.
/// Check the gallery and remove obsolete pending queries on the writer connection.
pub fn extraction_pending(db: &Connection, now: i64) -> Result<bool, String> {
    let (enrollment, query): (bool, bool) = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM voice_enrollments WHERE state='pending'
          AND vector IS NULL AND available_ms<=?1),
         EXISTS(SELECT 1 FROM voice_observations WHERE state='pending' AND available_ms<=?1)",
            [now],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?;
    if !query {
        return Ok(enrollment);
    }
    let active: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM voice_samples s
          WHERE s.revoked_ms IS NULL AND s.model_version=?1)",
            [VOICE_MODEL_VERSION],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if !active {
        db.execute(
            "DELETE FROM voice_observations WHERE segment_id IN
            (SELECT segment_id FROM voice_observations WHERE state='pending' LIMIT 256)",
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(enrollment || active)
}
