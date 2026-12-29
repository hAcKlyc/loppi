//! Results shown by the previous release are historical facts, not new
//! predictions. Keep references only, never a second copy of a voice or name.
use super::*;

pub(super) fn init(db: &Connection) -> Result<(), String> {
    crate::storage::migrate(
        db,
        "voice_continuity_v1",
        "CREATE INDEX IF NOT EXISTS voice_history_person ON voice_historical_bindings(person_id);
         -- Freeze v30 visibility at upgrade. Its per-sentence view would
         -- rescan the same long recording for each historical attribution.
         WITH totals AS (
           SELECT speaker_scope,speaker_label,sum(ended_ms-started_ms) AS speech_ms,
             sum(sum(ended_ms-started_ms)) OVER (PARTITION BY speaker_scope) AS scope_ms
           FROM precise_segments WHERE speaker_scope IN (
             SELECT p.speaker_scope FROM speaker_bindings b JOIN precise_segments p ON p.id=b.current_segment_id
             WHERE b.origin='automatic' AND b.state='active')
           GROUP BY speaker_scope,speaker_label
         ), visible AS MATERIALIZED (
           SELECT t.speaker_scope,t.speaker_label FROM totals t
           JOIN speaker_groups g USING(speaker_scope,speaker_label)
           WHERE t.speech_ms>=15000 OR t.speech_ms*20>=t.scope_ms
         )
         INSERT INTO voice_historical_bindings
           SELECT b.id,b.person_id FROM speaker_bindings b
           JOIN precise_segments p ON p.id=b.current_segment_id
           LEFT JOIN local_speaker_assignments a ON a.segment_id=p.id
           LEFT JOIN visible v ON v.speaker_scope=p.speaker_scope AND v.speaker_label=p.speaker_label
           WHERE b.origin='automatic' AND b.state='active'
             AND (a.group_id IS NOT NULL OR v.speaker_label IS NOT NULL);
         -- v30 hid automatic bindings without a visible speaker. Never expose
         -- those for the first time without evaluating the utterance itself.
         UPDATE voice_observations SET matched_generation=0 WHERE state='ready' AND segment_id IN (
           SELECT current_segment_id FROM speaker_bindings b
           WHERE origin='automatic' AND state='active' AND NOT EXISTS(
             SELECT 1 FROM voice_historical_bindings h WHERE h.binding_id=b.id));
         -- Completed, unassigned v30 comparisons are not gallery samples.
         DELETE FROM voice_observations WHERE state='ready' AND matched_generation>0
           AND NOT EXISTS(SELECT 1 FROM speaker_bindings b
             WHERE b.current_segment_id=voice_observations.segment_id AND b.state='active');
         -- v30 queued indistinguishable work for assignment and enrollment.
         -- Keep the gallery, but do not turn unfinished assignments into samples.
         DELETE FROM voice_enrollment_requests;
         UPDATE voice_enrollments SET state='stale',error_code='identity_changed'
           WHERE state IN ('pending','processing');
         UPDATE voice_enrollments SET vector=NULL,score=NULL
           WHERE state IN ('stale','unavailable') AND (vector IS NOT NULL OR score IS NOT NULL);
         UPDATE voice_samples SET vector=X'' WHERE revoked_ms IS NOT NULL AND length(vector)>0
           AND NOT EXISTS(SELECT 1 FROM core_migrations WHERE name='explicit_samples_v1');
         CREATE TRIGGER IF NOT EXISTS voice_history_change AFTER UPDATE ON speaker_bindings
           WHEN old.origin='automatic' AND (new.state!='active' OR new.origin!='automatic'
             OR new.person_id!=old.person_id OR new.current_segment_id IS NOT old.current_segment_id)
           BEGIN DELETE FROM voice_historical_bindings WHERE binding_id=old.id; END;
         CREATE TRIGGER IF NOT EXISTS voice_history_delete AFTER DELETE ON speaker_bindings
           BEGIN DELETE FROM voice_historical_bindings WHERE binding_id=old.id; END;
         CREATE TRIGGER IF NOT EXISTS voice_revoked_sample_discard AFTER UPDATE OF revoked_ms ON voice_samples
           WHEN old.revoked_ms IS NULL AND new.revoked_ms IS NOT NULL BEGIN
             UPDATE voice_samples SET vector=X'' WHERE id=new.id;
             UPDATE speaker_bindings SET state='revoked',current_segment_id=NULL,updated_ms=new.revoked_ms
               WHERE id IN (SELECT binding_id FROM voice_historical_bindings WHERE person_id=new.person_id)
               AND NOT EXISTS(SELECT 1 FROM voice_samples WHERE person_id=new.person_id AND revoked_ms IS NULL);
         END;
         CREATE TRIGGER IF NOT EXISTS voice_history_sample_delete AFTER DELETE ON voice_samples
           WHEN old.revoked_ms IS NULL AND NOT EXISTS(
             SELECT 1 FROM voice_samples WHERE person_id=old.person_id AND revoked_ms IS NULL) BEGIN
             UPDATE speaker_bindings SET state='revoked',current_segment_id=NULL
               WHERE id IN (SELECT binding_id FROM voice_historical_bindings WHERE person_id=old.person_id);
         END;
         CREATE TRIGGER IF NOT EXISTS voice_enrollment_discard AFTER UPDATE OF state ON voice_enrollments
           WHEN new.state IN ('stale','unavailable') AND new.vector IS NOT NULL BEGIN
             UPDATE voice_enrollments SET vector=NULL,score=NULL WHERE id=new.id;
         END;",
    )
}
