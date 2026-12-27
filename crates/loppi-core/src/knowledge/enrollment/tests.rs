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
fn bind(db: &mut Connection, id: Uuid, p: Uuid, entire: bool) {
    let tx = db.transaction().unwrap();
    bind_speaker(&tx, id, p, entire, 71000).unwrap();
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
    bind(&mut db, s[0].id, p, true);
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
    bind(&mut db, s[0].id, p, true);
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
    bind(&mut db, s[0].id, p, false);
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
        bind(&mut db, s[0].id, p, true);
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
    bind(&mut db, s[0].id, p, true);
    assert!(take_voice(&mut db, 72000).unwrap().is_none());
}

#[test]
fn quality_requires_enough_active_audio_and_rejects_clipping_and_silence() {
    assert!(enrollment_quality(&vec![0.1; 16000 * 2]).is_none());
    assert!(enrollment_quality(&vec![0.001; 16000 * 6]).is_none());
    assert!(enrollment_quality(&vec![1.; 16000 * 6]).is_none());
    let mut mostly_silent = vec![0.; 16000 * 6];
    mostly_silent[..16000 * 3].fill(0.1);
    assert!(enrollment_quality(&mostly_silent).is_none());
    let good = enrollment_quality(&vec![0.1; 16000 * 6]).unwrap();
    assert_eq!(good.voiced_ms, 6000);
    assert!(good.score > enrollment_quality(&vec![0.1; 16000 * 3]).unwrap().score);
    assert!(enrollment_quality(&[f32::NAN; 320]).is_none());
}

#[test]
fn automatic_names_never_enroll_but_manual_existing_person_does() {
    let (mut db, _, s) = fixture(&[("A", 0, 4000), ("B", 6000, 10000), ("C", 12000, 16000)]);
    let p = person(&mut db);
    bind(&mut db, s[0].id, p, false);
    publish_next(&mut db, 0, 4000);
    publish_next(&mut db, 1, 4000);
    while match_one_ready(&mut db, 73000).unwrap() {}
    assert_eq!(
        count(&db, p),
        1,
        "automatic recognition does not create training data"
    );
    bind(&mut db, s[1].id, p, false);
    assert_eq!(
        count(&db, p),
        2,
        "explicitly confirming existing person adds diverse quality sample"
    );
    publish_next(&mut db, 0, 4000);
    bind(&mut db, s[2].id, p, false);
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
    bind(&mut db, s[0].id, p, true);
    publish_next(&mut db, 0, 4000);
    publish_next(&mut db, 0, 6000);
    assert_eq!(count(&db, p), 1);
    publish_next(&mut db, 1, 6000);
    publish_next(&mut db, 2, 6000);
    publish_next(&mut db, 3, 8000);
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
    bind(&mut db, s[0].id, p, false);
    publish_next(&mut db, 0, 4000);
    let other = person(&mut db);
    bind(&mut db, s[1].id, other, false);
    publish_next(&mut db, 0, 4000);
    assert_eq!(
        count(&db, other),
        0,
        "same voice conflicts with a different named identity"
    );
    bind(&mut db, s[2].id, p, false);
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
        bind(&mut db, s[0].id, p, true);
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
        bind(&mut db, s[0].id, p, true);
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
    bind(&mut db, s[0].id, p, true);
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
    bind(&mut db, s[0].id, p, true);
    for n in 0..3 {
        publish_next(&mut db, n, 4000);
    }
    for scene in 1..10 {
        let s = add_scene(&mut db, 100000 * scene);
        bind(&mut db, s[0].id, p, true);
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
    bind(&mut db, s[0].id, p, true);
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
    init(&db).unwrap();
    assert_eq!(count(&db, p), 1);
    assert_eq!(
        voice_samples(&db, p).unwrap()[0].started_ms,
        s[1].started_ms
    );
    let generation: i64 = db
        .query_row("SELECT generation FROM identity_state", [], |r| r.get(0))
        .unwrap();
    init(&db).unwrap();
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
    bind(&mut db, s[0].id, p, true);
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
    bind(&mut db, s[0].id, p, true);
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
    bind(&mut db, s[0].id, p, true);
    let work = take_voice(&mut db, 72000).unwrap().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let input = (0..48000 * 6)
        .map(|n| 0.2 * (n as f32 * 220.0 * std::f32::consts::TAU / 48000.0).sin())
        .collect::<Vec<_>>();
    let pcm = composite_pcm(&db, &work, &input, dir.path());
    assert_eq!(pcm.len(), 16000 * 5400 / 1000);
    assert!(enrollment_quality(&pcm).is_some());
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
    bind(&mut db, s[0].id, p, true);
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
    bind(&mut db, s[0].id, p, false);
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
    bind(&mut db, s[0].id, p, true);
    let work = take_voice(&mut db, 72000).unwrap().unwrap();
    assert_eq!(work.audio_ranges().len(), 2);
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
        bind(&mut db, s[0].id, p, false);
        bind(&mut db, s[1].id, p, false);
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
        queue_short_samples(&tx, &[s[0].id, s[1].id], p, 71000).unwrap();
        tx.commit().unwrap();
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
    bind(&mut db, s[0].id, p, true);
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
    bind(&mut db, s[0].id, p, false);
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
    bind(&mut db, s[0].id, p, true);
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
    tx.commit().unwrap();
    let plan = prepare_request(&db).unwrap().unwrap();
    let tx = db.transaction().unwrap();
    bind_speaker(&tx, s[0].id, second, true, 71001).unwrap();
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
        after.candidates[0].0.parts[1].end,
        before.candidates[0].0.parts[1].end - 100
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
    tx.commit().unwrap();
    let plan = prepare_request(&db).unwrap().unwrap();
    assert_eq!(plan.parts.len(), 3);
    assert_eq!(plan.candidates.len(), 1);
    let parts = &plan.candidates[0].0.parts;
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
          UPDATE event_asr_refs SET ended_ms=600000;",
        )
        .unwrap();
        let p = person(&mut db);
        let tx = db.transaction().unwrap();
        bind_speaker(&tx, s[0].id, p, true, 71000).unwrap();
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
        assert_eq!(plan.parts.len(), size as usize);
        assert_eq!(plan.candidates.len(), 12);
        steps.load(Ordering::Relaxed)
    }
    let small = work(128);
    let large = work(512);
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
