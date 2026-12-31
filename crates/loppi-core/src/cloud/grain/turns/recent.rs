use super::*;
use crate::{Store, events, reads::Pool};
use loppi_protocol::CloudProvider;
use rusqlite::{Connection, params};

fn fixture() -> (tempfile::TempDir, Connection, Pool, events::CloudTask) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.db");
    let mut db = Store::new(Connection::open(&path).unwrap()).unwrap().db;
    let readers = Pool::open(&path).unwrap();
    events::set_configured(&db, CloudProvider::Llm, MODEL).unwrap();
    db.execute_batch(
        "INSERT INTO coarse_segments VALUES
        ('now','b','s','microphone',10000,11000,'决定用之前的第二种','test')",
    )
    .unwrap();
    events::refresh_candidates(&mut db, 100_000, true).unwrap();
    let task = events::take_task(&mut db, CloudProvider::Llm, 100_000)
        .unwrap()
        .unwrap();
    assert_eq!(task.start, 10000);
    (dir, db, readers, task)
}

fn history(db: &Connection) {
    for i in 1..=11 {
        db.execute(
            "INSERT INTO named_events(id,started_ms,ended_ms,title,source_mask,revision,
              origin,boundary_locked,title_locked,asr_required,created_ms,summary,completed_ms)
              VALUES('id-'||?1,?1*1000-900,?1*1000,'场次'||?1,1,1,'automatic',0,0,0,0,'摘要'||?1,10000)",
            [i],
        ).unwrap();
    }
    db.execute_batch(
        "UPDATE named_events SET deleted_ms=1 WHERE id='id-9';
        INSERT INTO coarse_segments VALUES
          ('a','b','s','microphone',7100,7800,'第二种是榉木','test'),
          ('b','b','s','system',7100,7800,'旁路','test'),
          ('c','b','s','microphone',7000,7300,'左跨界','test'),
          ('d','b','s','microphone',7900,8100,'右跨界','test'),
          ('e','b','s','microphone',9100,9900,'未选中','test');",
    )
    .unwrap();
}

#[test]
fn recent_directory_is_local_to_one_run_and_cannot_expand_write_scope() {
    let (_dir, db, readers, mut task) = fixture();
    let mut query = json!({});
    assert!(
        events::recent::prepare(&db, &task, &readers, &mut query)
            .unwrap()
            .is_none()
    );
    history(&db);
    db.execute(
        "INSERT INTO event_candidate_links VALUES(?1,0,'id-7')",
        [&task.target_id],
    )
    .unwrap();
    let snapshot = events::llm_input(&db, &task).unwrap();
    let original: Value = serde_json::from_str(&snapshot).unwrap();
    let mut query = original.clone();
    let scope = events::recent::prepare(&db, &task, &readers, &mut query)
        .unwrap()
        .unwrap();
    let index = query["context"]
        .as_object_mut()
        .unwrap()
        .remove("recent_events")
        .unwrap();
    assert_eq!(query, original);
    assert_eq!(query["context"]["previous_events"], json!([]));
    assert_eq!(events::llm_input(&db, &task).unwrap(), snapshot);
    let titles: Vec<_> = index
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["场次10", "场次8", "场次6", "场次5", "场次4"]);
    assert!(index[0].get("id").is_none());
    assert!(scope.read(&[0]).is_err());
    assert!(scope.read(&[6]).is_err());
    db.execute_batch(
        "UPDATE named_events SET revision=2 WHERE id='id-8';
        UPDATE named_events SET deleted_ms=1 WHERE id='id-10';",
    )
    .unwrap();
    assert_eq!(
        scope.read(&[2, 1]).unwrap(),
        vec![
            json!({"number":2,"unavailable":true}),
            json!({"number":1,"unavailable":true})
        ]
    );
    db.execute("UPDATE cloud_tasks SET possible_charges=2", [])
        .unwrap();
    assert!(
        events::recent::prepare(&db, &task, &readers, &mut query)
            .unwrap()
            .is_none()
    );
    db.execute("UPDATE cloud_tasks SET possible_charges=0", [])
        .unwrap();
    for kind in ["event", "workflow", "reorganization", "screenshot"] {
        task.target_kind = kind.into();
        assert!(
            events::recent::prepare(&db, &task, &readers, &mut query)
                .unwrap()
                .is_none()
        );
    }
    assert_eq!(query, original);
}

#[test]
fn recent_lookup_can_read_multiple_events_or_submit_immediately() {
    let (_dir, db, readers, task) = fixture();
    history(&db);
    for lookup in [false, true] {
        let mut query = json!({"context":{"previous_events":[]}});
        let recent = events::recent::prepare(&db, &task, &readers, &mut query).unwrap();
        let scene = scene("candidate").unwrap().with_recent_events(recent);
        assert_eq!(scene.max_turns, Some(2));
        let user = events::provider_input(query).unwrap();
        assert!(!user.contains("摘要") && !user.contains("榉木"));
        let mut sends = 0;
        let submission = json!({"events":[]});
        let output = run(scene, MODEL, events::FIT_SYSTEM, &user, |body| {
            sends += 1;
            assert_eq!(body["tools"][0]["function"]["name"], "read_recent_events");
            if lookup && sends == 1 {
                return stream_calls(json!([call(
                    0,
                    "read",
                    "read_recent_events",
                    json!({"numbers":[2,4]})
                )]));
            }
            if lookup {
                let m = &body["messages"][3];
                assert_eq!(m["tool_call_id"], "read");
                let result: Value = serde_json::from_str(m["content"].as_str().unwrap()).unwrap();
                assert_eq!(
                    result,
                    json!([
                        {"number":2,"summary_excerpt":"摘要8","transcript_excerpts":[
                            {"source":"microphone","start_ms":7100,"text":"第二种是榉木"}]},
                        {"number":4,"summary_excerpt":"摘要6","transcript_excerpts":[]}
                    ])
                );
            }
            stream_calls(json!([call(
                0,
                "finish",
                "submit_event_fit",
                submission.clone()
            )]))
        })
        .unwrap();
        assert_eq!(output, submission);
        assert_eq!(sends, if lookup { 2 } else { 1 });
    }
}

#[test]
fn recent_transcript_keeps_bounded_head_and_tail_in_order() {
    let (_dir, db, readers, task) = fixture();
    history(&db);
    for i in 0..100 {
        db.execute("INSERT INTO coarse_segments VALUES('row'||?1,'b','s','microphone',?1+5100,?1+5101,?2,'test')",params![i,"木".repeat(200)]).unwrap();
    }
    let scope = events::recent::prepare(&db, &task, &readers, &mut json!({}))
        .unwrap()
        .unwrap();
    let result = scope.read(&[4]).unwrap();
    let parts = result[0]["transcript_excerpts"].as_array().unwrap();
    assert_eq!(parts.len(), 40);
    assert_eq!(parts[0]["text"].as_str().unwrap().chars().count(), 160);
    assert_eq!(parts[19]["start_ms"], 5119);
    assert_eq!(parts[20]["start_ms"], 5180);
    assert_eq!(parts[39]["start_ms"], 5199);
}

#[test]
fn bad_selection_returns_no_history_and_grain_can_still_submit() {
    let (_dir, db, readers, task) = fixture();
    history(&db);
    for selection in [json!([]), json!([2, 2]), json!([2, 6]), json!(["id-8"])] {
        let mut query = json!({});
        let recent = events::recent::prepare(&db, &task, &readers, &mut query).unwrap();
        let scene = scene("candidate").unwrap().with_recent_events(recent);
        let user = events::provider_input(query).unwrap();
        let result = run(scene, MODEL, events::recent::PROMPT, &user, |body| {
            let messages = &body["messages"];
            if messages[3].is_null() {
                return stream_calls(json!([call(
                    0,
                    "read",
                    "read_recent_events",
                    json!({"numbers":selection})
                )]));
            }
            let text = messages[3]["content"].as_str().unwrap();
            assert!(!text.contains("摘要") && !text.contains("榉木"));
            stream_calls(json!([call(
                0,
                "finish",
                "submit_event_fit",
                json!({"events":[]})
            )]))
        })
        .unwrap();
        assert_eq!(result, json!({"events":[]}));
    }
}
