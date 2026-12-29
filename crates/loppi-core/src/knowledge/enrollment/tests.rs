use super::super::tests::speaker_merge_fixture as fixture;
use super::*;
use crate::{cleanup, events};
use loppi_protocol::{CleanupMode, EventSources};

fn publish_voice(
    db: &mut Connection,
    work: &VoiceWork,
    vector: &[f32],
    quality: Option<VoiceQuality>,
    now: i64,
) -> Result<(), String> {
    crate::knowledge::publish_voice(db, work, vector, quality, now)?;
    if work.enrollment.is_none() {
        crate::knowledge::group_ready_for_test(db, work.segment_id, vector)?;
    }
    drain_enrollment(db, now)
}

fn person(db: &mut Connection) -> Uuid {
    let tx = db.transaction().unwrap();
    let p = create_person(&tx, "人工确认", 70000).unwrap();
    tx.commit().unwrap();
    p
}
fn bind_and_select(db: &mut Connection, id: Uuid, p: Uuid, entire: bool) {
    let tx = db.transaction().unwrap();
    bind_speaker(&tx, id, p, entire, 71000).unwrap();
    if entire
        || visible_segment(&tx, id)
            .unwrap()
            .is_some_and(|(_, start, end)| end - start >= MIN_VOICED_MS)
    {
        add_voice_sample(&tx, id, entire, 71001).unwrap();
    }
    tx.commit().unwrap();
    drain_enrollment(db, 71001).unwrap();
}
fn vector(n: usize) -> Vec<f32> {
    let mut v = vec![0.; VOICE_DIM];
    v[0] = 0.9;
    v[n + 1] = (1.0_f32 - 0.81).sqrt();
    v
}
fn q(ms: i64) -> Option<VoiceQuality> {
    Some(VoiceQuality {
        voiced_ms: ms,
        score: ms.min(10000),
    })
}
fn requested_part_count(db: &Connection) -> i64 {
    db.query_row(
        "SELECT json_array_length(parts_json) FROM voice_enrollment_requests",
        [],
        |r| r.get(0),
    )
    .unwrap()
}
fn count(db: &Connection, p: Uuid) -> usize {
    voice_samples(db, p).unwrap().len()
}
fn publish_next(db: &mut Connection, n: usize, ms: i64) -> VoiceWork {
    let work = take_voice(db, 72000).unwrap().unwrap();
    publish_voice(db, &work, &vector(n), q(ms), 72001).unwrap();
    work
}

#[test]
fn combines_only_confirmed_short_speech_and_tracks_every_member() {
    let (mut db, _, s) = fixture(&[
        ("A", 0, 1800),
        ("A", 2000, 3800),
        ("A", 4000, 5800),
        ("A", 6000, 7800),
    ]);
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, true);
    let work = take_voice(&mut db, 72000).unwrap().unwrap();
    assert_eq!(work.audio_ranges().len(), 4);
    assert_eq!(
        work.audio_ranges().iter().map(|(a, b)| b - a).sum::<i64>(),
        7200
    );
    publish_voice(&mut db, &work, &vector(0), q(7200), 72001).unwrap();
    assert_eq!(count(&db, p), 1);
    let samples = voice_samples(&db, p).unwrap();
    assert_eq!(samples[0].parts.len(), 4);
    assert_eq!(
        samples[0]
            .parts
            .iter()
            .map(|part| (part.started_ms, part.ended_ms))
            .collect::<Vec<_>>(),
        work.audio_ranges()
    );
    assert_eq!(samples[0].audio_available, Some(true));
    assert_eq!(
        db.query_row("SELECT count(*) FROM voice_sample_parts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        4
    );
    let tx = db.transaction().unwrap();
    unbind_speaker(&tx, s[2].id, false, 73000).unwrap();
    tx.commit().unwrap();
    assert_eq!(count(&db, p), 0);
    publish_voice(&mut db, &work, &vector(0), q(7200), 74000).unwrap();
    assert_eq!(
        count(&db, p),
        0,
        "late/replayed job cannot restore a revoked composite"
    );
}

#[test]
fn sample_playability_tracks_retained_audio_without_deleting_voice_identity() {
    let (mut db, _, s) = fixture(&[("A", 0, 1800), ("A", 2000, 3800), ("A", 4000, 5800)]);
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, true);
    publish_next(&mut db, 0, 5400);
    let before = voice_samples(&db, p).unwrap();
    assert_eq!(before[0].audio_available, Some(true));
    db.execute("UPDATE audio_blocks SET media_path=NULL", [])
        .unwrap();
    let after = voice_samples(&db, p).unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].parts.len(), 3);
    assert_eq!(after[0].audio_available, Some(false));
    assert_eq!(after[0].revision, before[0].revision);
}

#[test]
fn single_sentence_confirmation_does_not_borrow_neighbors() {
    let (mut db, _, s) = fixture(&[("A", 0, 1800), ("A", 2000, 3800), ("A", 4000, 5800)]);
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, false);
    assert!(take_voice(&mut db, 72000).unwrap().is_none());
    assert_eq!(count(&db, p), 0);
}

#[test]
fn pauses_interruptions_overlap_and_different_sources_break_combinations() {
    for entries in [
        vec![("A", 0, 1800), ("A", 4000, 5800)],
        vec![("A", 0, 1800), ("B", 1900, 2100), ("A", 2200, 4000)],
        vec![("A", 0, 1800), ("B", 1700, 1900), ("A", 2000, 3800)],
    ] {
        let (mut db, _, s) = fixture(&entries);
        let p = person(&mut db);
        bind_and_select(&mut db, s[0].id, p, true);
        assert_eq!(
            db.query_row("SELECT count(*) FROM voice_enrollments", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    let (mut db, _, s) = fixture(&[("A", 0, 1800), ("A", 2000, 3800)]);
    db.execute(
        "UPDATE precise_segments SET source='system' WHERE id=?1",
        [s[1].id.to_string()],
    )
    .unwrap();
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, true);
    assert!(take_voice(&mut db, 72000).unwrap().is_none());
}

#[test]
fn composite_rejects_missing_audio_between_individually_playable_parts() {
    // The fixture's wall-clock origin is 1000 ms. Only the pause at
    // [2800,3000) is affected; both individual utterances remain playable.
    for interruption in [
        "INSERT INTO media_gaps(id,source,started_ms,ended_ms,reason)
         VALUES('gap','microphone',2900,2901,'source_failure')",
        "INSERT INTO clear_ranges VALUES('raw',2900,2901,1,'raw_audio',71000)",
        "INSERT INTO clear_ranges VALUES('all',2800,3000,3,'all_data',71000)",
        "UPDATE audio_blocks SET ended_ms=2800,frames=86400;
         INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,
              frames,bytes,media_path,retention_decision,analysis_state,speech_active)
         VALUES('second','session','microphone',3000,4800,96000,86400,100,
             'media/microphone/second.opus','retain','complete',1)",
    ] {
        for phase in ["plan", "queue", "take", "publish"] {
            let (mut db, _, s) = fixture(&[("A", 0, 1800), ("A", 2000, 3800)]);
            let p = person(&mut db);
            let tx = db.transaction().unwrap();
            bind_speaker(&tx, s[0].id, p, true, 71000).unwrap();
            add_voice_sample(&tx, s[0].id, true, 71001).unwrap();
            tx.commit().unwrap();

            let interrupt = |db: &Connection| {
                db.execute_batch(interruption).unwrap();
                events::voice_manifest(db, "microphone", 1000, 2800).unwrap();
                events::voice_manifest(db, "microphone", 3000, 4800).unwrap();
            };
            if phase == "plan" {
                interrupt(&db);
            }
            let plan = prepare_request(&db).unwrap().unwrap();
            assert_eq!(
                plan.candidates.is_empty(),
                phase == "plan",
                "{interruption}"
            );
            if phase == "queue" {
                interrupt(&db);
            }
            publish_request(&mut db, &plan, 71002).unwrap();
            if phase == "take" {
                interrupt(&db);
            }
            if phase == "publish" {
                let work = take_voice(&mut db, 72000).unwrap().unwrap();
                interrupt(&db);
                publish_voice(&mut db, &work, &vector(0), q(3600), 72001).unwrap();
            }
            assert!(take_voice(&mut db, 73000).unwrap().is_none());
            let unavailable: i64 = db
                .query_row(
                    "SELECT count(*) FROM voice_enrollments
                 WHERE state='unavailable' AND error_code='audio_unavailable' AND vector IS NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(
                unavailable,
                i64::from(matches!(phase, "take" | "publish")),
                "{phase} {interruption}"
            );
            assert_eq!(count(&db, p), 0);
        }
    }
}

#[test]
fn composite_clock_skew_requires_continuous_frames_in_one_session() {
    let (db, _, _) = fixture(&[("A", 0, 1800), ("A", 2000, 3800)]);
    db.execute_batch(
        "UPDATE audio_blocks SET ended_ms=2900,frames=91200;
         INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,
           frames,bytes,media_path,retention_decision,analysis_state,speech_active)
         VALUES('tail','session','microphone',2905,5000,91200,100560,100,
             'media/microphone/tail.opus','retain','complete',1);",
    )
    .unwrap();
    let valid = || retained_span(&db, "microphone", 1000, 4800).unwrap();
    assert!(valid());
    db.execute(
        "UPDATE audio_blocks SET sample_start=91440 WHERE id='tail'",
        [],
    )
    .unwrap();
    assert!(!valid());
    db.execute(
        "UPDATE audio_blocks SET sample_start=91200,session_id='other' WHERE id='tail'",
        [],
    )
    .unwrap();
    assert!(!valid());
}

#[test]
fn composite_breaks_at_a_real_gap_and_keeps_silence_on_the_selected_track() {
    let (mut db, _, s) = fixture(&[("A", 0, 1800), ("A", 2000, 3800), ("A", 4000, 5800)]);
    db.execute_batch(
        "INSERT INTO media_gaps(id,source,started_ms,ended_ms,reason) VALUES
           ('local','microphone',2800,3000,'manual_pause'),
           ('other','system',4800,NULL,'source_failure');
         INSERT INTO clear_ranges VALUES
           ('other',4800,5000,2,'raw_audio',71000),
           ('earlier',0,3000,1,'all_data',71000),
           ('later',6800,7200,1,'raw_audio',71000);
         UPDATE audio_blocks SET ended_ms=4800,frames=182400;
         INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,
           frames,bytes,media_path,retention_decision,analysis_state,speech_active)
         VALUES('silent','session','microphone',4800,5000,182400,9600,100,
             'media/microphone/silence.opus','retain','complete',0),
           ('tail','session','microphone',5000,6800,192000,86400,100,
             'media/microphone/tail.opus','retain','complete',1);",
    )
    .unwrap();
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, true);
    let work = publish_next(&mut db, 0, 3600);
    assert_eq!(work.audio_ranges(), [(3000, 4800), (5000, 6800)]);
    assert_eq!(count(&db, p), 1);
}

#[test]
fn quality_requires_enough_active_audio_and_rejects_clipping_and_silence() {
    assert!(enrollment_quality(&vec![0.1; 16000 * 2]).is_none());
    assert!(enrollment_quality(&vec![0.001; 16000 * 6]).is_none());
    assert!(enrollment_quality(&vec![1.; 16000 * 6]).is_none());
    let mut mostly_silent = vec![0.; 16000 * 6];
    mostly_silent[..16000 * 3].fill(0.1);
    assert!(enrollment_quality(&mostly_silent).is_none());
    assert!(enrollment_quality(&vec![0.1; 16000 * 6]).is_none());
    let varied = (0..16000 * 6)
        .map(|i| if i / 1600 % 2 == 0 { 0.1 } else { 0.04 })
        .collect::<Vec<_>>();
    let good = enrollment_quality(&varied).unwrap();
    assert_eq!(good.voiced_ms, 6000);
    assert!(good.score > enrollment_quality(&varied[..16000 * 3]).unwrap().score);
    assert!(enrollment_quality(&varied[..40000]).is_none());
    assert!(query_quality(&varied[..40000]).is_some());
    assert!(query_quality(&varied[..31999]).is_none());
    let mut seed = 33u32;
    let noise = (0..80000)
        .map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed as f32 / u32::MAX as f32 - 0.5) * 0.1
        })
        .collect::<Vec<_>>();
    assert!(query_quality(&noise).is_none());
    assert!(enrollment_quality(&noise).is_none());
    assert!(enrollment_quality(&[f32::NAN; 320]).is_none());
}

#[test]
fn automatic_and_manual_names_do_not_enroll_without_deliberate_selection() {
    let (mut db, _, s) = fixture(&[("A", 0, 4000), ("B", 6000, 10000), ("C", 12000, 16000)]);
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, false);
    publish_next(&mut db, 0, 4000);
    // A normal query embedding must never be consumed as a training sample.
    publish_next(&mut db, 1, 4000);
    while match_one_ready(&mut db, 73000).unwrap() {}
    assert_eq!(count(&db, p), 1);
    let tx = db.transaction().unwrap();
    tx.execute(
        "INSERT OR REPLACE INTO speaker_bindings
         (id,original_segment_id,current_segment_id,person_id,source,started_ms,ended_ms,origin,state,created_ms,updated_ms)
         VALUES('auto',?1,?1,?2,'microphone',7000,11000,'automatic','active',1,1)",
        params![s[1].id.to_string(),p.to_string()],
    ).unwrap();
    assert!(add_voice_sample(&tx, s[1].id, false, 73001).is_err());
    bind_speaker(&tx, s[1].id, p, false, 73002).unwrap();
    tx.commit().unwrap();
    drain_enrollment(&mut db, 73003).unwrap();
    assert_eq!(
        count(&db, p),
        1,
        "manual confirmation is separate from enrollment"
    );
    let tx = db.transaction().unwrap();
    add_voice_sample(&tx, s[1].id, false, 73004).unwrap();
    tx.commit().unwrap();
    publish_next(&mut db, 1, 4000);
    assert_eq!(
        count(&db, p),
        2,
        "a deliberately selected diverse sample is admitted"
    );
    bind_and_select(&mut db, s[2].id, p, false);
    publish_next(&mut db, 0, 4000);
    assert_eq!(
        count(&db, p),
        2,
        "identical embedding is not a useful third sample"
    );
}

#[test]
fn better_duplicate_replaces_lower_quality_and_scene_cap_keeps_best() {
    let (mut db, _, s) = fixture(&[
        ("A", 0, 4000),
        ("A", 5000, 11000),
        ("A", 12000, 18000),
        ("A", 19000, 25000),
        ("A", 26000, 34000),
    ]);
    let p = person(&mut db);
    for (i, (n, ms)) in [(0, 4000), (0, 6000), (1, 6000), (2, 6000), (3, 8000)]
        .into_iter()
        .enumerate()
    {
        bind_and_select(&mut db, s[i].id, p, false);
        publish_next(&mut db, n, ms);
        if i == 0 {
            db.execute("INSERT INTO speaker_bindings(id,original_segment_id,current_segment_id,
                person_id,source,started_ms,ended_ms,origin,state,created_ms,updated_ms)
                VALUES('old','outside','outside',?1,'microphone',40000,43000,'automatic','active',1,1)",
                [p.to_string()]).unwrap();
            db.execute(
                "INSERT INTO voice_historical_bindings VALUES('old',?1)",
                [p.to_string()],
            )
            .unwrap();
        }
        if i == 1 {
            let state: String = db
                .query_row(
                    "SELECT state FROM speaker_bindings WHERE id='old'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(
                state, "active",
                "replacing the last sample must retain old names"
            );
            assert_eq!(count(&db, p), 1);
            assert_eq!(
                voice_samples(&db, p).unwrap()[0].started_ms,
                s[1].started_ms
            );
        }
    }
    assert_eq!(count(&db, p), 3);
    assert!(
        voice_samples(&db, p)
            .unwrap()
            .iter()
            .any(|v| v.started_ms == 27000)
    );
}

#[test]
fn inconsistent_voice_and_other_person_conflict_cannot_poison_library() {
    let (mut db, _, s) = fixture(&[
        ("A", 0, 4000),
        ("B", 5000, 9000),
        ("C", 10000, 14000),
        ("D", 15000, 19000),
    ]);
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, false);
    publish_next(&mut db, 0, 4000);
    let other = person(&mut db);
    bind_and_select(&mut db, s[1].id, other, false);
    publish_next(&mut db, 0, 4000);
    assert_eq!(
        count(&db, other),
        0,
        "same voice conflicts with a different named identity"
    );
    bind_and_select(&mut db, s[2].id, p, false);
    let work = take_voice(&mut db, 72000).unwrap().unwrap();
    let mut foreign = vec![0.; VOICE_DIM];
    foreign[100] = 1.;
    publish_voice(&mut db, &work, &foreign, q(4000), 72001).unwrap();
    assert_eq!(
        count(&db, p),
        1,
        "inconsistent samples are skipped, name remains confirmed"
    );
    assert_eq!(
        db.query_row(
            "SELECT person_id FROM speaker_bindings WHERE current_segment_id=?1 AND state='active'",
            [s[2].id.to_string()],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        p.to_string()
    );
}

#[test]
fn late_composite_rechecks_binding_retranscription_deletion_and_restart() {
    for mutation in ["unbind", "rebind", "retranscribe", "delete"] {
        let (mut db, event, s) = fixture(&[("A", 0, 1800), ("A", 2000, 3800), ("A", 4000, 5800)]);
        let p = person(&mut db);
        bind_and_select(&mut db, s[0].id, p, true);
        let work = take_voice(&mut db, 72000).unwrap().unwrap();
        recover_voice(&db).unwrap();
        let resumed = take_voice(&mut db, 73000).unwrap().unwrap();
        assert_eq!(work.segment_id, resumed.segment_id);
        let tx = db.transaction().unwrap();
        match mutation {
            "unbind" => unbind_speaker(&tx, s[1].id, false, 74000).unwrap(),
            "rebind" => {
                let other = create_person(&tx, "纠正", 74000).unwrap();
                bind_speaker(&tx, s[1].id, other, false, 74000).unwrap();
            }
            "retranscribe" => pending_event_corrections(&tx, event, 74000).unwrap(),
            _ => delete_person(&tx, p).unwrap(),
        }
        tx.commit().unwrap();
        publish_voice(&mut db, &resumed, &vector(0), q(5400), 75000).unwrap();
        assert_eq!(count(&db, p), 0, "{mutation}");
    }
}

#[test]
fn raw_cleanup_preserves_samples_but_full_cleanup_removes_composite_evidence() {
    for mode in [CleanupMode::RawAudio, CleanupMode::AllData] {
        let (mut db, _, s) = fixture(&[
            ("A", 0, 1800),
            ("A", 2000, 3800),
            ("A", 4000, 5800),
            ("A", 9000, 10800),
            ("A", 11000, 12800),
        ]);
        let p = person(&mut db);
        bind_and_select(&mut db, s[0].id, p, true);
        publish_next(&mut db, 0, 5400);
        assert_eq!(count(&db, p), 1);
        // No physical files are touched in this isolated logical-cleanup regression.
        let preview =
            cleanup::preview(&db, 3100, 3200, EventSources::Microphone, mode, 73000).unwrap();
        let scope = cleanup::verified_scope(&db, preview.token, true, 73000).unwrap();
        let prepared = cleanup::PreparedMedia {
            originals: vec![],
            replacements: vec![],
        };
        let tx = db.transaction().unwrap();
        cleanup::apply(&tx, &scope, &prepared, 73001).unwrap();
        tx.commit().unwrap();
        assert_eq!(
            count(&db, p),
            if mode == CleanupMode::RawAudio { 1 } else { 0 }
        );
    }
}

#[test]
fn user_removed_composite_is_not_recreated_by_replay() {
    let (mut db, _, s) = fixture(&[("A", 0, 1800), ("A", 2000, 3800), ("A", 4000, 5800)]);
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, true);
    let work = publish_next(&mut db, 0, 5400);
    let sample = voice_samples(&db, p).unwrap()[0].id;
    let tx = db.transaction().unwrap();
    remove_voice_sample(&tx, sample, 73000).unwrap();
    tx.commit().unwrap();
    publish_voice(&mut db, &work, &vector(0), q(5400), 74000).unwrap();
    assert_eq!(count(&db, p), 0);
}

fn add_scene(db: &mut Connection, start: i64) -> Vec<loppi_protocol::PreciseSegment> {
    let block = Uuid::new_v4().to_string();
    db.execute("INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active)
      VALUES(?1,'test','microphone',?2,?3,0,2880000,100,'media/microphone/test.opus','retain','complete',1)",params![block,start,start+60000]).unwrap();
    let event = events::create_event(
        db,
        start,
        start + 60000,
        "补充场次",
        EventSources::Microphone,
        61000,
    )
    .unwrap();
    let task = events::take_task(db, loppi_protocol::CloudProvider::Asr, 62000)
        .unwrap()
        .unwrap();
    let utterances = (0..3)
        .map(|i| crate::cloud::AsrUtterance {
            words: None,
            start_ms: i * 5000,
            end_ms: i * 5000 + 4000,
            text: "合格的人工样例".into(),
            speaker: Some("A".into()),
        })
        .collect::<Vec<_>>();
    events::publish_asr(db, &task, &utterances, 62001).unwrap();
    events::event_detail(db, event, 0, 20)
        .unwrap()
        .precise_segments
}

#[test]
fn total_sample_count_is_bounded_across_scenes_and_model_scoped() {
    let (mut db, _, s) = fixture(&[("A", 0, 4000), ("A", 5000, 9000), ("A", 10000, 14000)]);
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, true);
    for n in 0..3 {
        publish_next(&mut db, n, 4000);
    }
    for scene in 1..10 {
        let s = add_scene(&mut db, 100000 * scene);
        bind_and_select(&mut db, s[0].id, p, true);
        for n in 0..3 {
            publish_next(&mut db, (scene * 3 + n) as usize, 4000);
        }
    }
    assert_eq!(count(&db, p), 24);
    let largest:i64=db.query_row("SELECT max(n) FROM(SELECT count(*) n FROM voice_samples s JOIN voice_sample_quality q ON q.sample_id=s.id WHERE revoked_ms IS NULL GROUP BY person_id,model_version,source,bucket)",[],|r|r.get(0)).unwrap();
    assert_eq!(largest, 3);
}

#[test]
fn legacy_library_migration_is_atomic_idempotent_and_deduplicates() {
    let (mut db, _, s) = fixture(&[("A", 0, 4000), ("A", 5000, 11000), ("A", 12000, 16000)]);
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, true);
    for (i, segment) in s.iter().enumerate() {
        db.execute(
            "INSERT INTO voice_samples VALUES(?1,?2,?3,'microphone',?4,?5,?6,?7,70000,NULL)",
            params![
                Uuid::new_v4().to_string(),
                p.to_string(),
                segment.id.to_string(),
                segment.started_ms,
                segment.ended_ms,
                encode_vector(&vector(0)).unwrap(),
                VOICE_MODEL_VERSION
            ],
        )
        .unwrap();
        if i == 2 {
            db.execute(
                "UPDATE speaker_bindings SET origin='automatic' WHERE current_segment_id=?1",
                [segment.id.to_string()],
            )
            .unwrap();
        }
    }
    db.execute(
        "DELETE FROM core_migrations WHERE name='voice_enrollment_v1'",
        [],
    )
    .unwrap();
    crate::knowledge::init(&db).unwrap();
    assert_eq!(count(&db, p), 1);
    assert_eq!(
        voice_samples(&db, p).unwrap()[0].started_ms,
        s[1].started_ms
    );
    let generation: i64 = db
        .query_row("SELECT generation FROM identity_state", [], |r| r.get(0))
        .unwrap();
    crate::knowledge::init(&db).unwrap();
    assert_eq!(
        generation,
        db.query_row("SELECT generation FROM identity_state", [], |r| r
            .get::<_, i64>(0))
            .unwrap()
    );
}

#[test]
fn pending_composite_is_cancelled_by_raw_cleanup_and_not_resurrected() {
    let (mut db, _, s) = fixture(&[("A", 0, 1800), ("A", 2000, 3800), ("A", 4000, 5800)]);
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, true);
    let work = take_voice(&mut db, 72000).unwrap().unwrap();
    let preview = cleanup::preview(
        &db,
        3100,
        3200,
        EventSources::Microphone,
        CleanupMode::RawAudio,
        73000,
    )
    .unwrap();
    assert_eq!(preview.voice_extractions_awaiting_audio, 1);
    let scope = cleanup::verified_scope(&db, preview.token, false, 73000).unwrap();
    let tx = db.transaction().unwrap();
    cleanup::apply(
        &tx,
        &scope,
        &cleanup::PreparedMedia {
            originals: vec![],
            replacements: vec![],
        },
        73001,
    )
    .unwrap();
    tx.commit().unwrap();
    publish_voice(&mut db, &work, &vector(0), q(5400), 74000).unwrap();
    assert_eq!(count(&db, p), 0);
}

#[test]
fn composite_retries_are_durable_and_bounded() {
    let (mut db, _, s) = fixture(&[("A", 0, 1800), ("A", 2000, 3800), ("A", 4000, 5800)]);
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, true);
    let work = take_voice(&mut db, 72000).unwrap().unwrap();
    fail_voice(&db, work.segment_id, "resource_deferred", 72001).unwrap();
    assert_eq!(
        db.query_row("SELECT attempts FROM voice_enrollments", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    let mut when = 100000;
    for _ in 0..4 {
        let work = take_voice(&mut db, when).unwrap().unwrap();
        fail_voice(&db, work.segment_id, "worker_timeout", when).unwrap();
        when += 400000;
    }
    assert!(take_voice(&mut db, when).unwrap().is_none());
    assert_eq!(
        db.query_row("SELECT state FROM voice_enrollments", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "unavailable"
    );
}

fn composite_pcm(
    db: &Connection,
    work: &VoiceWork,
    input: &[f32],
    directory: &std::path::Path,
) -> Vec<f32> {
    let id = Uuid::new_v4();
    let path = directory.join("media/microphone");
    let mut block = crate::media::OpusBlock::create(&path, id).unwrap();
    let mut audio = vec![0.; 48000 * 8];
    let selected = input.len().min(audio.len());
    audio[..selected].copy_from_slice(&input[..selected]);
    block.push(&audio).unwrap();
    block.seal().unwrap();
    db.execute(
        "UPDATE audio_blocks SET media_path=?1,frames=?2,ended_ms=9000 WHERE id='speaker-test'",
        params![format!("media/microphone/{id}.opus"), audio.len() as i64],
    )
    .unwrap();
    let manifests = work
        .audio_ranges()
        .iter()
        .map(|(a, b)| events::voice_manifest(db, &work.source, *a, *b).unwrap())
        .collect::<Vec<_>>();
    events::voice_input_16k(directory, &manifests, true, &mut Default::default()).unwrap()
}

#[test]
fn real_opus_assembly_excludes_gaps_and_preserves_selected_sample_duration() {
    let (mut db, _, s) = fixture(&[("A", 0, 1800), ("A", 2000, 3800), ("A", 4000, 5800)]);
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, true);
    let work = take_voice(&mut db, 72000).unwrap().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let input = (0..48000 * 6)
        .map(|n| 0.2 * (n as f32 * 220.0 * std::f32::consts::TAU / 48000.0).sin())
        .collect::<Vec<_>>();
    let pcm = composite_pcm(&db, &work, &input, dir.path());
    assert_eq!(pcm.len(), 16000 * 5400 / 1000);
    // A stationary 220 Hz tone proves assembly but must not become a voiceprint.
    assert!(enrollment_quality(&pcm).is_none());
    let varied = pcm
        .iter()
        .enumerate()
        .map(|(i, x)| if i / 1600 % 2 == 0 { *x } else { *x * 0.25 })
        .collect::<Vec<_>>();
    assert!(enrollment_quality(&varied).is_some());
}

#[test]
#[ignore = "explicit local model smoke: LOPPI_ENROLLMENT_PCM (48k mono f32le synthetic speech), LOPPI_ENROLLMENT_MODEL and LOPPI_ENROLLMENT_WORKER"]
fn local_model_composite_enrollment_smoke() {
    let input = std::fs::read(std::env::var("LOPPI_ENROLLMENT_PCM").unwrap()).unwrap();
    let pcm = input
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect::<Vec<_>>();
    let (mut db, _, s) = fixture(&[
        ("A", 0, 1800),
        ("A", 2000, 3800),
        ("A", 4000, 5800),
        ("A", 6000, 7800),
    ]);
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, true);
    let work = take_voice(&mut db, 72000).unwrap().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let audio = composite_pcm(&db, &work, &pcm, dir.path());
    let quality = enrollment_quality(&audio).expect("synthetic speech passes enrollment gate");
    let mut worker = crate::analysis::AnalysisClient::start(
        std::path::Path::new(&std::env::var("LOPPI_ENROLLMENT_WORKER").unwrap()),
        "embed",
        std::path::Path::new(&std::env::var("LOPPI_ENROLLMENT_MODEL").unwrap()),
    )
    .unwrap();
    let vector: Vec<f32> = worker
        .request(
            "microphone",
            "voice",
            0,
            &audio,
            true,
            std::time::Duration::from_secs(30),
            &|| false,
        )
        .unwrap();
    assert_eq!(vector.len(), VOICE_DIM);
    publish_voice(&mut db, &work, &vector, Some(quality), 72001).unwrap();
    assert_eq!(count(&db, p), 1);
    eprintln!(
        "local PCM -> Opus -> selected short ranges -> 16k -> CampPlus -> human-evidence enrollment PASS; {} voiced ms",
        quality.voiced_ms
    );
}

#[test]
fn unlabeled_short_utterance_preserves_new_and_existing_person_confirmation() {
    let (mut db, _, s) = fixture(&[("A", 0, 1800)]);
    db.execute(
        "UPDATE precise_segments SET speaker_label=NULL WHERE id=?1",
        [s[0].id.to_string()],
    )
    .unwrap();
    let tx = db.transaction().unwrap();
    let p = create_person(&tx, "无标签也保留姓名", 70000).unwrap();
    bind_speaker(&tx, s[0].id, p, false, 70001).unwrap();
    tx.commit().unwrap();
    bind_and_select(&mut db, s[0].id, p, false);
    assert_eq!(people(&db).unwrap()[0].id, p);
    assert_eq!(count(&db, p), 0);
    assert_eq!(
        db.query_row(
            "SELECT person_id FROM speaker_bindings WHERE current_segment_id=?1 AND state='active'",
            [s[0].id.to_string()],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        p.to_string()
    );
    assert!(take_voice(&mut db, 72000).unwrap().is_none());
}

#[test]
fn explicit_human_group_survives_cleanup_of_external_acoustic_support() {
    let (mut db, event, s) = fixture(&[
        ("A", 0, 1800),
        ("B", 2000, 3800),
        ("A", 10000, 14000),
        ("B", 15000, 19000),
        ("A", 20000, 24000),
        ("B", 25000, 29000),
    ]);
    for _ in 0..4 {
        publish_next(&mut db, 0, 4000);
    }
    let detail = events::event_detail(&db, event, 0, 20).unwrap();
    assert_eq!(
        detail.precise_segments[0].speaker,
        detail.precise_segments[1].speaker
    );
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, true);
    // The selection also requests independent fresh extractions for the
    // four long sentences. Only the composite should survive their cleanup.
    let work = (0..5)
        .map(|_| take_voice(&mut db, 72000).unwrap().unwrap())
        .find(|work| work.audio_ranges().len() == 2)
        .unwrap();
    let preview = cleanup::preview(
        &db,
        11000,
        30000,
        EventSources::Microphone,
        CleanupMode::AllData,
        73000,
    )
    .unwrap();
    let scope = cleanup::verified_scope(&db, preview.token, true, 73000).unwrap();
    let tx = db.transaction().unwrap();
    cleanup::apply(
        &tx,
        &scope,
        &cleanup::PreparedMedia {
            originals: vec![],
            replacements: vec![],
        },
        73001,
    )
    .unwrap();
    tx.commit().unwrap();
    let detail = events::event_detail(&db, event, 0, 20).unwrap();
    // Explicitly confirmed membership survives loss of automatic merge evidence.
    assert_eq!(
        detail.precise_segments[0].speaker,
        detail.precise_segments[1].speaker
    );
    publish_voice(&mut db, &work, &vector(0), q(3600), 74000).unwrap();
    assert_eq!(count(&db, p), 1);
}

#[test]
fn candidate_scope_never_crosses_group_target_or_version() {
    for boundary in ["group", "target", "version"] {
        let (mut db, _, s) = fixture(&[("A", 0, 1800), ("B", 2000, 3800)]);
        let p = person(&mut db);
        bind_and_select(&mut db, s[0].id, p, false);
        bind_and_select(&mut db, s[1].id, p, false);
        if boundary != "group" {
            // Explicit stable local group makes the target/version check decisive.
            for segment in &s {
                db.execute(
                    "INSERT INTO local_speaker_assignments VALUES(?1,'test-shared',70000)",
                    [segment.id.to_string()],
                )
                .unwrap();
            }
            let task: String = db
                .query_row(
                    "SELECT task_id FROM precise_segments WHERE id=?1",
                    [s[1].id.to_string()],
                    |r| r.get(0),
                )
                .unwrap();
            // Clone a completed cloud task using its current schema, then change only its target.
            db.execute_batch("CREATE TEMP TABLE task_copy AS SELECT * FROM cloud_tasks WHERE 0;")
                .unwrap();
            db.execute(
                "INSERT INTO task_copy SELECT * FROM cloud_tasks WHERE id=?1",
                [task],
            )
            .unwrap();
            let new_task = Uuid::new_v4().to_string();
            db.execute("UPDATE task_copy SET id=?1", [&new_task])
                .unwrap();
            if boundary == "target" {
                let existing: String = db
                    .query_row("SELECT target_id FROM task_copy", [], |r| r.get(0))
                    .unwrap();
                db.execute_batch(
                    "CREATE TEMP TABLE event_copy AS SELECT * FROM named_events WHERE 0;",
                )
                .unwrap();
                db.execute(
                    "INSERT INTO event_copy SELECT * FROM named_events WHERE id=?1",
                    [existing],
                )
                .unwrap();
                let event = Uuid::new_v4().to_string();
                db.execute("UPDATE event_copy SET id=?1", [&event]).unwrap();
                db.execute_batch("INSERT INTO named_events SELECT * FROM event_copy;")
                    .unwrap();
                db.execute("UPDATE task_copy SET target_id=?1", [event])
                    .unwrap();
            } else {
                // A historical version is not eligible even if labels and binding are identical.
                db.execute(
                    "UPDATE task_copy SET target_version='historical-version'",
                    [],
                )
                .unwrap();
            }
            db.execute_batch("INSERT INTO cloud_tasks SELECT * FROM task_copy;")
                .unwrap();
            db.execute(
                "UPDATE precise_segments SET task_id=?1 WHERE id=?2",
                params![new_task, s[1].id.to_string()],
            )
            .unwrap();
        }
        let tx = db.transaction().unwrap();
        request(&tx, &[s[0].id, s[1].id], p, 71000).unwrap();
        tx.commit().unwrap();
        drain_enrollment(&mut db, 71_001).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM voice_enrollments", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0,
            "{boundary}"
        );
    }
}

#[test]
fn stale_global_screening_cannot_admit_after_library_changes() {
    let (mut db, _, s) = fixture(&[("A", 0, 4000), ("A", 5000, 9000)]);
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, true);
    publish_next(&mut db, 0, 4000);
    let work = take_voice(&mut db, 72000).unwrap().unwrap();
    crate::knowledge::publish_voice(&mut db, &work, &vector(1), q(4000), 72001).unwrap();
    let input = prepare_enrollment(&db).unwrap().unwrap();
    let allowed = VoiceMatcher::default()
        .allows_enrollment(&input.matching, &input.person, |after| {
            match_sample_page(&db, &input.matching, after)
        })
        .unwrap();
    let sample = voice_samples(&db, p).unwrap()[0].id;
    let tx = db.transaction().unwrap();
    remove_voice_sample(&tx, sample, 73000).unwrap();
    tx.commit().unwrap();
    assert!(!publish_enrollment(&mut db, &input, allowed, 74000).unwrap());
    assert_eq!(count(&db, p), 0);
    drain_enrollment(&mut db, 75000).unwrap();
    assert_eq!(
        count(&db, p),
        1,
        "new snapshot can screen the still-confirmed different sentence"
    );
}

#[test]
fn enrollment_global_scoring_uses_bounded_pages_outside_store_lock() {
    let (mut db, _, s) = fixture(&[("A", 0, 4000)]);
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, false);
    let work = take_voice(&mut db, 72000).unwrap().unwrap();
    crate::knowledge::publish_voice(&mut db, &work, &vector(0), q(4000), 72001).unwrap();
    let mut different = vec![0.; VOICE_DIM];
    different[100] = 1.;
    for n in 0..300 {
        let other = Uuid::new_v4().to_string();
        db.execute(
            "INSERT INTO people VALUES(?1,'Synthetic person',1,1)",
            [&other],
        )
        .unwrap();
        let tx = db.transaction().unwrap();
        tx.commit().unwrap();
        db.execute(
            "INSERT INTO voice_samples VALUES(?1,?2,'unrelated','system',0,4000,?3,?4,1,NULL)",
            params![
                format!("outside-{n:04}"),
                other,
                encode_vector(&different).unwrap(),
                VOICE_MODEL_VERSION
            ],
        )
        .unwrap();
    }
    let store = std::sync::Mutex::new(db);
    let input = prepare_enrollment(&store.lock().unwrap()).unwrap().unwrap();
    let mut reads = 0;
    let allowed = VoiceMatcher::default()
        .allows_enrollment(&input.matching, &input.person, |after| {
            // The same owner mutex is available for each bounded page, never held by scoring.
            let guard = store
                .try_lock()
                .expect("global scoring must not hold Store");
            let page = match_sample_page(&guard, &input.matching, after)?;
            assert!(page.len() <= 256);
            reads += 1;
            Ok(page)
        })
        .unwrap();
    assert_eq!(reads, 2);
    assert!(allowed);
    assert!(publish_enrollment(&mut store.lock().unwrap(), &input, allowed, 73000).unwrap());
    assert_eq!(count(&store.lock().unwrap(), p), 1);
}

#[test]
fn extracted_candidate_survives_restart_and_raw_cleanup_without_requiring_model() {
    let (mut db, _, s) = fixture(&[("A", 0, 1800), ("A", 2000, 3800), ("A", 4000, 5800)]);
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, true);
    let work = take_voice(&mut db, 72000).unwrap().unwrap();
    crate::knowledge::publish_voice(&mut db, &work, &vector(0), q(5400), 72001).unwrap();
    assert_eq!(
        count(&db, p),
        0,
        "identity is saved before background library screening"
    );
    let preview = cleanup::preview(
        &db,
        3100,
        3200,
        EventSources::Microphone,
        CleanupMode::RawAudio,
        73000,
    )
    .unwrap();
    assert_eq!(preview.voice_extractions_awaiting_audio, 0);
    let scope = cleanup::verified_scope(&db, preview.token, false, 73000).unwrap();
    let tx = db.transaction().unwrap();
    cleanup::apply(
        &tx,
        &scope,
        &cleanup::PreparedMedia {
            originals: vec![],
            replacements: vec![],
        },
        73001,
    )
    .unwrap();
    tx.commit().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loppi.sqlite");
    db.execute("VACUUM INTO ?1", [path.to_str().unwrap()])
        .unwrap();
    drop(db);
    let mut reopened = crate::Store::new(Connection::open(path).unwrap())
        .unwrap()
        .db;
    recover_voice(&reopened).unwrap();
    drain_enrollment(&mut reopened, 74000).unwrap();
    assert_eq!(count(&reopened, p), 1);
}

#[test]
fn confirmation_commits_before_candidate_planning_and_survives_reopen() {
    let (mut db, _, segments) = fixture(&[("A", 0, 1800), ("A", 2000, 3800)]);
    let p = person(&mut db);
    let tx = db.transaction().unwrap();
    bind_speaker(&tx, segments[0].id, p, true, 71000).unwrap();
    add_voice_sample(&tx, segments[0].id, true, 71000).unwrap();
    tx.commit().unwrap();
    assert_eq!(people(&db).unwrap()[0].enrollment_pending, true);
    assert_eq!(
        db.query_row("SELECT count(*) FROM voice_enrollments", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    // Reopen an actual file-backed database, rather than merely reinitializing schema.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("restart.sqlite");
    db.execute("VACUUM INTO ?1", [path.to_str().unwrap()])
        .unwrap();
    drop(db);
    let mut db = crate::Store::new(Connection::open(&path).unwrap())
        .unwrap()
        .db;
    let plan = prepare_request(&db).unwrap().unwrap();
    publish_request(&mut db, &plan, 72000).unwrap();
    assert!(take_voice(&mut db, 72001).unwrap().is_some());
    assert_eq!(people(&db).unwrap()[0].id, p);
}

#[test]
fn late_preparation_cannot_train_a_reassigned_person() {
    let (mut db, _, s) = fixture(&[("A", 0, 1800), ("A", 2000, 3800)]);
    let first = person(&mut db);
    let second = person(&mut db);
    let tx = db.transaction().unwrap();
    bind_speaker(&tx, s[0].id, first, true, 71000).unwrap();
    add_voice_sample(&tx, s[0].id, true, 71000).unwrap();
    tx.commit().unwrap();
    let plan = prepare_request(&db).unwrap().unwrap();
    let tx = db.transaction().unwrap();
    bind_speaker(&tx, s[0].id, second, true, 71001).unwrap();
    add_voice_sample(&tx, s[0].id, true, 71001).unwrap();
    tx.commit().unwrap();
    publish_request(&mut db, &plan, 72000).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM voice_enrollments WHERE person_id=?1",
            [first.to_string()],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert!(prepare_request(&db).unwrap().is_some());
}

#[test]
fn short_confirmation_does_not_scan_unrelated_historical_speech() {
    let (mut db, event, s) = fixture(&[("A", 0, 1800), ("A", 2000, 3800)]);
    db.execute_batch("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<45000)
      INSERT INTO precise_segments SELECT 'history-'||x,'historical-task','microphone',x*2000,x*2000+1000,
        'synthetic','historical-scope','A' FROM n;").unwrap();
    let p = person(&mut db);
    let start = std::time::Instant::now();
    let tx = db.transaction().unwrap();
    bind_speaker(&tx, s[0].id, p, true, 71000).unwrap();
    add_voice_sample(&tx, s[0].id, true, 71000).unwrap();
    tx.commit().unwrap();
    assert!(
        start.elapsed() < std::time::Duration::from_secs(1),
        "confirmation took {:?}",
        start.elapsed()
    );
    let detail = events::event_detail(&db, event, 0, 20).unwrap();
    assert!(
        detail
            .precise_segments
            .iter()
            .all(|s| s.person_id == Some(p))
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM voice_enrollment_requests", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap(),
        1
    );
}

#[test]
fn acoustic_plan_runs_read_only_and_rejects_a_concurrent_human_edit() {
    let (mut db, _, s) = fixture(&[
        ("A", 0, 4000),
        ("A", 5000, 9000),
        ("B", 10000, 14000),
        ("B", 15000, 19000),
    ]);
    let bytes = encode_vector(&vector(0)).unwrap();
    db.execute(
        "UPDATE voice_observations SET state='ready',vector=?1,model_version=?2",
        params![bytes, VOICE_MODEL_VERSION],
    )
    .unwrap();
    db.execute_batch("PRAGMA query_only=ON").unwrap();
    let plan = prepare_session_merge(&db).unwrap().unwrap();
    db.execute_batch("PRAGMA query_only=OFF").unwrap();
    let p = person(&mut db);
    let tx = db.transaction().unwrap();
    bind_speaker(&tx, s[0].id, p, false, 71000).unwrap();
    tx.commit().unwrap();
    assert!(
        !publish_session_merge(&mut db, &plan).unwrap(),
        "stale acoustic computation must not publish after an edit"
    );
    assert_eq!(
        db.query_row(
            "SELECT person_id FROM speaker_bindings WHERE current_segment_id=?1 AND state='active'",
            [s[0].id.to_string()],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        p.to_string()
    );
}

#[test]
fn enrollment_preparation_keeps_the_request_after_an_evidence_read_failure() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    let (mut db, _, segments) = fixture(&[("A", 0, 1800), ("A", 2000, 3800)]);
    let p = person(&mut db);
    let tx = db.transaction().unwrap();
    bind_speaker(&tx, segments[0].id, p, true, 71_000).unwrap();
    add_voice_sample(&tx, segments[0].id, true, 71_000).unwrap();
    tx.commit().unwrap();
    db.flush_prepared_statement_cache();
    db.authorizer(Some(|context: AuthContext<'_>| match context.action {
        AuthAction::Read {
            table_name: "precise_segments",
            ..
        } => Authorization::Deny,
        _ => Authorization::Allow,
    }))
    .unwrap();

    assert!(prepare_request(&db).is_err());

    db.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)
        .unwrap();
    let plan = prepare_request(&db).unwrap().unwrap();
    assert_eq!(plan.candidates.len(), 1);
    publish_request(&mut db, &plan, 72_000).unwrap();
    assert!(prepare_request(&db).unwrap().is_none());
}

#[test]
fn enrollment_reuses_segment_queries_but_reads_current_evidence() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (mut db, _, segments) = fixture(&[("A", 0, 1800), ("A", 2000, 3800)]);
    let p = person(&mut db);
    let tx = db.transaction().unwrap();
    bind_speaker(&tx, segments[0].id, p, true, 71_000).unwrap();
    add_voice_sample(&tx, segments[0].id, true, 71_000).unwrap();
    tx.commit().unwrap();

    // SQLite authorizes column reads when compiling a statement, including
    // automatic recompilation of a prepared statement after binding new IDs.
    db.flush_prepared_statement_cache();
    let reads = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&reads);
    db.authorizer(Some(move |context: AuthContext<'_>| {
        if let AuthAction::Read {
            table_name: "precise_segments" | "voice_observation_quality",
            ..
        } = context.action
        {
            counter.fetch_add(1, Ordering::Relaxed);
        }
        Authorization::Allow
    }))
    .unwrap();
    let before = prepare_request(&db).unwrap().unwrap();
    assert!(reads.load(Ordering::Relaxed) > 0);
    db.execute(
        "UPDATE precise_segments SET ended_ms=ended_ms-100 WHERE id=?1",
        [segments[1].id.to_string()],
    )
    .unwrap();
    reads.store(0, Ordering::Relaxed);
    let after = prepare_request(&db).unwrap().unwrap();
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    assert_eq!(
        after.candidates[0].parts[1].end,
        before.candidates[0].parts[1].end - 100
    );
}

#[test]
#[ignore = "wall-clock fixture run separately by the required verification suite"]
fn long_scene_preparation_fits_the_background_read_budget() {
    let utterances: Vec<_> = (0..1000).map(|i| ("A", i * 50, i * 50 + 8)).collect();
    let (mut db, _, s) = fixture(&utterances);
    db.execute_batch("UPDATE precise_segments SET started_ms=1000+(started_ms-1000)*200,
        ended_ms=1000+(ended_ms-1000)*200;
      UPDATE named_events SET ended_ms=12000000;
      UPDATE cloud_tasks SET ended_ms=12000000;
      UPDATE event_asr_refs SET ended_ms=12000000;
      WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<45000)
      INSERT INTO precise_segments SELECT 'history-'||x,'historical-task','microphone',x*2000,x*2000+1000,
        'synthetic','historical-scope','A' FROM n;").unwrap();
    let p = person(&mut db);
    let start = std::time::Instant::now();
    let tx = db.transaction().unwrap();
    bind_speaker(&tx, s[0].id, p, true, 12001000).unwrap();
    add_voice_sample(&tx, s[0].id, true, 12001000).unwrap();
    tx.commit().unwrap();
    let confirmation = start.elapsed();
    let start = std::time::Instant::now();
    assert!(prepare_request(&db).unwrap().is_some());
    let preparation = start.elapsed();
    println!(
        "1000 scene members + 45000 unrelated historical segments: confirmation={confirmation:?}, preparation={preparation:?}"
    );
    assert!(confirmation < std::time::Duration::from_secs(1));
    assert!(preparation < std::time::Duration::from_secs(3));
}
#[test]
fn batch_speech_checks_match_direct_checks_across_nested_and_touching_intervals() {
    let (db, _, s) = fixture(&[
        ("A", 0, 6000),
        ("B", 1000, 1500),
        ("C", 3000, 4500),
        ("D", 6000, 7800),
        ("D", 7900, 9700),
    ]);
    let mut index = SceneSpeech::new();
    for row in &s {
        let (_, start, end) = visible_segment(&db, row.id).unwrap().unwrap();
        let direct = scene_has_other_segment(&db, None, row.id, None, start, end).unwrap();
        assert_eq!(direct, start < 7000);
        assert_eq!(
            scene_has_other_segment(&db, Some(&mut index), row.id, None, start, end).unwrap(),
            direct
        );
    }
    assert_eq!(index.len(), 1);
}

#[test]
fn composite_planning_keeps_the_maximum_eligible_gap_and_skips_isolated_speech() {
    let (mut db, _, s) = fixture(&[("A", 0, 2999), ("A", 4499, 5000), ("A", 18000, 20000)]);
    let p = person(&mut db);
    let tx = db.transaction().unwrap();
    bind_speaker(&tx, s[0].id, p, true, 71000).unwrap();
    add_voice_sample(&tx, s[0].id, true, 71000).unwrap();
    tx.commit().unwrap();
    let plan = prepare_request(&db).unwrap().unwrap();
    assert_eq!(requested_part_count(&db), 3);
    assert_eq!(plan.candidates.len(), 1);
    let parts = &plan.candidates[0].parts;
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0].segment_id, s[0].id);
    assert_eq!(parts[1].segment_id, s[1].id);
}

#[test]
fn dense_scene_preparation_does_not_rescan_every_earlier_utterance() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    fn work(size: i64) -> usize {
        let utterances: Vec<_> = (0..size).map(|i| ("A", i * 100, i * 100 + 80)).collect();
        let (mut db, _, s) = fixture(&utterances);
        db.execute_batch(
            "UPDATE precise_segments SET started_ms=1000+(started_ms-1000)*10,
          ended_ms=1000+(ended_ms-1000)*10;
          UPDATE named_events SET ended_ms=600000;
          UPDATE cloud_tasks SET ended_ms=600000;
          UPDATE event_asr_refs SET ended_ms=600000;
          UPDATE audio_blocks SET ended_ms=600000,frames=28752000;",
        )
        .unwrap();
        // Grow the unrelated audio history too. Rechecking every candidate
        // against the entire same-source history would be quadratic.
        db.execute(
            "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<?1)
             INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,
                 frames,bytes,media_path,retention_decision,analysis_state,speech_active)
             SELECT 'history-'||x,'old','microphone',-60000*x,60000-60000*x,
                 0,2880000,100,'media/microphone/old.opus','retain','complete',1 FROM n",
            [size * 8],
        )
        .unwrap();
        let p = person(&mut db);
        let tx = db.transaction().unwrap();
        bind_speaker(&tx, s[0].id, p, true, 71000).unwrap();
        add_voice_sample(&tx, s[0].id, true, 71000).unwrap();
        tx.commit().unwrap();
        db.execute_batch("PRAGMA query_only=ON").unwrap();
        // Count SQLite work rather than elapsed time on a shared CI machine.
        let steps = Arc::new(AtomicUsize::new(0));
        let n = Arc::clone(&steps);
        db.progress_handler(
            100,
            Some(move || {
                n.fetch_add(1, Ordering::Relaxed);
                false
            }),
        )
        .unwrap();
        let plan = prepare_request(&db).unwrap().unwrap();
        assert_eq!(requested_part_count(&db), size);
        assert_eq!(plan.candidates.len(), 12);
        steps.load(Ordering::Relaxed)
    }
    let small = work(128);
    let large = work(512);
    println!(
        "SQLite ticks for 128/512 short utterances with 1024/4096 old blocks: {small}/{large}"
    );
    assert!(
        large < small * 6,
        "four times the speech took {large} vs {small} progress ticks"
    );
}

#[test]
fn group_confirmation_keeps_only_visible_segments_once_across_shared_tasks() {
    let (db, _, s) = fixture(&[("A", 0, 1500), ("A", 1800, 3000), ("A", 3500, 5500)]);
    db.execute_batch(
        "UPDATE event_asr_refs SET ended_ms=4000;
        CREATE TEMP TABLE duplicate_event AS SELECT * FROM named_events;
        UPDATE duplicate_event SET id='shared-event';
        INSERT INTO named_events SELECT * FROM duplicate_event;
        INSERT INTO event_asr_refs
          SELECT 'shared-event',task_id,started_ms,ended_ms FROM event_asr_refs;",
    )
    .unwrap();
    let selected = current_scope_segments(&db, s[0].id, true).unwrap();
    assert_eq!(
        selected.iter().map(|r| r.0).collect::<Vec<_>>(),
        [s[0].id, s[1].id]
    );
    assert!(current_scope_segments(&db, s[2].id, true).is_err());
}

#[test]
fn manual_group_and_rename_do_not_learn_but_one_add_selects_only_the_sentence() {
    let (mut db, _, s) = fixture(&[("A", 0, 4000), ("A", 5000, 10000)]);
    db.execute("DELETE FROM voice_observations", []).unwrap();
    let tx = db.transaction().unwrap();
    let p = create_person(&tx, "未登记", 70_000).unwrap();
    bind_speaker(&tx, s[0].id, p, true, 70_001).unwrap();
    rename_person(&tx, p, "改名", 70_002).unwrap();
    assert!(!people(&tx).unwrap()[0].enrollment_pending);
    tx.commit().unwrap();
    assert!(take_voice(&mut db, 71_000).unwrap().is_none());
    let tx = db.transaction().unwrap();
    add_voice_sample(&tx, s[0].id, false, 71_001).unwrap();
    assert!(add_voice_sample(&tx, s[0].id, false, 71_002).is_err());
    tx.commit().unwrap();
    let work = publish_next(&mut db, 0, 4000);
    assert_eq!(work.audio_ranges(), vec![(s[0].started_ms, s[0].ended_ms)]);
    assert_eq!(count(&db, p), 1);
    assert!(take_voice(&mut db, 74_000).unwrap().is_none());
    let tx = db.transaction().unwrap();
    let sample = voice_samples(&tx, p).unwrap()[0].id;
    let revision = object_revision(&tx, "person", p).unwrap();
    remove_voice_sample(&tx, sample, 74_001).unwrap();
    assert_ne!(revision, object_revision(&tx, "person", p).unwrap());
    assert_eq!(count(&tx, p), 0);
    tx.commit().unwrap();
}

#[test]
fn enrollment_rejects_wrong_durations_overlap_silence_and_weak_audio() {
    let (mut db, _, s) = fixture(&[
        ("A", 0, 2999),
        ("B", 4000, 19001),
        ("C", 20000, 25000),
        ("C", 24000, 27000),
        ("D", 29000, 32000),
        ("E", 34000, 49000),
    ]);
    let p = person(&mut db);
    let tx = db.transaction().unwrap();
    for (i, segment) in s.iter().enumerate() {
        bind_speaker(&tx, segment.id, p, false, 71_000).unwrap();
        let selected = add_voice_sample(&tx, segment.id, false, 71_001);
        assert_eq!(selected.is_ok(), i >= 4);
    }
    tx.commit().unwrap();
    for quality in [None, q(2999)] {
        let work = take_voice(&mut db, 72_000).unwrap().unwrap();
        assert!(work.enrollment.is_some());
        publish_voice(&mut db, &work, &vector(0), quality, 72_001).unwrap();
    }
    assert_eq!(count(&db, p), 0);
}

#[test]
fn deleting_person_cancels_queued_and_late_evidence_even_if_the_same_clip_is_reselected() {
    let (mut db, _, s) = fixture(&[
        ("A", 0, 4000),
        ("B", 5000, 9000),
        ("C", 10000, 14000),
        ("D", 15000, 19000),
    ]);
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, false);
    publish_next(&mut db, 0, 4000);
    bind_and_select(&mut db, s[1].id, p, false);
    let stale = take_voice(&mut db, 72_000).unwrap().unwrap();
    bind_and_select(&mut db, s[2].id, p, false);
    let scored = take_voice(&mut db, 72_000).unwrap().unwrap();
    crate::knowledge::publish_voice(&mut db, &scored, &vector(1), q(4000), 72_001).unwrap();
    let input = prepare_enrollment(&db).unwrap().unwrap();
    db.execute("INSERT INTO speaker_bindings
         (id,original_segment_id,current_segment_id,person_id,source,started_ms,ended_ms,origin,state,created_ms,updated_ms)
         VALUES('auto',?1,?1,?2,'microphone',16000,20000,'automatic','active',1,1)",
         params![s[3].id.to_string(),p.to_string()]).unwrap();
    let tx = db.transaction().unwrap();
    add_voice_sample(&tx, s[0].id, true, 72_002).unwrap();
    tx.commit().unwrap();
    let plan = prepare_request(&db).unwrap().unwrap();
    let previous = object_revision(&db, "segment", s[1].id).unwrap();
    let tx = db.transaction().unwrap();
    delete_person(&tx, p).unwrap();
    for table in [
        "voice_enrollment_requests",
        "voice_enrollments",
        "voice_enrollment_parts",
        "voice_samples",
        "voice_sample_parts",
        "voice_sample_quality",
        "voice_observations",
    ] {
        assert_eq!(
            tx.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0,
            "{table}"
        );
    }
    assert_eq!(
        tx.query_row("SELECT count(*) FROM speaker_bindings", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    let p = create_person(&tx, "再次登记", 72003).unwrap();
    bind_speaker(&tx, s[1].id, p, false, 72003).unwrap();
    assert_ne!(previous, object_revision(&tx, "segment", s[1].id).unwrap());
    add_voice_sample(&tx, s[1].id, false, 72_004).unwrap();
    tx.commit().unwrap();
    let new = take_voice(&mut db, 72_005).unwrap().unwrap();
    assert_ne!(
        stale.enrollment.as_ref().unwrap().id,
        new.enrollment.as_ref().unwrap().id
    );
    publish_request(&mut db, &plan, 72_006).unwrap();
    assert!(!publish_enrollment(&mut db, &input, true, 72_007).unwrap());
    publish_voice(&mut db, &stale, &vector(3), q(4000), 72_008).unwrap();
    assert_eq!(count(&db, p), 0);
    publish_voice(&mut db, &new, &vector(4), q(4000), 72_009).unwrap();
    assert_eq!(count(&db, p), 1);
    assert!(take_voice(&mut db, 72_010).unwrap().is_none());
}

#[test]
fn group_selection_caps_new_extractions_even_with_independent_long_sentences() {
    let mut utterances: Vec<_> = (0..14).map(|i| ("A", i * 3800, i * 3800 + 3400)).collect();
    utterances.extend([("A", 53_000, 54_900), ("A", 55_000, 56_900)]);
    let (mut db, _, s) = fixture(&utterances);
    let p = person(&mut db);
    db.execute("DELETE FROM voice_observations", []).unwrap();
    bind_and_select(&mut db, s[0].id, p, true);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM voice_enrollments WHERE state='pending'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        MAX_EXTRACT_PER_SCENE as i64
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM voice_enrollment_parts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        MAX_EXTRACT_PER_SCENE as i64,
        "uninterrupted individual sentences take priority over composites"
    );
}

#[test]
fn mixed_or_unconfirmed_group_selection_is_rejected_before_queuing_any_member() {
    for second in ["missing", "automatic", "different"] {
        let (mut db, _, s) = fixture(&[("A", 0, 4000), ("A", 5000, 9000)]);
        let p = person(&mut db);
        let other = person(&mut db);
        let tx = db.transaction().unwrap();
        bind_speaker(&tx, s[0].id, p, false, 71_000).unwrap();
        if second != "missing" {
            let target = if second == "different" { other } else { p };
            bind_speaker(&tx, s[1].id, target, false, 71_001).unwrap();
            if second == "automatic" {
                tx.execute(
                    "UPDATE speaker_bindings SET origin='automatic' WHERE current_segment_id=?1",
                    [s[1].id.to_string()],
                )
                .unwrap();
            }
        }
        assert_eq!(current_scope_segments(&tx, s[0].id, true).unwrap().len(), 2);
        assert!(
            add_voice_sample(&tx, s[0].id, true, 71_002).is_err(),
            "{second}"
        );
        for table in ["voice_enrollment_requests", "voice_enrollments"] {
            assert_eq!(
                tx.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
    }
}

#[test]
fn confirming_the_same_person_preserves_selected_sample_and_creates_no_new_job() {
    let (mut db, _, s) = fixture(&[("A", 0, 4000), ("A", 5000, 9000)]);
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, false);
    publish_next(&mut db, 0, 4000);
    let before = voice_samples(&db, p).unwrap()[0].id;
    for entire in [false, true] {
        let tx = db.transaction().unwrap();
        bind_speaker(&tx, s[0].id, p, entire, 73_000).unwrap();
        tx.commit().unwrap();
        assert_eq!(count(&db, p), 1);
        assert_eq!(voice_samples(&db, p).unwrap()[0].id, before);
        assert!(!people(&db).unwrap()[0].enrollment_pending);
    }
}

fn add_tail(db: &Connection, session: &str, start: i64, sample: i64) {
    db.execute(
        "INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,
         frames,bytes,media_path,retention_decision,analysis_state,speech_active)
         VALUES('tail',?1,'microphone',?2,?2+5000,?3,240000,1,'tail.opus','retain','complete',1)",
        params![session, start, sample],
    )
    .unwrap();
}

#[test]
fn selected_utterance_tail_tolerance_requires_same_session_and_contiguous_frames() {
    let (mut db, _, s) = fixture(&[("A", 0, 5000)]);
    let p = person(&mut db);
    bind_and_select(&mut db, s[0].id, p, false);
    db.execute("UPDATE audio_blocks SET ended_ms=6000,frames=240000", [])
        .unwrap();
    let work = take_voice(&mut db, 72000).unwrap().unwrap();
    for (session, sample, ok) in [
        ("other", 240000, false),
        ("session", 240001, false),
        ("session", 240000, true),
    ] {
        let tx = db.transaction().unwrap();
        add_tail(&tx, session, 5995, sample);
        assert_eq!(work.manifests(&tx).is_ok(), ok, "{session} {sample}");
    }
}

#[test]
fn selected_utterance_late_session_cannot_replace_approved_audio_at_extraction() {
    let (mut db, _, s) = fixture(&[("A", 0, 5000)]);
    let p = person(&mut db);
    db.execute("UPDATE audio_blocks SET ended_ms=6000,frames=240000", [])
        .unwrap();
    bind_and_select(&mut db, s[0].id, p, false);
    let work = take_voice(&mut db, 72001).unwrap().unwrap();
    assert_eq!(work.manifests(&db).unwrap()[0].1.len(), 1);
    add_tail(&db, "another", 1001, 0);
    assert_eq!(
        work.manifests(&db).unwrap_err(),
        "speaker audio unavailable"
    );
    assert_eq!(count(&db, p), 0);
}
