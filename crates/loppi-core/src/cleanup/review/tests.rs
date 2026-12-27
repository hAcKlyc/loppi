use super::*;
use crate::Store;
use crate::cleanup::tests::audio;

const MEETING: &str = "5345b9ff-5df6-4c84-b835-38cb7510031a";
const NEIGHBOR: &str = "5345b9ff-5df6-4c84-b835-38cb7510031b";
const RUN: &str = "INSERT INTO workflow_runs(id,event_id,kind,strategy_id,name,prompt,started_ms,ended_ms,source_mask,input,automatic,created_ms,body,completed_ms)
 VALUES('run','5345b9ff-5df6-4c84-b835-38cb7510031a','event','strategy','会议纪要','',0,2000,3,'best',0,9100,'文档',9500)";

fn fixture() -> Store {
    let store = Store::new(Connection::open_in_memory().unwrap()).unwrap();
    let db = &store.db;
    for (id, a, b, title, mask) in [
        (MEETING, 0, 2000, "产品周会", 3),
        (NEIGHBOR, 1500, 2100, "相邻事件", 1),
    ] {
        db.execute("INSERT INTO named_events(id,started_ms,ended_ms,title,source_mask,revision,origin,boundary_locked,title_locked,asr_required,created_ms,summary)
            VALUES(?1,?2,?3,?4,?5,1,'manual',1,1,0,9000,'旧摘要')",params![id,a,b,title,mask]).unwrap();
    }
    db.execute("INSERT INTO event_workflow(event_id,labels) VALUES(?1,?2)",
        params![MEETING,r#"[{"id":"27f253ae-73b0-43f5-940f-2ddd235c38de","name":"产品"},{"id":"27f253ae-73b0-43f5-940f-2ddd235c38da","name":"例会"}]"#]).unwrap();
    db.execute(RUN, []).unwrap();
    db.execute_batch("INSERT INTO moments(id,kind,anchor_ms,created_ms,text) VALUES
        ('note','comment',500,9000,'选中'),('right','comment',1500,9000,'保留'),('screen','screenshot',900,9000,NULL);
        INSERT INTO coarse_segments VALUES('sys','b','s','system',600,1000,'电脑声音','test');
        INSERT INTO precise_segments(id,task_id,source,started_ms,ended_ms,text,speaker_scope) VALUES
        ('sentence','t','microphone',1499,1600,'跨到相邻事件','scope');
        INSERT INTO coarse_jobs(id,block_id,session_id,source,start_sample,end_sample,started_ms,ended_ms,state)
        VALUES ('job','b','s','microphone',100,200,1100,1300,'pending');").unwrap();
    store
}

fn snapshot(db: &Connection, sources: EventSources, mode: CleanupMode) -> CleanupPreview {
    desktop_preview(db, 500, 1500, sources, mode, 10_000).unwrap()
}

fn total(db: &Connection, query: &str) -> i64 {
    db.query_row(query, [], |r| r.get(0)).unwrap()
}

#[test]
fn desktop_six_previews_match_real_application_with_shared_moments_and_adjacent_summary() {
    for sources in [
        EventSources::Microphone,
        EventSources::System,
        EventSources::Both,
    ] {
        for mode in [CleanupMode::RawAudio, CleanupMode::AllData] {
            let mut store = fixture();
            let db = &mut store.db;
            let directory = tempfile::tempdir().unwrap();
            audio(db, directory.path(), "microphone");
            audio(db, directory.path(), "system");
            let all = mode == CleanupMode::AllData;
            let mic = sources != EventSources::System;
            let system = sources != EventSources::Microphone;
            let p = snapshot(db, sources, mode);
            let i = p.impact.as_ref().unwrap();
            assert!(i.has_content);
            assert_eq!(p.audio_blocks, u64::from(mic) + u64::from(system));
            assert_eq!(p.moment_count, 2 * u64::from(all));
            assert_eq!(
                (i.notes, p.screenshot_count),
                (u64::from(all), u64::from(all))
            );
            assert_eq!(i.coarse_jobs, u64::from(mic));
            assert_eq!(i.runs.len(), usize::from(all));
            assert_eq!(i.boundaries.len(), usize::from(all && mic));
            let event = i.events.iter().find(|e| e.id == MEETING).unwrap();
            assert!(!event.removed);
            assert_eq!(event.summary_invalidated, all);
            assert_eq!(event.labels.len(), 2 * usize::from(all));
            assert_eq!(
                i.events
                    .iter()
                    .any(|e| e.id == NEIGHBOR && e.adjacent && e.summary_invalidated),
                all && mic
            );
            if all {
                assert!(i.runs[0].completed);
                assert_eq!(i.runs[0].name, "会议纪要");
                assert_eq!(event.labels[1].name, "例会");
            }
            let scope = verified_scope(db, p.token, all, 10001).unwrap();
            let media =
                prepare_media(directory.path(), &scope, originals(db, &scope).unwrap()).unwrap();
            let tx = db.transaction().unwrap();
            apply(&tx, &scope, &media, 10002).unwrap();
            tx.commit().unwrap();
            assert_eq!(
                total(
                    db,
                    "SELECT count(*) FROM named_events WHERE deleted_ms IS NULL"
                ),
                2
            );
            assert_eq!(
                total(
                    db,
                    "SELECT count(*) FROM named_events WHERE summary IS NULL"
                ),
                i.events.iter().filter(|e| e.summary_invalidated).count() as i64
            );
            assert_eq!(
                total(db, "SELECT count(*) FROM workflow_runs"),
                1 - i.runs.len() as i64
            );
            assert_eq!(
                total(
                    db,
                    "SELECT count(*) FROM event_workflow WHERE labels IS NOT NULL"
                ),
                i64::from(!all)
            );
            assert_eq!(
                total(db, "SELECT count(*) FROM moments"),
                3 - p.moment_count as i64
            );
            assert_eq!(
                total(db, "SELECT count(*) FROM moments WHERE id='right'"),
                1
            );
            assert_eq!(
                total(db, "SELECT count(*) FROM precise_segments"),
                i64::from(!(all && mic))
            );
            assert_eq!(
                total(db, "SELECT count(*) FROM coarse_segments"),
                i64::from(!(all && system))
            );
            assert_eq!(
                total(db, "SELECT count(*) FROM coarse_jobs WHERE state='pending'"),
                i64::from(!mic)
            );
            for (source, selected) in [("microphone", mic), ("system", system)] {
                let count = total(
                    db,
                    &format!(
                        "SELECT count(*) FROM audio_blocks WHERE media_path IS NOT NULL AND source='{source}' AND started_ms<1500 AND ended_ms>500"
                    ),
                );
                assert_eq!(count, i64::from(!selected));
            }
        }
    }
}

#[test]
fn desktop_preview_blocks_expiry_rollback_and_same_count_replacements_before_acceptance() {
    let mut store = fixture();
    let db = &mut store.db;
    let current =
        |db: &Connection| snapshot(db, EventSources::Microphone, CleanupMode::AllData).token;
    let token = current(db);
    for at in [9_999, 10_001 + PREVIEW_TTL_MS] {
        assert!(verified_scope(db, token, true, at).is_err());
    }
    for (sql, reason) in [
        ("UPDATE workflow_runs SET body='另一份文档'", "workflows"),
        ("UPDATE workflow_runs SET id='other'", "workflows"),
        (
            "UPDATE event_workflow SET labels=replace(labels,'产品','新产品')",
            "labels",
        ),
        (
            "UPDATE named_events SET summary='新摘要' WHERE title='相邻事件'",
            "summaries",
        ),
        ("UPDATE coarse_jobs SET id='changed'", "tasks"),
        (
            "UPDATE moments SET id='new' WHERE id='note'",
            "preview changed",
        ),
        ("UPDATE precise_segments SET id='new'", "summaries"),
    ] {
        let token = current(db);
        db.execute(sql, []).unwrap();
        let tx = db.transaction().unwrap();
        let error = queue(&tx, token, true, 10001).unwrap_err();
        assert!(error.contains(reason), "{error}");
        tx.commit().unwrap();
        assert!(next_job(db).unwrap().is_none());
    }
    let token = current(db);
    db.execute(RUN, []).unwrap();
    assert!(verified_scope(db, token, true, 10001).is_err());
    assert_eq!(
        snapshot(db, EventSources::Microphone, CleanupMode::AllData)
            .impact
            .unwrap()
            .runs
            .len(),
        2
    );
    db.execute("UPDATE event_workflow SET labels='invalid'", [])
        .unwrap();
    assert!(
        desktop_preview(
            db,
            500,
            1500,
            EventSources::Microphone,
            CleanupMode::AllData,
            10000
        )
        .is_err()
    );
    let cli = preview(
        db,
        500,
        1500,
        EventSources::Microphone,
        CleanupMode::AllData,
        10000,
    )
    .unwrap();
    assert!(serde_json::to_value(cli).unwrap().get("impact").is_none());
}

#[test]
fn desktop_empty_review_and_uncapped_results_are_independent_of_audio_bytes() {
    let store = Store::new(Connection::open_in_memory().unwrap()).unwrap();
    let db = &store.db;
    let scope = |mode| snapshot(db, EventSources::Both, mode).impact.unwrap();
    assert!(!scope(CleanupMode::AllData).has_content);
    db.execute(RUN, []).unwrap();
    assert!(scope(CleanupMode::AllData).has_content);
    assert!(!scope(CleanupMode::RawAudio).has_content);
    db.execute("DELETE FROM workflow_runs", []).unwrap();
    db.execute(
        "INSERT INTO coarse_segments VALUES('s','b','s','microphone',500,1499,'只有文字','test')",
        [],
    )
    .unwrap();
    assert!(scope(CleanupMode::AllData).has_content);
    for n in 0..109 {
        db.execute("INSERT INTO named_events(id,started_ms,ended_ms,title,source_mask,revision,origin,boundary_locked,title_locked,asr_required,created_ms)
            VALUES(?1,?2,?3,'逐一核对',3,1,'manual',1,1,0,9000)",params![Uuid::new_v4().to_string(),500+2*n,502+2*n]).unwrap();
    }
    let both = scope(CleanupMode::AllData);
    assert_eq!(both.events.len(), 109);
    assert!(both.events.iter().all(|e| e.removed));
    let single = snapshot(db, EventSources::Microphone, CleanupMode::AllData)
        .impact
        .unwrap();
    assert!(single.events.iter().all(|e| !e.removed));
}

#[test]
fn desktop_queue_keeps_cutoff_sources_and_mode_for_late_material_across_restart() {
    for mode in [CleanupMode::AllData, CleanupMode::RawAudio] {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("synthetic.sqlite3");
        let token = {
            let mut store = Store::new(Connection::open(&database).unwrap()).unwrap();
            audio(&store.db, directory.path(), "microphone");
            let p = snapshot(&store.db, EventSources::Microphone, mode);
            let tx = store.db.transaction().unwrap();
            queue(&tx, p.token, mode == CleanupMode::AllData, 10001).unwrap();
            queue(&tx, p.token, mode == CleanupMode::AllData, 10002).unwrap();
            tx.commit().unwrap();
            p.token
        };
        let mut store = Store::new(Connection::open(&database).unwrap()).unwrap();
        let db = &mut store.db;
        assert_eq!(total(db, "SELECT count(*) FROM cleanup_jobs"), 1);
        db.execute_batch(
            "INSERT INTO coarse_segments VALUES
            ('late','b','s','microphone',600,1200,'同范围','test'),
            ('right','b','s','microphone',1500,1600,'截止以后','test'),
            ('other','b','s','system',600,1200,'电脑声音','test')",
        )
        .unwrap();
        db.execute(RUN, []).unwrap();
        let scope = queued_scope(db, token).unwrap();
        assert_eq!(
            (scope.start, scope.end, scope.mask, scope.mode),
            (500, 1500, 1, mode)
        );
        let media =
            prepare_media(directory.path(), &scope, originals(db, &scope).unwrap()).unwrap();
        let tx = db.transaction().unwrap();
        apply(&tx, &scope, &media, PREVIEW_TTL_MS + 10003).unwrap();
        tx.commit().unwrap();
        assert_eq!(
            total(
                db,
                "SELECT count(*) FROM coarse_segments WHERE id IN ('right','other')"
            ),
            2
        );
        assert_eq!(
            total(db, "SELECT count(*) FROM coarse_segments WHERE id='late'"),
            i64::from(mode == CleanupMode::RawAudio)
        );
        assert_eq!(
            total(db, "SELECT count(*) FROM workflow_runs"),
            i64::from(mode == CleanupMode::RawAudio)
        );
    }
}

#[test]
fn desktop_person_cascade_projects_last_sample_spared_sample_and_replaced_outside_binding() {
    for remaining in ["none", "sample", "manual", "pending_review"] {
        let mut store = Store::new(Connection::open_in_memory().unwrap()).unwrap();
        let db = &mut store.db;
        db.execute_batch("INSERT INTO people VALUES('p','小江',1,1);
            INSERT INTO voice_samples VALUES ('sample','p','speech','microphone',600,800,X'00','m',1,NULL);
            INSERT INTO speaker_bindings(id,original_segment_id,current_segment_id,person_id,source,started_ms,ended_ms,origin,state,created_ms,updated_ms)
                VALUES('binding','other','other','p','system',1700,1800,'automatic','active',1,1)").unwrap();
        if remaining == "sample" {
            db.execute("INSERT INTO voice_samples VALUES ('outside','p','other','system',700,900,X'00','m',1,NULL)",[]).unwrap();
        }
        if matches!(remaining, "manual" | "pending_review") {
            db.execute("INSERT INTO speaker_bindings(id,original_segment_id,current_segment_id,person_id,source,started_ms,ended_ms,origin,state,created_ms,updated_ms)
                VALUES('kept','manual','manual','p','system',1700,1800,'manual',?1,1,1)",
                [if remaining=="manual"{"active"}else{"pending_review"}]).unwrap();
        }
        let review = |db: &Connection| snapshot(db, EventSources::Microphone, CleanupMode::AllData);
        let before = review(db);
        assert!(
            snapshot(db, EventSources::Microphone, CleanupMode::RawAudio)
                .impact
                .unwrap()
                .people
                .is_empty()
        );
        db.execute(
            "UPDATE speaker_bindings SET id='replacement' WHERE id='binding'",
            [],
        )
        .unwrap();
        let tx = db.transaction().unwrap();
        assert!(
            queue(&tx, before.token, true, 10001)
                .unwrap_err()
                .contains("people")
        );
        tx.commit().unwrap();
        let p = review(db);
        db.execute("UPDATE people SET display_name='小张'", [])
            .unwrap();
        assert!(verified_scope(db, p.token, true, 10001).is_err());
        let p = review(db);
        let people = &p.impact.as_ref().unwrap().people;
        if remaining == "sample" {
            assert!(people.is_empty());
        } else {
            assert_eq!(people.len(), 1);
            assert_eq!(people[0].name, "小张");
            assert_eq!(people[0].outside_bindings, 1);
            assert_eq!(people[0].removed, remaining == "none");
        }
        let scope = verified_scope(db, p.token, true, 10001).unwrap();
        let tx = db.transaction().unwrap();
        apply(
            &tx,
            &scope,
            &PreparedMedia {
                originals: vec![],
                replacements: vec![],
            },
            10002,
        )
        .unwrap();
        tx.commit().unwrap();
        assert_eq!(
            total(db, "SELECT count(*) FROM people"),
            i64::from(remaining != "none")
        );
        assert_eq!(
            total(
                db,
                "SELECT count(*) FROM speaker_bindings WHERE origin='automatic' AND state='active'"
            ),
            i64::from(remaining == "sample")
        );
    }
}
