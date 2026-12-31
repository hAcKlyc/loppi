use super::*;
use loppi_protocol::workflow::Tag;

const START: i64 = 1_000;
const END: i64 = 6_000;
const NOW: i64 = 20_000;

fn database() -> Connection {
    let db = crate::Store::new(Connection::open_in_memory().unwrap())
        .unwrap()
        .db;
    set_configured(&db, CloudProvider::Asr, "bigmodel").unwrap();
    set_configured(&db, CloudProvider::Llm, "deepseek-flash").unwrap();
    db
}

fn set(db: &Connection, config: Config, rev: i64, add: bool) -> Value {
    configure(db, config, rev, false, add).unwrap()
}

fn settings(db: &Connection, input: Input, tagged: bool) -> (Uuid, Uuid) {
    assert_eq!(
        set(
            db,
            Config {
                tags: vec![Tag {
                    id: Uuid::nil(),
                    name: "工作会议".into(),
                    criteria: "明确讨论项目安排".into()
                }],
                ..Config::default()
            },
            0,
            false
        )["ok"],
        true
    );
    let (_, mut config) = configuration(db).unwrap();
    let tag = config.tags[0].id;
    config.auto_asr = AutoAsr::Tags { tag_ids: vec![tag] };
    config.strategies.push(Strategy {
        id: Uuid::nil(),
        name: "纪要".into(),
        prompt: "提取待办".into(),
        input,
        tag_ids: if tagged { vec![tag] } else { vec![] },
    });
    assert_eq!(set(db, config, 1, false)["ok"], true);
    (tag, configuration(db).unwrap().1.strategies[0].id)
}

fn block(db: &Connection) {
    db.execute("INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active)
                VALUES('block','session','microphone',?1,?2,0,?3,100,'media/block.opus','retain','complete',1)",
        params![START,END,(END-START)*48]).unwrap();
    db.execute("INSERT INTO coarse_segments VALUES(?1,'block','session','microphone',?2,?3,'确认周四交付','test')",
        params![Uuid::new_v4().to_string(),START,END]).unwrap();
}

fn event(db: &mut Connection, tags: Value) -> Uuid {
    event_with_sources(db, tags, 1)
}

fn event_with_sources(db: &mut Connection, tags: Value, mask: i64) -> Uuid {
    let tx = db.transaction().unwrap();
    let id = Uuid::new_v4();
    insert_generated_event(
        &tx,
        &id.to_string(),
        START,
        END,
        mask,
        "会议",
        None,
        None,
        END,
    )
    .unwrap();
    let input = json!({"classification":classification_context(&tx).unwrap()});
    observe(&tx, &id.to_string(), &input, &json!({"tag_ids":tags})).unwrap();
    tx.commit().unwrap();
    id
}

fn change(db: &mut Connection, action: Action, now: i64) -> Value {
    let tx = db.transaction().unwrap();
    let value = write(&tx, action, Uuid::new_v4(), now).unwrap();
    if value["ok"] == true {
        tx.commit().unwrap();
    }
    value
}

fn complete(db: &mut Connection, id: Uuid) {
    assert_eq!(
        change(
            db,
            Action::Complete {
                event_id: id,
                expected_revision: 1,
                started_ms: None,
                ended_ms: None
            },
            NOW
        )["ok"],
        true
    );
}

fn run(id: Uuid, strategy: Uuid, input: ManualInput) -> Action {
    Action::Run {
        event_id: id,
        strategy_id: strategy,
        expected_revision: 2,
        config_revision: 2,
        input,
    }
}

fn counts(db: &Connection) -> (i64, i64) {
    db.query_row(
        "SELECT sum(provider='asr'),sum(provider='llm' AND target_kind='workflow')
        FROM cloud_tasks WHERE state!='superseded'",
        [],
        |r| {
            Ok((
                r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                r.get::<_, Option<i64>>(1)?.unwrap_or(0),
            ))
        },
    )
    .unwrap()
}

fn confirm_historical(db: &mut Connection) -> Uuid {
    let result = change(
        db,
        Action::ConfirmRange {
            started_ms: START,
            ended_ms: END,
            sources: EventSources::Microphone,
            title: None,
        },
        NOW,
    );
    assert_eq!(result["data"]["state"]["phase"], "judging");
    Uuid::parse_str(result["data"]["event_id"].as_str().unwrap()).unwrap()
}

#[test]
fn historical_confirmation_organizes_even_without_custom_tags() {
    let mut db = database();
    block(&db);
    let id = confirm_historical(&mut db);
    let task = take_task(&mut db, CloudProvider::Llm, NOW + 1)
        .unwrap()
        .unwrap();
    let sent = rebuild::input(&db, &task).unwrap();
    let input: Value = serde_json::from_str(&sent).unwrap();
    assert_eq!(input["user_can_name"], true);
    assert_eq!(task.target_id, id.to_string());
    let output = json!({"events":[{"start_ms":START,"end_ms":END,"title":"交付排期",
        "summary":"确认周四交付。","understanding":{"topics":[],"key_points":[],"mentioned_objects":[]}}]});
    assert_eq!(
        rebuild::publish(&mut db, &task, &sent, output, NOW + 2).unwrap(),
        1
    );
    let title: String = db
        .query_row(
            "SELECT title FROM named_events WHERE id=?1",
            [id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(title, "交付排期");
    let state = status(&db, &id.to_string(), NOW + 2).unwrap().unwrap();
    assert_eq!(state.phase, "decided");
    assert_eq!(state.labels[0].id, OTHER_TAG);
    assert_eq!(counts(&db), (1, 0));
}

#[test]
fn changing_classifier_during_historical_organization_preserves_summary_and_retries_tags() {
    let mut db = database();
    let (tag, _) = settings(&db, Input::Coarse, true);
    block(&db);
    let id = confirm_historical(&mut db);
    let task = take_task(&mut db, CloudProvider::Llm, NOW + 1)
        .unwrap()
        .unwrap();
    let sent = rebuild::input(&db, &task).unwrap();
    let (revision, mut config) = configuration(&db).unwrap();
    config.tags[0].criteria = "讨论交付安排".into();
    assert_eq!(set(&db, config, revision, false)["ok"], true);
    let output = json!({"events":[{"start_ms":START,"end_ms":END,"title":"交付排期",
        "summary":"确认周四交付。","tag_ids":[tag],
        "understanding":{"topics":[],"key_points":[],"mentioned_objects":[]}}]});
    assert_eq!(
        rebuild::publish(&mut db, &task, &sent, output.clone(), NOW + 2).unwrap(),
        1
    );
    let summary: String = db
        .query_row(
            "SELECT summary FROM named_events WHERE id=?1",
            [id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(summary, "确认周四交付。");
    assert_eq!(counts(&db), (0, 0));
    let state = status(&db, &id.to_string(), NOW + 2).unwrap().unwrap();
    assert_eq!(state.tag_state, "pending");
    assert!(state.labels.is_empty());
    let replacement = take_task(&mut db, CloudProvider::Llm, NOW + 3)
        .unwrap()
        .unwrap();
    assert_ne!(task.id, replacement.id);
    let sent = rebuild::input(&db, &replacement).unwrap();
    assert_eq!(
        rebuild::publish(&mut db, &replacement, &sent, output, NOW + 4).unwrap(),
        1
    );
    assert_eq!(counts(&db), (1, 1));
}

#[test]
fn delete_event_is_atomic_and_stops_queued_and_live_outputs() {
    let mut db = database();
    let (_, strategy) = settings(&db, Input::Coarse, false);
    block(&db);
    let range = transcribe_range(&mut db, START, END, EventSources::Microphone, NOW).unwrap();
    let id = event(&mut db, json!([OTHER_TAG]));
    complete(&mut db, id);
    let other = event_with_sources(&mut db, json!([OTHER_TAG]), 2);
    let queued = change(&mut db, run(id, strategy, ManualInput::Configured), NOW);
    let run_id = Uuid::parse_str(queued["data"]["run_id"].as_str().unwrap()).unwrap();
    let task = take_task(&mut db, CloudProvider::Llm, NOW + 1).unwrap().unwrap();
    let live = LiveOutput::default();
    let stream = live.start(task.id, 1).unwrap();
    stream.update("生成中");
    db.execute(
        "UPDATE named_events SET summary='摘要',understanding_json='{\"topics\":[\"主题\"]}' WHERE id=?1",
        [id.to_string()],
    ).unwrap();
    for (owner, kind) in [(id, "event"), (range, "range")] {
        db.execute(
            "INSERT INTO workflow_runs(id,event_id,kind,strategy_id,name,prompt,started_ms,ended_ms,
               source_mask,input,automatic,created_ms,body,completed_ms)
             SELECT ?1,?2,?3,strategy_id,name,prompt,started_ms,ended_ms,source_mask,input,
               automatic,created_ms,'已生成',?4 FROM workflow_runs WHERE id=?5",
            params![Uuid::new_v4().to_string(), owner.to_string(), kind, NOW, run_id.to_string()],
        ).unwrap();
    }

    assert!(delete_event(&mut db, id, 1, NOW + 2).is_err());
    db.execute_batch("CREATE TEMP TRIGGER fail_delete BEFORE DELETE ON event_workflow
                      BEGIN SELECT RAISE(ABORT, 'simulated write error'); END;").unwrap();
    assert!(delete_event(&mut db, id, 2, NOW + 2).unwrap_err().contains("simulated write error"));
    db.execute_batch("DROP TRIGGER fail_delete").unwrap();
    assert_eq!(read_output(&db, &live, id, run_id, None).unwrap()["data"]["output"]["body_markdown"], "生成中");
    assert_eq!(event_detail(&db, id, 0, 10).unwrap().summary.as_deref(), Some("摘要"));

    delete_event(&mut db, id, 2, NOW + 3).unwrap();
    assert_eq!(read_output(&db, &live, id, run_id, None).unwrap_err(), "event_not_found");
    publish(&mut db, &task, "迟到结果", NOW + 4).unwrap();
    refresh(&mut db, NOW + 5).unwrap();
    assert!(!task_current(&db, &task).unwrap());
    assert!(event_detail(&db, id, 0, 10).is_err());
    let gone: bool = db.query_row(
        "SELECT deleted_ms IS NOT NULL AND title='' AND summary IS NULL AND understanding_json IS NULL
            AND NOT EXISTS(SELECT 1 FROM context_event_search WHERE event_id=?1)
            AND NOT EXISTS(SELECT 1 FROM event_workflow WHERE event_id=?1)
            AND NOT EXISTS(SELECT 1 FROM workflow_runs WHERE event_id=?1)
          FROM named_events WHERE id=?1",
        [id.to_string()], |r| r.get(0),
    ).unwrap();
    assert!(gone);
    assert!(status(&db, &other.to_string(), NOW + 5).unwrap().is_some());
    let range_scope = scope(&db, &range.to_string()).unwrap().unwrap();
    assert_eq!(read_result(&db, &range_scope, strategy, None, None).unwrap()["body_markdown"], "已生成");
}

#[test]
fn workflow_output_streams_attempt_scoped_deltas_and_reads_the_whole_saved_body() {
    let mut db = database();
    let (_, strategy) = settings(&db, Input::Coarse, false);
    block(&db);
    let id = event(&mut db, json!([OTHER_TAG]));
    complete(&mut db, id);
    let queued = change(&mut db, run(id, strategy, ManualInput::Configured), NOW);
    let run_id = Uuid::parse_str(queued["data"]["run_id"].as_str().unwrap()).unwrap();
    let live = LiveOutput::default();
    let queued = read_output(&db, &live, id, run_id, None).unwrap();
    assert_eq!(queued["data"]["run"]["state"], "queued");
    assert!(queued["data"]["output"].is_null());
    let task = take_task(&mut db, CloudProvider::Llm, NOW + 1).unwrap().unwrap();
    let first = live.start(task.id, 1).unwrap();
    first.update("# 未完成");
    let chunk = read_output(&db, &live, id, run_id, None).unwrap();
    assert_eq!(chunk["data"]["run"]["state"], "running");
    assert_eq!(chunk["data"]["output"]["body_markdown"], "# 未完成");
    let cursor = chunk["data"]["output"]["cursor"].as_str();
    first.update("# 未完成\n\n新内容");
    let chunk = read_output(&db, &live, id, run_id, cursor).unwrap();
    assert_eq!(chunk["data"]["output"]["body_markdown"], "\n\n新内容");
    assert_eq!(chunk["data"]["output"]["append"], true);
    assert_eq!(
        read_output(&db, &live, id, Uuid::new_v4(), None).unwrap_err(),
        "run_not_found"
    );
    let other = event(&mut db, json!([OTHER_TAG]));
    assert_eq!(read_output(&db, &live, other, run_id, None).unwrap_err(), "run_not_found");
    drop(first);
    assert!(read_output(&db, &live, id, run_id, None).unwrap()["data"]["output"].is_null());
    assert_eq!(
        read_result(&db, &scope(&db, &id.to_string()).unwrap().unwrap(), strategy, None, None)
            .unwrap_err(),
        "result_unavailable"
    );

    db.execute("UPDATE cloud_tasks SET submit_attempts=2 WHERE id=?1", [task.id.to_string()]).unwrap();
    let second = live.start(task.id, 2).unwrap();
    second.update("# 已重新生成");
    let chunk = read_output(&db, &live, id, run_id, cursor).unwrap();
    assert_eq!(chunk["data"]["output"]["append"], false);
    assert_eq!(chunk["data"]["output"]["body_markdown"], "# 已重新生成");
    let final_body = format!("# 已重新生成\n\n{}\n\n全文结尾", "较长正文。".repeat(3_000));
    publish(&mut db, &task, &final_body, NOW + 2).unwrap();
    drop(second);
    let cursor = chunk["data"]["output"]["cursor"].as_str();
    let tail = read_output(&db, &live, id, run_id, cursor).unwrap();
    assert_eq!(tail["data"]["run"]["state"], "succeeded");
    assert_eq!(tail["data"]["output"]["append"], true);
    assert_eq!(tail["data"]["output"]["body_markdown"], &final_body["# 已重新生成".len()..]);
    assert_eq!(
        read_output(&db, &live, id, run_id, None).unwrap()["data"]["output"]["body_markdown"],
        final_body
    );
}

#[test]
fn configuration_save_and_reverse_validation_are_atomic() {
    let db = database();
    let (tag, _) = settings(&db, Input::Precise, true);
    let (revision, mut config) = configuration(&db).unwrap();
    config.auto_asr = AutoAsr::Tags {
        tag_ids: vec![OTHER_TAG],
    };
    let denied = set(&db, config.clone(), revision, false);
    assert_eq!(denied["error"]["code"], "asr_rule_conflict");
    assert_eq!(
        denied["error"]["details"]["affected"][0]["tag_ids"],
        json!([tag])
    );
    assert_eq!(configuration(&db).unwrap().0, revision);
    assert_eq!(set(&db, config, revision, true)["ok"], true);
    assert_eq!(
        configuration(&db).unwrap().1.auto_asr,
        AutoAsr::Tags {
            tag_ids: vec![OTHER_TAG, tag]
        }
    );
}

#[test]
fn model_tags_follow_the_mode_and_keep_manual_labels() {
    let mut db = database();
    let (first, _) = settings(&db, Input::Coarse, true);
    let (revision, mut config) = configuration(&db).unwrap();
    config.tags.push(Tag {
        id: Uuid::nil(),
        name: "规划".into(),
        criteria: "确定交付计划".into(),
    });
    assert_eq!(set(&db, config, revision, false)["ok"], true);
    let (revision, mut config) = configuration(&db).unwrap();
    let second = config.tags[1].id;
    let wrong = event(&mut db, json!([first, second]));
    assert_eq!(
        status(&db, &wrong.to_string(), NOW)
            .unwrap()
            .unwrap()
            .tag_state,
        "failed"
    );
    config.mode = TagMode::Multiple;
    config.strategies[0].tag_ids.push(second);
    assert_eq!(set(&db, config, revision, false)["ok"], true);
    let context = json!({"classification":classification_context(&db).unwrap()});
    assert!(classification_system("整理", &context).contains("确定交付计划"));
    let id = event(&mut db, json!([first, second]));
    block(&db);
    complete(&mut db, id);
    assert_eq!(counts(&db), (1, 1));
    let action = |plan| Action::Tags {
        event_id: id,
        expected_revision: 2,
        tag_ids: vec![OTHER_TAG],
        plan,
    };
    let preview = read(&db, &action(None), NOW).unwrap();
    assert_eq!(
        change(
            &mut db,
            action(Some(preview["data"]["plan"].as_str().unwrap().into())),
            NOW
        )["ok"],
        true
    );
    let tx = db.transaction().unwrap();
    observe(
        &tx,
        &id.to_string(),
        &context,
        &json!({"tag_ids":"格式错误"}),
    )
    .unwrap();
    tx.commit().unwrap();
    let state = status(&db, &id.to_string(), NOW).unwrap().unwrap();
    assert!(state.manual);
    assert_eq!(state.labels[0].id, OTHER_TAG);
}

#[test]
fn confirmed_and_naturally_settled_events_use_the_same_label_rules() {
    for explicit in [true, false] {
        let mut db = database();
        let (tag, _) = settings(&db, Input::Coarse, true);
        block(&db);
        let id = event(&mut db, json!([tag]));
        assert_eq!(
            status(&db, &id.to_string(), NOW).unwrap().unwrap().phase,
            "undetermined"
        );
        if explicit {
            complete(&mut db, id);
        } else {
            asr::refresh(&mut db, 5_000_000).unwrap();
        }
        assert_eq!(counts(&db), (1, 1));
        assert_eq!(
            status(&db, &id.to_string(), 5_000_001)
                .unwrap()
                .unwrap()
                .phase,
            "decided"
        );
        assert_eq!(
            db.query_row(
                "SELECT manual FROM cloud_tasks WHERE provider='asr'",
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap(),
            false
        );
    }
}

#[test]
fn two_manual_inputs_share_one_asr_and_keep_result_versions() {
    let mut db = database();
    let (_, strategy) = settings(&db, Input::Precise, false);
    block(&db);
    let id = event(&mut db, json!([OTHER_TAG]));
    complete(&mut db, id);
    assert_eq!(counts(&db), (0, 0));
    assert_eq!(
        change(&mut db, run(id, strategy, ManualInput::Configured), NOW)["error"]["code"],
        "precise_input_unavailable"
    );
    let coarse = change(&mut db, run(id, strategy, ManualInput::Coarse), NOW + 1);
    let coarse_id = coarse["data"]["run_id"].as_str().unwrap();
    let task = take_task(&mut db, CloudProvider::Llm, NOW + 2)
        .unwrap()
        .unwrap();
    let (_, input) = task_input(&db, &task).unwrap();
    assert!(input.contains("确认周四交付"));
    assert_eq!(
        publish(
            &mut db,
            &task,
            " ",
            NOW + 3
        )
        .unwrap_err(),
        "invalid_workflow_output"
    );
    publish(&mut db, &task, "粗转稿", NOW + 3).unwrap();
    let precise = change(
        &mut db,
        run(id, strategy, ManualInput::PreparePrecise),
        NOW + 4,
    );
    let repeat = change(
        &mut db,
        run(id, strategy, ManualInput::PreparePrecise),
        NOW + 5,
    );
    assert_eq!(precise["data"]["run_id"], repeat["data"]["run_id"]);
    assert_eq!(repeat["data"]["reused"], true);
    assert_eq!(counts(&db), (1, 1));

    let asr_task = take_task(&mut db, CloudProvider::Asr, NOW + 6)
        .unwrap()
        .unwrap();
    publish_asr(
        &mut db,
        &asr_task,
        &[crate::cloud::AsrUtterance {
            start_ms: 0,
            end_ms: 1000,
            text: "确认周四交付，负责人是李明".into(),
            speaker: Some("provider_unique_name".into()),
            words: None,
        }],
        NOW + 7,
    )
    .unwrap();
    let segment = db
        .query_row("SELECT id FROM precise_segments LIMIT 1", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap();
    let tx = db.transaction().unwrap();
    let person = crate::knowledge::create_person(&tx, "仅在本地的标记", NOW + 7).unwrap();
    crate::knowledge::bind_speaker(
        &tx,
        Uuid::parse_str(&segment).unwrap(),
        person,
        false,
        NOW + 7,
    )
    .unwrap();
    tx.commit().unwrap();
    let task = take_task(&mut db, CloudProvider::Llm, NOW + 8)
        .unwrap()
        .unwrap();
    let document = task_input(&db, &task).unwrap().1;
    assert!(document.contains("负责人是李明"));
    assert!(!document.contains("仅在本地的标记"));
    assert!(!document.contains("provider_unique_name"));
    publish(&mut db, &task, "精转稿", NOW + 9).unwrap();
    let scope = scope(&db, &id.to_string()).unwrap().unwrap();
    assert_eq!(
        read_result(&db, &scope, strategy, None, None).unwrap()["body_markdown"],
        "精转稿"
    );
    assert_eq!(
        read_result(
            &db,
            &scope,
            strategy,
            Some(Uuid::parse_str(coarse_id).unwrap()),
            None
        )
        .unwrap()["body_markdown"],
        "粗转稿"
    );
    let tx = db.transaction().unwrap();
    clear(&tx, START, END, 1, NOW + 10).unwrap();
    tx.commit().unwrap();
    assert!(read_result(&db, &scope, strategy, None, None).is_err());
    publish(&mut db, &task, "迟到", NOW + 11).unwrap();
    assert!(read_result(&db, &scope, strategy, None, None).is_err());
}

#[test]
fn anonymizing_a_precise_run_keeps_the_remaining_paid_retries() {
    for prior in [0_i64, 2, 3] {
        let mut db = database();
        let (tag, _) = settings(&db, Input::Precise, true);
        block(&db);
        let id = event(&mut db, json!([tag]));
        complete(&mut db, id);
        let asr = take_task(&mut db, CloudProvider::Asr, NOW)
            .unwrap()
            .unwrap();
        publish_asr(
            &mut db,
            &asr,
            &[crate::cloud::AsrUtterance {
                start_ms: 0,
                end_ms: 1000,
                text: "周四交付".into(),
                speaker: Some("provider_group".into()),
                words: None,
            }],
            NOW + 1,
        )
        .unwrap();
        refresh(&mut db, NOW + 2).unwrap();
        let scope = scope(&db, &id.to_string()).unwrap().unwrap();
        let document = transcript(&db, &scope, Input::Precise).unwrap();
        let mut legacy: Value = serde_json::from_str(&document).unwrap();
        assert_eq!(legacy["transcript"][0]["speaker"], 1);
        legacy["transcript"][0]["speaker"] = json!("旧版人物名");
        let old_hash = hash(encode(&legacy).unwrap());
        db.execute("UPDATE workflow_runs SET input_hash=?1", [&old_hash])
            .unwrap();
        db.execute(
            "UPDATE cloud_tasks SET target_version=?1,possible_charges=?2,
             submit_attempts=?2+1,attempts=4,retry_failures=2 WHERE target_kind='workflow'",
            params![old_hash, prior],
        )
        .unwrap();

        let provider = CloudProvider::Llm;
        let old = take_task(&mut db, provider, NOW + 3).unwrap().unwrap();
        assert_eq!(task_input(&db, &old).unwrap_err(), "workflow_superseded");
        let due = NOW + 300_000;
        db.execute(
            "UPDATE cloud_tasks SET next_attempt_ms=?2 WHERE id=?1",
            params![old.id.to_string(), due],
        )
        .unwrap();
        supersede_task(&db, &old, NOW + 4).unwrap();
        assert!(take_task(&mut db, provider, due - 1).unwrap().is_none());
        let metadata = run_metadata(&db, &scope, &old.target_id).unwrap();
        let task_id = Uuid::parse_str(metadata["task_id"].as_str().unwrap()).unwrap();
        let counters: (i64, i64, i64, i64, i64) = db
            .query_row(
                "SELECT possible_charges,submit_attempts,attempts,retry_failures,next_attempt_ms
             FROM cloud_tasks WHERE id=?1",
                [task_id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(counters, (prior, prior + 1, 4, 2, due));
        let mut now = due;
        for _ in prior..3 {
            let current = take_task(&mut db, provider, now).unwrap().unwrap();
            assert_eq!(current.target_id, old.target_id);
            assert_eq!(task_input(&db, &current).unwrap().1, document);
            crate::usage::authorize(
                &mut db,
                &current,
                "deepseek-flash",
                "test:credential",
                None,
                None,
                now,
            )
            .unwrap();
            task_failed(&db, &current, "provider_transport", now + 1).unwrap();
            now += 1_000_000;
        }
        assert!(take_task(&mut db, provider, now).unwrap().is_none());
        let metadata = run_metadata(&db, &scope, &old.target_id).unwrap();
        assert_eq!(metadata["state"], "failed");
        assert_eq!(metadata["reason"], "paid_retry_exhausted");
        retry_task(&db, task_id, now).unwrap();
        let retried = take_task(&mut db, provider, now).unwrap().unwrap();
        assert_eq!(retried.submit_attempts, 4);
        assert_eq!(retried.attempts, 0);
        assert_eq!(task_input(&db, &retried).unwrap().1, document);
        crate::usage::authorize(
            &mut db,
            &retried,
            "deepseek-flash",
            "test:credential",
            None,
            None,
            now,
        )
        .unwrap();

        // A later change and a return to the same hash must carry only this
        // new round, even when insert_task revives a previously used row.
        let mut latest = retried;
        for text in ["周五交付", "周四交付"] {
            db.execute("UPDATE precise_segments SET text=?1", [text])
                .unwrap();
            assert!(!task_current(&db, &latest).unwrap());
            supersede_task(&db, &latest, now + 1).unwrap();
            now += 1_000_000;
            latest = take_task(&mut db, provider, now).unwrap().unwrap();
            assert_eq!(latest.submit_attempts, 5);
            let charges: i64 = db
                .query_row(
                    "SELECT possible_charges FROM cloud_tasks WHERE id=?1",
                    [latest.id.to_string()],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(charges, 1);
        }
        assert_eq!(latest.id, task_id);
    }
}

#[test]
fn late_audio_invalidates_generation_until_precise_coverage_is_current() {
    for asr_completes_first in [false, true] {
        verify_late_audio(asr_completes_first);
    }
}

fn verify_late_audio(asr_completes_first: bool) {
    const MID: i64 = 3_500;
    let mut db = database();
    let (_, strategy) = settings(&db, Input::Precise, false);
    block(&db);
    db.execute(
        "UPDATE audio_blocks SET ended_ms=?1,frames=?2 WHERE id='block'",
        params![MID, (MID - START) * 48],
    )
    .unwrap();
    let id = event(&mut db, json!([OTHER_TAG]));
    complete(&mut db, id);
    let run = change(
        &mut db,
        run(id, strategy, ManualInput::PreparePrecise),
        NOW + 1,
    );
    let run_id = run["data"]["run_id"].as_str().unwrap();
    let words = |text: &str| crate::cloud::AsrUtterance {
        start_ms: 0,
        end_ms: 1_000,
        text: text.into(),
        speaker: None,
        words: None,
    };
    let first = take_task(&mut db, CloudProvider::Asr, NOW + 2)
        .unwrap()
        .unwrap();
    publish_asr(&mut db, &first, &[words("第一段")], NOW + 3).unwrap();
    let original = take_task(&mut db, CloudProvider::Llm, NOW + 4)
        .unwrap()
        .unwrap();
    assert_eq!(original.target_id, run_id);
    db.execute("INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active)
                VALUES('late','session','microphone',?1,?2,?3,?4,100,'media/late.opus','retain','complete',1)",
        params![MID,END,(MID-START)*48,(END-MID)*48]).unwrap();
    assert!(!task_current(&db, &original).unwrap());
    let late = take_task(&mut db, CloudProvider::Asr, NOW + 5)
        .unwrap()
        .unwrap();
    if asr_completes_first {
        publish_asr(&mut db, &late, &[words("第二段")], NOW + 6).unwrap();
        assert!(!task_current(&db, &original).unwrap());
    }
    publish(
        &mut db,
        &original,
        "旧覆盖",
        NOW + 7,
    )
    .unwrap();
    let scope = scope(&db, &id.to_string()).unwrap().unwrap();
    assert!(read_result(&db, &scope, strategy, None, None).is_err());
    assert_eq!(
        run_metadata(&db, &scope, run_id).unwrap()["state"],
        "waiting_precise"
    );
    if !asr_completes_first {
        publish_asr(&mut db, &late, &[words("第二段")], NOW + 7).unwrap();
    }
    let current = take_task(&mut db, CloudProvider::Llm, NOW + 8)
        .unwrap()
        .unwrap();
    assert_eq!(current.target_id, run_id);
    let input = task_input(&db, &current).unwrap().1;
    assert!(input.contains("第一段") && input.contains("第二段"));
    publish(
        &mut db,
        &current,
        "两段都到齐",
        NOW + 9,
    )
    .unwrap();
    assert_eq!(
        read_result(&db, &scope, strategy, None, None).unwrap()["body_markdown"],
        "两段都到齐"
    );
}

#[test]
fn a_fixed_manual_range_requires_its_whole_visible_scope() {
    let mut db = database();
    block(&db);
    let range = transcribe_range(&mut db, START, END, EventSources::Microphone, NOW).unwrap();
    assert!(scope(&db, &range.to_string()).unwrap().is_some());
    let clipped = range_detail(&db, START + 100, END, EventSources::Microphone, 0, 10).unwrap();
    assert_eq!(clipped.manual_range_id, Some(range));
    assert!(clipped.workflow.is_none());
    create_event(
        &mut db,
        2_000,
        4_000,
        "中间事件",
        EventSources::Microphone,
        NOW + 1,
    )
    .unwrap();
    assert!(scope(&db, &range.to_string()).unwrap().is_none());
    let visible = range_detail(&db, 4_000, END, EventSources::Microphone, 0, 10).unwrap();
    assert_eq!(visible.manual_range_id, Some(range));
    assert!(visible.workflow.is_none());
}

#[test]
fn completed_empty_window_and_recording_gap_allow_precise_minutes() {
    let mut db = database();
    let (tag, strategy) = settings(&db, Input::Precise, false);
    block(&db);
    db.execute_batch(
        "UPDATE audio_blocks SET ended_ms=3000,frames=96000 WHERE id='block';
         INSERT INTO media_gaps(id,source,started_ms,ended_ms,reason)
           VALUES('gap','microphone',3000,4000,'source_failure');
         INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active)
           VALUES('tail','session','microphone',4000,6000,144000,96000,100,'media/tail.opus','retain','complete',1);",
    )
    .unwrap();
    let id = event(&mut db, json!([tag]));
    complete(&mut db, id);
    let first = take_task(&mut db, CloudProvider::Asr, NOW + 1)
        .unwrap()
        .unwrap();
    publish_asr(
        &mut db,
        &first,
        &[crate::cloud::AsrUtterance {
            start_ms: 0,
            end_ms: 1_000,
            text: "精转会议内容".into(),
            speaker: None,
            words: None,
        }],
        NOW + 2,
    )
    .unwrap();
    let action = || run(id, strategy, ManualInput::Configured);
    assert_eq!(
        change(&mut db, action(), NOW + 3)["error"]["code"],
        "precise_input_unavailable"
    );
    let tail = take_task(&mut db, CloudProvider::Asr, NOW + 4)
        .unwrap()
        .unwrap();
    publish_asr(&mut db, &tail, &[], NOW + 5).unwrap();

    let detail = event_detail(&db, id, 0, 10).unwrap();
    assert_eq!(detail.processing_state, "partial_transcript");
    let progress = detail.transcription.unwrap();
    assert_eq!(
        (progress.total, progress.complete, progress.empty),
        (2, 2, 1)
    );
    assert_eq!(detail.audio_coverage[0].duration_ms, 1_000);
    let result = change(&mut db, action(), NOW + 6);
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["data"]["state"], "queued");
    assert_eq!(result["data"]["input"], "precise");
    assert_eq!(counts(&db), (2, 1));
    assert!(
        take_task(&mut db, CloudProvider::Asr, NOW + 7)
            .unwrap()
            .is_none()
    );
    let next = take_task(&mut db, CloudProvider::Llm, NOW + 8)
        .unwrap()
        .unwrap();
    let (_, input) = task_input(&db, &next).unwrap();
    assert!(input.contains("精转会议内容"));
    assert!(!input.contains("确认周四交付"));
}

#[test]
fn all_empty_windows_still_require_explicit_retry_or_coarse_input() {
    let mut db = database();
    let (tag, strategy) = settings(&db, Input::Precise, false);
    block(&db);
    let id = event(&mut db, json!([tag]));
    complete(&mut db, id);
    let task = take_task(&mut db, CloudProvider::Asr, NOW + 1)
        .unwrap()
        .unwrap();
    publish_asr(&mut db, &task, &[], NOW + 2).unwrap();

    let result = change(&mut db, run(id, strategy, ManualInput::Configured), NOW + 3);
    assert_eq!(result["error"]["code"], "precise_input_unavailable");
    assert_eq!(result["error"]["details"]["precise_state"], "no_transcript");
    assert!(
        take_task(&mut db, CloudProvider::Asr, NOW + 4)
            .unwrap()
            .is_none()
    );
    let waiting = change(
        &mut db,
        run(id, strategy, ManualInput::PreparePrecise),
        NOW + 5,
    );
    assert_eq!(waiting["data"]["state"], "waiting_precise");
    let retry = take_task(&mut db, CloudProvider::Asr, NOW + 6)
        .unwrap()
        .unwrap();
    assert_eq!(retry.id, task.id);
    assert_eq!(counts(&db), (1, 0));
}

#[test]
fn empty_result_remains_retryable_next_to_a_whitespace_only_result() {
    let mut db = database();
    let (tag, strategy) = settings(&db, Input::Precise, false);
    block(&db);
    db.execute("INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active)
        VALUES('sys','session','system',?1,?2,0,?3,100,'media/sys.opus','retain','complete',1)", params![START,END,(END-START)*48]).unwrap();
    let id = event_with_sources(&mut db, json!([tag]), 3);
    complete(&mut db, id);
    let empty = take_task(&mut db, CloudProvider::Asr, NOW + 1)
        .unwrap()
        .unwrap();
    publish_asr(&mut db, &empty, &[], NOW + 2).unwrap();
    let blank = take_task(&mut db, CloudProvider::Asr, NOW + 3)
        .unwrap()
        .unwrap();
    publish_asr(
        &mut db,
        &blank,
        &[crate::cloud::AsrUtterance {
            start_ms: 0,
            end_ms: 1000,
            text: " \t　".into(),
            speaker: None,
            words: None,
        }],
        NOW + 4,
    )
    .unwrap();
    let detail = event_detail(&db, id, 0, 10).unwrap();
    assert_eq!(detail.processing_state, "no_transcript");
    assert_eq!(detail.transcription.unwrap().empty, 2);
    let result = change(
        &mut db,
        run(id, strategy, ManualInput::PreparePrecise),
        NOW + 5,
    );
    assert_eq!(result["data"]["state"], "waiting_precise");
    let retry = take_task(&mut db, CloudProvider::Asr, NOW + 6)
        .unwrap()
        .unwrap();
    assert_eq!(retry.id, empty.id);
    assert_eq!(counts(&db), (2, 0));
}

#[test]
fn reattached_correction_is_usable_by_waiting_and_manual_strategies() {
    let mut db = database();
    let (tag, strategy) = settings(&db, Input::Precise, true);
    block(&db);
    let id = event(&mut db, json!([tag]));
    complete(&mut db, id);
    let task = take_task(&mut db, CloudProvider::Asr, NOW + 1)
        .unwrap()
        .unwrap();
    let utterance = |text: &str| crate::cloud::AsrUtterance {
        start_ms: 0,
        end_ms: 1000,
        text: text.into(),
        speaker: None,
        words: None,
    };
    publish_asr(&mut db, &task, &[utterance("原句")], NOW + 2).unwrap();
    let segment = event_detail(&db, id, 0, 10).unwrap().precise_segments[0].id;
    let tx = db.transaction().unwrap();
    crate::knowledge::correct_text(&tx, segment, "人工修订", NOW + 3).unwrap();
    retranscribe_event_in(&tx, id, 2, NOW + 4).unwrap();
    tx.commit().unwrap();
    let replacement = take_task(&mut db, CloudProvider::Asr, NOW + 5)
        .unwrap()
        .unwrap();
    publish_asr(&mut db, &replacement, &[utterance("")], NOW + 6).unwrap();
    let detail = event_detail(&db, id, 0, 10).unwrap();
    assert_eq!(detail.processing_state, "transcribed");
    assert_eq!(detail.precise_segments[0].text, "人工修订");
    refresh(&mut db, NOW + 7).unwrap();
    assert_eq!(counts(&db).1, 1);
    let manual = change(&mut db, run(id, strategy, ManualInput::Configured), NOW + 8);
    assert_eq!(manual["data"]["reused"], true);
    let llm = take_task(&mut db, CloudProvider::Llm, NOW + 9)
        .unwrap()
        .unwrap();
    assert!(task_input(&db, &llm).unwrap().1.contains("人工修订"));
}

#[test]
fn blank_utterance_crossing_a_confirmed_boundary_does_not_block_minutes() {
    for (start, end) in [(START + 500, END), (START, END - 500)] {
        let mut db = database();
        let (_, strategy) = settings(&db, Input::Precise, false);
        block(&db);
        db.execute("DELETE FROM coarse_segments", []).unwrap();
        db.execute("INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active)
            VALUES('sys','session','system',?1,?2,0,?3,100,'media/sys.opus','retain','complete',1)", params![START,END,(END-START)*48]).unwrap();
        transcribe_range(&mut db, START, END, EventSources::Both, NOW).unwrap();
        for n in 0..2 {
            let task = take_task(&mut db, CloudProvider::Asr, NOW + 1 + 2 * n)
                .unwrap()
                .unwrap();
            let (start_ms, end_ms, text) = if task.source.as_deref() == Some("system") {
                if start > START {
                    (0, 1000, " \t　")
                } else {
                    (4000, 5000, " \t　")
                }
            } else {
                (1200, 1800, "有效发言")
            };
            let sentence = crate::cloud::AsrUtterance {
                start_ms,
                end_ms,
                text: text.into(),
                speaker: None,
                words: None,
            };
            publish_asr(&mut db, &task, &[sentence], NOW + 2 + 2 * n).unwrap();
        }
        let target = change(
            &mut db,
            Action::ConfirmRange {
                started_ms: start,
                ended_ms: end,
                sources: EventSources::Both,
                title: None,
            },
            NOW + 6,
        );
        let id = Uuid::parse_str(target["data"]["event_id"].as_str().unwrap()).unwrap();
        asr::refresh(&mut db, NOW + 7).unwrap();
        let detail = event_detail(&db, id, 0, 10).unwrap();
        let progress = detail.transcription.unwrap();
        assert_eq!(progress.empty, 1);
        assert!(!progress.boundary_clipped);
        let result = change(&mut db, run(id, strategy, ManualInput::Configured), NOW + 8);
        assert_eq!(result["data"]["state"], "queued", "{result}");
        assert_eq!(counts(&db), (2, 1));
    }
}

#[test]
fn partial_precise_waits_for_repairable_clipping_but_not_an_empty_source() {
    for clipped in [false, true] {
        let mut db = database();
        let (_, strategy) = settings(&db, Input::Precise, false);
        block(&db);
        db.execute("INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active)
            VALUES('sys','session','system',?1,?2,0,?3,100,'media/sys.opus','retain','complete',1)", params![START,END,(END-START)*48]).unwrap();
        let id = event_with_sources(&mut db, json!([OTHER_TAG]), 3);
        complete(&mut db, id);
        change(
            &mut db,
            run(id, strategy, ManualInput::PreparePrecise),
            NOW + 1,
        );
        for index in 0..2 {
            let task = take_task(&mut db, CloudProvider::Asr, NOW + 2 + index * 2)
                .unwrap()
                .unwrap();
            let has_text =
                task.source.as_deref() == Some(if clipped { "system" } else { "microphone" });
            let mut utterances = if clipped || has_text {
                vec![crate::cloud::AsrUtterance {
                    start_ms: 0,
                    end_ms: 1_000,
                    text: if has_text {
                        "可用文字"
                    } else {
                        "跨边界"
                    }
                    .into(),
                    speaker: None,
                    words: None,
                }]
            } else {
                Vec::new()
            };
            if clipped && !has_text {
                utterances.push(crate::cloud::AsrUtterance {
                    start_ms: 1_600,
                    end_ms: 2_400,
                    text: "同一任务的有效内段".into(),
                    speaker: None,
                    words: None,
                });
            }
            publish_asr(&mut db, &task, &utterances, NOW + 3 + index * 2).unwrap();
            if clipped && !has_text {
                db.execute(
                    "UPDATE event_asr_refs SET started_ms=?2 WHERE task_id=?1",
                    params![task.id.to_string(), START + 500],
                )
                .unwrap();
            }
        }
        let scope = scope(&db, &id.to_string()).unwrap().unwrap();
        assert_eq!(ready_precise(&db, &scope).unwrap(), !clipped);
        refresh(&mut db, NOW + 6).unwrap();
        assert_eq!(counts(&db), (2, if clipped { 0 } else { 1 }));
        db.execute("UPDATE audio_blocks SET media_path=NULL WHERE id='sys'", [])
            .unwrap();
        if clipped {
            db.execute("UPDATE audio_blocks SET ended_ms=2500,frames=(2500-started_ms)*48 WHERE id='block'",[]).unwrap();
            assert!(!ready_precise(&db, &scope).unwrap());
            assert_eq!(
                change(
                    &mut db,
                    run(id, strategy, ManualInput::PreparePrecise),
                    NOW + 7
                )["ok"],
                true
            );
            let preserved = transcript(&db, &scope, Input::Precise).unwrap();
            assert!(preserved.contains("可用文字"));
            assert!(preserved.contains("同一任务的有效内段"));
            assert!(!preserved.contains("跨边界"));
            let next = take_task(&mut db, CloudProvider::Asr, NOW + 8)
                .unwrap()
                .unwrap();
            assert_eq!(next.source.as_deref(), Some("microphone"));
        } else {
            assert!(ready_precise(&db, &scope).unwrap());
            let next = take_task(&mut db, CloudProvider::Llm, NOW + 7)
                .unwrap()
                .unwrap();
            assert!(task_input(&db, &next).unwrap().1.contains("可用文字"));
        }
    }
}

#[test]
fn stale_label_selection_does_not_apply_when_the_catalog_changes() {
    let mut db = database();
    let (tag, _) = settings(&db, Input::Coarse, false);
    let id = event(&mut db, json!([OTHER_TAG]));
    complete(&mut db, id);
    let action = |plan| Action::Tags {
        event_id: id,
        expected_revision: 2,
        tag_ids: vec![tag],
        plan,
    };
    let preview = read(&db, &action(None), NOW + 1).unwrap();
    let (rev, mut config) = configuration(&db).unwrap();
    config.tags.clear();
    config.auto_asr = AutoAsr::All;
    assert_eq!(set(&db, config, rev, false)["ok"], true);
    let denied = change(
        &mut db,
        action(Some(preview["data"]["plan"].as_str().unwrap().to_owned())),
        NOW + 2,
    );
    assert_eq!(denied["error"]["code"], "tag_selection_stale");
    assert_eq!(denied["error"]["details"]["revision"], 2);
    assert!(
        !status(&db, &id.to_string(), NOW + 2)
            .unwrap()
            .unwrap()
            .manual
    );
}

#[test]
fn legacy_event_previews_new_asr_before_saving_tags() {
    let mut db = database();
    block(&db);
    let id = Uuid::new_v4();
    let tx = db.transaction().unwrap();
    insert_generated_event(
        &tx,
        &id.to_string(),
        START,
        END,
        1,
        "旧会议",
        None,
        None,
        END,
    )
    .unwrap();
    tx.execute(
        "UPDATE named_events SET completed_ms=?2,boundary_locked=1 WHERE id=?1",
        params![id.to_string(), END],
    )
    .unwrap();
    tx.commit().unwrap();
    let action = |plan| Action::Tags {
        event_id: id,
        expected_revision: 1,
        tag_ids: vec![OTHER_TAG],
        plan,
    };
    let preview = read(&db, &action(None), NOW).unwrap();
    assert_eq!(
        preview["data"]["actions"],
        json!([{"kind":"asr","reuse":false,"may_add":true}])
    );
    assert_eq!(counts(&db), (0, 0));
    let applied = change(
        &mut db,
        action(Some(preview["data"]["plan"].as_str().unwrap().into())),
        NOW + 1,
    );
    assert_eq!(applied["data"]["actions"], preview["data"]["actions"]);
    assert_eq!(counts(&db), (1, 0));
}

#[test]
fn partial_asr_coverage_is_not_previewed_as_reuse_only() {
    let mut db = database();
    block(&db);
    db.execute("INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active)
        VALUES('sys','session','system',?1,?2,0,?3,100,'media/sys.opus','retain','complete',1)", params![START,END,(END-START)*48]).unwrap();
    let id = Uuid::new_v4();
    let tx = db.transaction().unwrap();
    insert_generated_event(
        &tx,
        &id.to_string(),
        START,
        END,
        3,
        "双声源旧会议",
        None,
        None,
        END,
    )
    .unwrap();
    tx.execute(
        "UPDATE named_events SET completed_ms=?2,boundary_locked=1 WHERE id=?1",
        params![id.to_string(), END],
    )
    .unwrap();
    let version = asr_version(3, START, END);
    asr::schedule(
        &tx,
        "event",
        &id.to_string(),
        &version,
        START,
        END,
        1,
        false,
        NOW,
        asr::VERSION,
    )
    .unwrap();
    asr::plan_event(
        &tx,
        &id.to_string(),
        &version,
        START,
        END,
        1,
        false,
        NOW,
        asr::VERSION,
    )
    .unwrap();
    tx.commit().unwrap();
    let action = |plan| Action::Tags {
        event_id: id,
        expected_revision: 1,
        tag_ids: vec![OTHER_TAG],
        plan,
    };
    let preview = read(&db, &action(None), NOW).unwrap();
    assert_eq!(
        preview["data"]["actions"],
        json!([{"kind":"asr","reuse":true,"may_add":true}])
    );
    assert_eq!(counts(&db), (1, 0));
    let applied = change(
        &mut db,
        action(Some(preview["data"]["plan"].as_str().unwrap().into())),
        NOW + 1,
    );
    assert_eq!(applied["data"]["actions"], preview["data"]["actions"]);
    assert_eq!(counts(&db), (2, 0));
}

#[test]
fn clipped_precise_without_text_or_audio_is_a_terminal_failure() {
    let mut db = database();
    let (_, strategy) = settings(&db, Input::Precise, false);
    block(&db);
    let id = event(&mut db, json!([OTHER_TAG]));
    complete(&mut db, id);
    let waiting = change(
        &mut db,
        run(id, strategy, ManualInput::PreparePrecise),
        NOW + 1,
    );
    let run_id = waiting["data"]["run_id"].as_str().unwrap();
    let asr = take_task(&mut db, CloudProvider::Asr, NOW + 2)
        .unwrap()
        .unwrap();
    publish_asr(
        &mut db,
        &asr,
        &[crate::cloud::AsrUtterance {
            start_ms: 0,
            end_ms: 1_000,
            text: "跨界句".into(),
            speaker: None,
            words: None,
        }],
        NOW + 3,
    )
    .unwrap();
    db.execute(
        "UPDATE event_asr_refs SET started_ms=?2 WHERE task_id=?1",
        params![asr.id.to_string(), START + 500],
    )
    .unwrap();
    db.execute("UPDATE audio_blocks SET media_path=NULL", [])
        .unwrap();
    let scope = scope(&db, &id.to_string()).unwrap().unwrap();
    assert_eq!(precise_state(&db, &scope).unwrap(), "partial_transcript");
    let state = run_metadata(&db, &scope, run_id).unwrap();
    assert_eq!(state["state"], "failed");
    assert_eq!(state["reason"], "no_transcript");
    assert!(
        take_task(&mut db, CloudProvider::Llm, NOW + 4)
            .unwrap()
            .is_none()
    );
}

#[test]
fn unsettled_new_events_do_not_starve_an_eligible_older_event() {
    let mut db = database();
    block(&db);
    let older = event(&mut db, Value::Null);
    let tx = db.transaction().unwrap();
    for index in 0..32 {
        let id = Uuid::new_v4().to_string();
        let start = 2_000_000 + index * 10_000;
        insert_generated_event(
            &tx,
            &id,
            start,
            start + 5_000,
            1,
            "待整理",
            None,
            None,
            start,
        )
        .unwrap();
        track(&tx, &id).unwrap();
        tx.execute("INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active)
                    VALUES(?1,'new','microphone',?2,?3,?4,240000,100,'media/pending.opus','retain','processing',1)",params![id,start,start+5_000,index*480_000]).unwrap();
    }
    judge_due(&tx, 5_000_000).unwrap();
    assert_eq!(
        status(&tx, &older.to_string(), 5_000_000)
            .unwrap()
            .unwrap()
            .phase,
        "decided"
    );
    tx.commit().unwrap();
}

#[test]
fn correction_previews_then_adds_and_cancels_only_unsubmitted_actions() {
    let mut db = database();
    let (tag, strategy) = settings(&db, Input::Precise, true);
    block(&db);
    let id = event(&mut db, json!([Uuid::new_v4()]));
    assert_eq!(
        status(&db, &id.to_string(), NOW)
            .unwrap()
            .unwrap()
            .tag_state,
        "failed"
    );
    complete(&mut db, id);
    let preview = read(
        &db,
        &Action::Tags {
            event_id: id,
            expected_revision: 2,
            tag_ids: vec![tag],
            plan: None,
        },
        NOW,
    )
    .unwrap();
    assert_eq!(preview["data"]["actions"].as_array().unwrap().len(), 2);
    assert_eq!(
        preview["data"]["actions"][1]["strategy_id"],
        json!(strategy)
    );
    assert_eq!(
        change(
            &mut db,
            Action::Tags {
                event_id: id,
                expected_revision: 2,
                tag_ids: vec![tag],
                plan: Some(preview["data"]["plan"].as_str().unwrap().to_owned())
            },
            NOW + 1
        )["ok"],
        true
    );
    assert_eq!(counts(&db), (1, 0));
    let preview = read(
        &db,
        &Action::Tags {
            event_id: id,
            expected_revision: 3,
            tag_ids: vec![OTHER_TAG],
            plan: None,
        },
        NOW + 1,
    )
    .unwrap();
    assert_eq!(preview["data"]["cancel_asr"].as_array().unwrap().len(), 1);
    assert_eq!(
        preview["data"]["cancel_strategies"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        change(
            &mut db,
            Action::Tags {
                event_id: id,
                expected_revision: 3,
                tag_ids: vec![OTHER_TAG],
                plan: Some(preview["data"]["plan"].as_str().unwrap().to_owned())
            },
            NOW + 2
        )["ok"],
        true
    );
    assert_eq!(counts(&db), (0, 0));
    assert_eq!(
        event_state(&db, &id.to_string(), &asr_version(1, START, END)).unwrap(),
        "asr_skipped"
    );
}

fn evidence_text(start_ms: i64, end_ms: i64) -> crate::cloud::AsrUtterance {
    crate::cloud::AsrUtterance {
        start_ms,
        end_ms,
        text: "测试句".into(),
        speaker: None,
        words: None,
    }
}
fn evidence_task(db: &mut Connection, p: CloudProvider, t: i64) -> CloudTask {
    take_task(db, p, NOW + t).unwrap().unwrap()
}

#[test]
fn converting_exact_range_preserves_saved_minutes() {
    let mut db = database();
    let (_, strategy) = settings(&db, Input::Precise, false);
    block(&db);
    let range = transcribe_range(&mut db, START, END, EventSources::Microphone, NOW).unwrap();
    let t = evidence_task(&mut db, CloudProvider::Asr, 1);
    publish_asr(&mut db, &t, &[evidence_text(100, 500)], NOW + 2).unwrap();
    let run = change(
        &mut db,
        Action::Run {
            event_id: range,
            strategy_id: strategy,
            expected_revision: 1,
            config_revision: 2,
            input: ManualInput::Configured,
        },
        NOW + 3,
    );
    let run_id = Uuid::parse_str(run["data"]["run_id"].as_str().unwrap()).unwrap();
    let t = evidence_task(&mut db, CloudProvider::Llm, 4);
    publish(&mut db, &t, "旧纪要", NOW + 5).unwrap();
    let result = |id| Action::Result {
        event_id: id,
        strategy_id: strategy,
        version_id: Some(run_id),
        cursor: None,
    };
    assert_eq!(
        read(&db, &result(range), NOW + 6).unwrap()["data"]["body_markdown"],
        "旧纪要"
    );
    let target = change(
        &mut db,
        Action::ConfirmRange {
            started_ms: START,
            ended_ms: END,
            sources: EventSources::Microphone,
            title: None,
        },
        NOW + 7,
    );
    let new = Uuid::parse_str(target["data"]["event_id"].as_str().unwrap()).unwrap();
    assert_eq!(
        read(&db, &result(range), NOW + 8).unwrap_err(),
        "event_not_found"
    );
    assert_eq!(
        read(&db, &result(new), NOW + 8).unwrap()["data"]["body_markdown"],
        "旧纪要"
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM workflow_runs WHERE body='旧纪要'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert_eq!(
        event_detail(&db, new, 0, 10)
            .unwrap()
            .precise_segments
            .len(),
        1
    );
}

#[test]
fn overlapping_failed_range_does_not_block_fully_covered_event() {
    let mut db = database();
    let (_, strategy) = settings(&db, Input::Precise, false);
    block(&db);
    db.execute("DELETE FROM coarse_segments", []).unwrap();
    transcribe_range(&mut db, START, START + 2000, EventSources::Microphone, NOW).unwrap();
    let a = evidence_task(&mut db, CloudProvider::Asr, 1);
    task_failed(&db, &a, "provider_invalid_timing", NOW + 2).unwrap();
    transcribe_range(&mut db, START, END, EventSources::Microphone, NOW + 3).unwrap();
    let b = evidence_task(&mut db, CloudProvider::Asr, 4);
    assert_eq!((b.start, b.end), (START, END));
    publish_asr(
        &mut db,
        &b,
        &[evidence_text(0, 1800), evidence_text(2000, 5000)],
        NOW + 5,
    )
    .unwrap();
    let target = change(
        &mut db,
        Action::ConfirmRange {
            started_ms: START,
            ended_ms: END,
            sources: EventSources::Microphone,
            title: None,
        },
        NOW + 6,
    );
    let new = Uuid::parse_str(target["data"]["event_id"].as_str().unwrap()).unwrap();
    asr::refresh(&mut db, NOW + 7).unwrap();
    let detail = event_detail(&db, new, 0, 10).unwrap();
    assert_eq!(detail.precise_segments.len(), 2);
    assert_eq!(detail.processing_state, "transcribed");
    assert_eq!(detail.transcription.unwrap().total, 1);
    // If even part of the failed interval becomes uncovered it must block again.
    db.execute(
        "UPDATE event_asr_refs SET started_ms=?2 WHERE task_id=?1",
        params![b.id.to_string(), START + 500],
    )
    .unwrap();
    let partial = change(
        &mut db,
        run(new, strategy, ManualInput::Configured),
        NOW + 7,
    );
    assert_eq!(
        partial["error"]["details"]["precise_state"],
        "partial_asr_failed"
    );
    db.execute(
        "UPDATE event_asr_refs SET started_ms=?2 WHERE task_id=?1",
        params![b.id.to_string(), START],
    )
    .unwrap();
    let res = change(
        &mut db,
        run(new, strategy, ManualInput::Configured),
        NOW + 8,
    );
    assert_eq!(res["data"]["state"], "queued");
    assert_eq!(counts(&db), (2, 1));
    // Only the already covered part still has audio. The missing tail
    // cannot be repaired by another upload of that same part.
    db.execute(
        "UPDATE event_asr_refs SET ended_ms=?2 WHERE task_id=?1",
        params![b.id.to_string(), START + 1000],
    )
    .unwrap();
    db.execute(
        "UPDATE audio_blocks SET ended_ms=?1,frames=48000",
        [START + 1000],
    )
    .unwrap();
    let choice = change(
        &mut db,
        run(new, strategy, ManualInput::Configured),
        NOW + 9,
    );
    assert_eq!(choice["error"]["details"]["prepare_precise"], false);
}

#[test]
fn partial_failure_no_missing_audio_to_retry() {
    for empty in [false, true] {
        let mut db = database();
        let (tag, strategy) = settings(&db, Input::Precise, false);
        block(&db);
        db.execute("INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active) VALUES('sys','session','system',?1,?2,0,?3,100,'media/sys.opus','retain','complete',1)", params![START,END,(END-START)*48]).unwrap();
        let id = event_with_sources(&mut db, json!([tag]), 3);
        complete(&mut db, id);
        for i in 0..2 {
            let t = evidence_task(&mut db, CloudProvider::Asr, 1 + 2 * i);
            if t.source.as_deref() == Some("system") {
                task_failed(&db, &t, "provider_invalid_timing", NOW + 2 + 2 * i).unwrap();
            } else {
                let lines = if empty {
                    vec![]
                } else {
                    vec![evidence_text(0, 2000)]
                };
                publish_asr(&mut db, &t, &lines, NOW + 2 + 2 * i).unwrap();
            }
        }
        db.execute(
            "UPDATE audio_blocks SET media_path=NULL WHERE source='system'",
            [],
        )
        .unwrap();
        let res = change(&mut db, run(id, strategy, ManualInput::Configured), NOW + 5);
        assert_eq!(res["error"]["details"]["prepare_precise"], false);
        assert_eq!(
            res["error"]["details"]["precise_state"],
            if empty {
                "asr_failed"
            } else {
                "partial_asr_failed"
            }
        );
        assert!(
            take_task(&mut db, CloudProvider::Asr, NOW + 7)
                .unwrap()
                .is_none()
        );
        assert_eq!(counts(&db), (2, 0));
    }
}

#[test]
fn prior_input_error_allows_shortened_transcript() {
    let mut db = database();
    let (tag, strategy) = settings(&db, Input::Precise, true);
    block(&db);
    let id = event(&mut db, json!([tag]));
    complete(&mut db, id);
    let t = evidence_task(&mut db, CloudProvider::Asr, 1);
    let phrases = (0..90)
        .map(|i| evidence_text(i * 50, i * 50 + 49))
        .collect::<Vec<_>>();
    publish_asr(&mut db, &t, &phrases, NOW + 2).unwrap();
    let ids = event_detail(&db, id, 0, 100).unwrap().precise_segments;
    let tx = db.transaction().unwrap();
    for seg in &ids {
        crate::knowledge::correct_text(&tx, seg.id, &"甲".repeat(2000), NOW + 3).unwrap();
    }
    tx.commit().unwrap();
    let s = scope(&db, &id.to_string()).unwrap().unwrap();
    assert_eq!(
        transcript(&db, &s, Input::Precise).unwrap_err(),
        "input_too_large"
    );
    refresh(&mut db, NOW + 4).unwrap();
    let tx = db.transaction().unwrap();
    for seg in &ids[0..10] {
        crate::knowledge::revert_text(&tx, seg.id, NOW + 5).unwrap();
    }
    tx.commit().unwrap();
    let size = transcript(&db, &s, Input::Precise).unwrap().len();
    assert!(size < INPUT_LIMIT);
    let res = change(&mut db, run(id, strategy, ManualInput::Configured), NOW + 6);
    assert_eq!(res["data"]["reused"], false);
    assert_eq!(res["data"]["state"], "queued");
    assert!(
        take_task(&mut db, CloudProvider::Llm, NOW + 7)
            .unwrap()
            .is_some()
    );
}

#[test]
fn invalid_optional_understanding_keeps_independent_results() {
    let mut db = database();
    let (tag, _) = settings(&db, Input::Coarse, true);
    block(&db);
    let id = confirm_historical(&mut db);
    let t = evidence_task(&mut db, CloudProvider::Llm, 1);
    let sent = rebuild::input(&db, &t).unwrap();
    let answer = json!({"events":[{"start_ms":START,"end_ms":END,"title":"有效标题","summary":"有效摘要","tag_ids":[tag]}]});
    assert_eq!(
        rebuild::publish(&mut db, &t, &sent, answer, NOW + 2).unwrap(),
        1
    );
    let detail = event_detail(&db, id, 0, 10).unwrap();
    assert_eq!(detail.summary.as_deref(), Some("有效摘要"));
    assert_eq!(detail.title.as_deref(), Some("有效标题"));
    assert_eq!(detail.workflow.unwrap().tag_state, "tagged");
    assert_eq!(counts(&db), (1, 1));
}

#[test]
fn hidden_empty_manual_range_does_not_block_old_scope() {
    let mut db = database();
    let (_, strategy) = settings(&db, Input::Precise, false);
    block(&db);
    db.execute("DELETE FROM coarse_segments", []).unwrap();
    let old = transcribe_range(&mut db, START, END, EventSources::Microphone, NOW).unwrap();
    let t = evidence_task(&mut db, CloudProvider::Asr, 1);
    publish_asr(&mut db, &t, &[evidence_text(100, 500)], NOW + 2).unwrap();
    let run = change(
        &mut db,
        Action::Run {
            event_id: old,
            strategy_id: strategy,
            expected_revision: 1,
            config_revision: 2,
            input: ManualInput::Configured,
        },
        NOW + 3,
    );
    assert_eq!(run["ok"], true);
    let t = evidence_task(&mut db, CloudProvider::Llm, 4);
    publish(&mut db, &t, "旧纪要", NOW + 5).unwrap();
    let result = Action::Result {
        event_id: old,
        strategy_id: strategy,
        version_id: None,
        cursor: None,
    };
    assert_eq!(
        read(&db, &result, NOW + 6).unwrap()["data"]["body_markdown"],
        "旧纪要"
    );
    transcribe_range(
        &mut db,
        START + 3000,
        END,
        EventSources::Microphone,
        NOW + 7,
    )
    .unwrap();
    let t = evidence_task(&mut db, CloudProvider::Asr, 8);
    publish_asr(&mut db, &t, &[], NOW + 9).unwrap();
    db.execute(
        "UPDATE audio_blocks SET media_path=NULL,retention_decision='raw_audio'",
        [],
    )
    .unwrap();
    let detail = range_detail(&db, START, END, EventSources::Microphone, 0, 10).unwrap();
    assert_eq!(detail.manual_range_id, Some(old));
    assert_eq!(detail.precise_segments.len(), 1);
    assert!(detail.workflow.is_some());
    assert_eq!(
        read(&db, &result, NOW + 10).unwrap()["data"]["body_markdown"],
        "旧纪要"
    );
}

#[test]
fn manual_partial_request_does_not_expand_to_nonmatching_event() {
    for in_flight in [false, true] {
        let mut db = database();
        let (_, strategy) = settings(&db, Input::Precise, false);
        block(&db);
        transcribe_range(
            &mut db,
            START,
            START + 1000,
            EventSources::Microphone,
            NOW - 4,
        )
        .unwrap();
        let first = evidence_task(&mut db, CloudProvider::Asr, -3);
        if !in_flight {
            publish_asr(&mut db, &first, &[evidence_text(100, 500)], NOW - 2).unwrap();
        }
        let id = confirm_historical(&mut db);
        let t = evidence_task(&mut db, CloudProvider::Llm, 1);
        let sent = rebuild::input(&db, &t).unwrap();
        rebuild::publish(&mut db,&t,&sent,json!({"events":[{"start_ms":START,"end_ms":END,"title":"其他","summary":"非会议","tag_ids":[OTHER_TAG],"understanding":{"topics":[],"key_points":[],"mentioned_objects":[]}}]}),NOW+2).unwrap();
        let s = scope(&db, &id.to_string()).unwrap().unwrap();
        let (meta, auto) = recorded_status(&db, &s).unwrap().unwrap();
        assert_eq!(meta.phase, "decided");
        assert!(!auto);
        assert!(
            take_task(&mut db, CloudProvider::Asr, NOW + 3)
                .unwrap()
                .is_none()
        );
        assert_eq!(counts(&db), (1, 0));
        assert_eq!(
            event_detail(&db, id, 0, 10).unwrap().precise_segments.len(),
            usize::from(!in_flight)
        );
        let action = |input| Action::Run {
            event_id: id,
            strategy_id: strategy,
            expected_revision: s.revision,
            config_revision: 2,
            input,
        };
        let choice = change(&mut db, action(ManualInput::Configured), NOW + 4);
        assert_eq!(choice["error"]["details"]["prepare_precise"], true);
        assert_eq!(counts(&db), (1, 0));
        let result = change(&mut db, action(ManualInput::PreparePrecise), NOW + 5);
        assert_eq!(result["data"]["state"], "waiting_precise");
        let extra = evidence_task(&mut db, CloudProvider::Asr, 6);
        assert_eq!((extra.start, extra.end), (START + 1000, END));
        assert_eq!(counts(&db), (2, 0));
        if in_flight {
            publish_asr(&mut db, &first, &[evidence_text(100, 500)], NOW + 7).unwrap();
        }
        publish_asr(&mut db, &extra, &[evidence_text(100, 500)], NOW + 8).unwrap();
        assert!(
            take_task(&mut db, CloudProvider::Llm, NOW + 9)
                .unwrap()
                .is_some()
        );
    }
}

#[test]
fn automatic_event_reuses_existing_manual_transcript() {
    let mut db = database();
    let (_, strategy) = settings(&db, Input::Precise, false);
    block(&db);
    let old = transcribe_range(&mut db, START, END, EventSources::Microphone, NOW).unwrap();
    let task = evidence_task(&mut db, CloudProvider::Asr, 1);
    publish_asr(&mut db, &task, &[evidence_text(100, 1000)], NOW + 2).unwrap();
    db.execute(
        "UPDATE audio_blocks SET media_path=NULL,retention_decision='raw_audio'",
        [],
    )
    .unwrap();
    assert_eq!(
        range_detail(&db, START, END, EventSources::Microphone, 0, 100)
            .unwrap()
            .precise_segments
            .len(),
        1
    );
    refresh_candidates(&mut db, 2_000_000, false).unwrap();
    let t = evidence_task(&mut db, CloudProvider::Llm, 2_000_000);
    let sent = llm_input(&db, &t).unwrap();
    assert_eq!(publish_fit_with_input(&mut db,&t,&sent,json!({"events":[{"start_ms":START,"end_ms":END,"sources":"microphone","title":"其他","summary":"普通记录","tag_ids":[OTHER_TAG]}]}),2_030_000).unwrap(),1);
    refresh(&mut db, 2_040_000).unwrap();
    let key = db
        .query_row(
            "SELECT id FROM named_events WHERE deleted_ms IS NULL",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap();
    let id = Uuid::parse_str(&key).unwrap();
    let detail = event_detail(&db, id, 0, 10).unwrap();
    assert_eq!(detail.precise_segments.len(), 1);
    assert_eq!(detail.processing_state, "transcribed");
    assert!(scope(&db, &old.to_string()).unwrap().is_none());
    let generated = change(
        &mut db,
        Action::Run {
            event_id: id,
            strategy_id: strategy,
            expected_revision: detail.revision.unwrap(),
            config_revision: 2,
            input: ManualInput::Configured,
        },
        2_050_000,
    );
    assert_eq!(generated["data"]["state"], "queued");
    assert_eq!(counts(&db), (1, 1));
}

#[test]
fn confirmed_candidate_with_no_observations_is_settled_without_claim() {
    let mut db = database();
    block(&db);
    refresh_candidates(&mut db, 2_000_000, false).unwrap();
    let id = event(&mut db, json!([OTHER_TAG]));
    assert_eq!(
        change(
            &mut db,
            Action::Complete {
                event_id: id,
                expected_revision: 1,
                started_ms: None,
                ended_ms: None
            },
            2_000_001
        )["ok"],
        true
    );
    assert!(
        take_task(&mut db, CloudProvider::Llm, 2_020_000)
            .unwrap()
            .is_none()
    );
    assert_eq!(db.query_row("SELECT count(*) FROM candidate_windows WHERE state='complete' AND error_code='no_coarse_text'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
}

#[test]
fn newly_confirmed_window_closes_its_own_automatic_claim_only() {
    for manual in [false, true] {
        let mut db = database();
        block(&db);
        refresh_candidates(&mut db, 2_000_000, manual).unwrap();
        let task = evidence_task(&mut db, CloudProvider::Llm, 2_000_000);
        let before: Value = serde_json::from_str(&llm_input(&db, &task).unwrap()).unwrap();
        assert!(!settle_claimed_fit(&mut db, &task, &before, 2_010_000).unwrap());
        let id = event(&mut db, json!([OTHER_TAG]));
        assert_eq!(
            change(
                &mut db,
                Action::Complete {
                    event_id: id,
                    expected_revision: 1,
                    started_ms: None,
                    ended_ms: None
                },
                2_030_000
            )["ok"],
            true
        );
        let request: Value = serde_json::from_str(&llm_input(&db, &task).unwrap()).unwrap();
        assert_eq!(request["observations"], json!([]));
        assert_eq!(
            settle_claimed_fit(&mut db, &task, &request, 2_040_000).unwrap(),
            !manual
        );
        assert_eq!(task_current(&db, &task).unwrap(), manual);
    }
}

#[test]
fn named_event_export_without_media() {
    use std::io::Read;
    let mut db = database();
    let id = create_event(
        &mut db,
        START,
        END,
        "仅有标题",
        EventSources::Microphone,
        NOW,
    )
    .unwrap();
    assert_eq!(
        event_detail(&db, id, 0, 10).unwrap().title.as_deref(),
        Some("仅有标题")
    );
    let dir = tempfile::tempdir().unwrap();
    let export_count = |db: &Connection, name: &str, source| {
        let dest = dir.path().join(name);
        crate::archive::export(
            db,
            dir.path(),
            START,
            END,
            source,
            false,
            false,
            &dest,
            &Mutex::new(()),
        )
        .unwrap();
        let mut tar = tar::Archive::new(std::fs::File::open(dest).unwrap());
        let mut body = String::new();
        for e in tar.entries().unwrap() {
            let mut e = e.unwrap();
            if e.path().unwrap().to_str() == Some("manifest.json") {
                e.read_to_string(&mut body).unwrap();
            }
        }
        let manifest: Value = serde_json::from_str(&body).unwrap();
        manifest["events"].as_u64().unwrap()
    };
    assert_eq!(
        export_count(&db, "included.tar", EventSources::Microphone),
        1
    );
    assert_eq!(export_count(&db, "other.tar", EventSources::System), 0);
    delete_event(&mut db, id, 1, NOW + 1).unwrap();
    assert_eq!(
        export_count(&db, "deleted.tar", EventSources::Microphone),
        0
    );
}

#[test]
fn inflight_rebuild_growth_does_not_retry_business_error() {
    use crate::task_runtime::{Lane, Runtime};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let mut db = database();
    let _ = settings(&db, Input::Coarse, true);
    block(&db);
    let _ = confirm_historical(&mut db);
    let t = evidence_task(&mut db, CloudProvider::Llm, 1);
    let small = rebuild::input(&db, &t).unwrap();
    // Match a long multi-row event at the size boundary.
    for i in 0..240 {
        db.execute(
            "INSERT INTO coarse_segments VALUES(?1,'block','session','microphone',?2,?3,?4,'test')",
            params![
                Uuid::new_v4().to_string(),
                START + i * 20,
                START + i * 20 + 18,
                "a".repeat(1850)
            ],
        )
        .unwrap();
    }
    let sent = rebuild::input(&db, &t).unwrap();
    assert!(sent.len() > small.len());
    let (rev, mut cfg) = configuration(&db).unwrap();
    cfg.tags[0].criteria = "x".repeat(61000);
    assert_eq!(set(&db, cfg, rev, false)["ok"], true);
    assert_eq!(
        rebuild::input(&db, &t).unwrap_err(),
        "understanding_input_too_large"
    );
    let stop = Arc::new(AtomicBool::new(false));
    let jobs = Runtime::new(stop.clone());
    let mut calls = 0;
    let result=jobs.persist(Lane::Llm,||{
        calls+=1;
        if calls==2 {stop.store(true,Ordering::Release);}
        rebuild::publish(&mut db,&t,&sent,json!({"events":[{"start_ms":START,"end_ms":END,"summary":"摘要","understanding":{"topics":[],"key_points":[],"mentioned_objects":[]}}]}),NOW+2)
    });
    assert_eq!(result.unwrap_err(), "understanding_input_too_large");
    assert_eq!(calls, 1);
}

#[test]
fn midnight_range_without_conflicting_owner() {
    let mut db = database();
    block(&db);
    let key = transcribe_range(&mut db, START, END, EventSources::Microphone, NOW).unwrap();
    let t = evidence_task(&mut db, CloudProvider::Asr, 1);
    publish_asr(
        &mut db,
        &t,
        &[evidence_text(100, 500), evidence_text(4000, 4900)],
        NOW + 2,
    )
    .unwrap();
    assert!(scope(&db, &key.to_string()).unwrap().is_some());
    for (start, end) in [(START, 3000), (3000, END)] {
        let d = timeline(&db, start, end)
            .unwrap()
            .into_iter()
            .find(|d| d.manual_range_id == Some(key))
            .unwrap();
        assert_eq!((d.started_ms, d.ended_ms), (START, END));
        assert!(d.workflow.is_some());
        assert!(
            range_detail(&db, d.started_ms, d.ended_ms, d.sources, 0, 100)
                .unwrap()
                .workflow
                .is_some()
        );
        assert!(
            range_detail(&db, start, end, EventSources::Microphone, 0, 100)
                .unwrap()
                .workflow
                .is_none()
        );
    }
}

#[test]
fn whitespace_only_prepare_replaces_blank_task() {
    let mut db = database();
    let (tag, strategy) = settings(&db, Input::Precise, false);
    block(&db);
    let id = event(&mut db, json!([tag]));
    complete(&mut db, id);
    let a = evidence_task(&mut db, CloudProvider::Asr, 1);
    let mut blank = evidence_text(0, 1000);
    blank.text = "  ".into();
    publish_asr(&mut db, &a, &[blank], NOW + 2).unwrap();
    assert_eq!(
        event_detail(&db, id, 0, 10).unwrap().processing_state,
        "no_transcript"
    );
    let res = change(&mut db, run(id, strategy, ManualInput::Configured), NOW + 3);
    assert_eq!(res["error"]["details"]["prepare_precise"], true);
    let res = change(
        &mut db,
        run(id, strategy, ManualInput::PreparePrecise),
        NOW + 4,
    );
    assert_eq!(res["data"]["state"], "waiting_precise");
    let retry = evidence_task(&mut db, CloudProvider::Asr, 5);
    assert_ne!(retry.id, a.id);
    publish_asr(&mut db, &retry, &[evidence_text(0, 1000)], NOW + 6).unwrap();
    assert_eq!(
        event_detail(&db, id, 0, 10).unwrap().precise_segments.len(),
        1
    );
    assert!(
        take_task(&mut db, CloudProvider::Llm, NOW + 7)
            .unwrap()
            .is_some()
    );
}

#[test]
fn speaker_group_missing_when_label_absent() {
    let mut db = database();
    let (tag, _) = settings(&db, Input::Precise, false);
    block(&db);
    let id = event(&mut db, json!([tag]));
    complete(&mut db, id);
    let t = evidence_task(&mut db, CloudProvider::Asr, 1);
    publish_asr(&mut db, &t, &[evidence_text(0, 1000)], NOW + 2).unwrap();
    let seg = event_detail(&db, id, 0, 10)
        .unwrap()
        .precise_segments
        .remove(0);
    assert_eq!(seg.speaker_revision, 0);
    assert!(crate::knowledge::object_revision(&db, "speaker_group", seg.id).is_err());
    assert!(crate::knowledge::object_revision(&db, "segment", seg.id).is_ok());
}

#[test]
fn prior_submitted_task_after_retention() {
    let mut db = database();
    let (tag, strategy) = settings(&db, Input::Precise, false);
    block(&db);
    let id = event(&mut db, json!([tag]));
    complete(&mut db, id);
    let a = evidence_task(&mut db, CloudProvider::Asr, 1);
    mark_submit_intent(&db, &a, NOW + 2).unwrap();
    db.execute(
        "UPDATE cloud_tasks SET state='failed',error_code='provider_read_failed' WHERE id=?1",
        [a.id.to_string()],
    )
    .unwrap();
    db.execute(
        "UPDATE audio_blocks SET media_path=NULL,retention_decision='raw_audio'",
        [],
    )
    .unwrap();
    let res = change(&mut db, run(id, strategy, ManualInput::Configured), NOW + 3);
    assert_eq!(res["error"]["code"], "precise_input_unavailable");
    assert_eq!(res["error"]["details"]["prepare_precise"], true);
    let waiting = change(
        &mut db,
        run(id, strategy, ManualInput::PreparePrecise),
        NOW + 4,
    );
    assert_eq!(waiting["data"]["state"], "waiting_precise");
    let b = evidence_task(&mut db, CloudProvider::Asr, 5);
    assert_eq!(b.id, a.id);
    assert_eq!(b.remote_id, a.remote_id);
    assert_eq!(b.submit_attempts, 1);
}

#[test]
fn shared_range_repairs_only_the_scope_requested() {
    for (confirm, failed) in [(false, false), (true, false), (true, true)] {
        let mut db = database();
        let (_, strategy) = settings(&db, Input::Precise, false);
        block(&db);
        db.execute("DELETE FROM coarse_segments", []).unwrap();
        let range = transcribe_range(&mut db, START, END, EventSources::Microphone, NOW).unwrap();
        let first = evidence_task(&mut db, CloudProvider::Asr, 1);
        if failed {
            task_failed(&db, &first, "provider_invalid_timing", NOW + 2).unwrap();
        } else {
            let mut blank = evidence_text(0, 1000);
            blank.text = "　 ".into();
            publish_asr(&mut db, &first, &[blank], NOW + 2).unwrap();
        }
        let action = if confirm {
            let target = change(
                &mut db,
                Action::ConfirmRange {
                    started_ms: START,
                    ended_ms: END,
                    sources: EventSources::Microphone,
                    title: None,
                },
                NOW + 3,
            );
            let id = Uuid::parse_str(target["data"]["event_id"].as_str().unwrap()).unwrap();
            run(id, strategy, ManualInput::PreparePrecise)
        } else {
            Action::Run {
                event_id: range,
                strategy_id: strategy,
                expected_revision: 1,
                config_revision: 2,
                input: ManualInput::PreparePrecise,
            }
        };
        let res = change(&mut db, action, NOW + 4);
        assert_eq!(res["data"]["state"], "waiting_precise");
        let retry = evidence_task(&mut db, CloudProvider::Asr, 5);
        assert!(
            take_task(&mut db, CloudProvider::Asr, NOW + 6)
                .unwrap()
                .is_none()
        );
        publish_asr(&mut db, &retry, &[evidence_text(0, 1000)], NOW + 7).unwrap();
        assert_eq!(retry.target_kind, if confirm { "event" } else { "range" });
        assert_ne!(retry.id, first.id);
        if !failed {
            let original: i64 = db
                .query_row(
                    "SELECT count(*) FROM precise_segments WHERE task_id=?1",
                    [first.id.to_string()],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(original, 1);
        }
        assert!(
            take_task(&mut db, CloudProvider::Llm, NOW + 8)
                .unwrap()
                .is_some()
        );
    }
}

#[test]
fn automatic_naming_keeps_unresolved_range_failures_and_original_query() {
    let mut db = database();
    let (_, strategy) = settings(&db, Input::Precise, false);
    block(&db);
    db.execute("INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active) VALUES('sys','session','system',?1,?2,0,?3,100,'media/sys.opus','retain','complete',1)",params![START,END,(END-START)*48]).unwrap();
    db.execute(
        "INSERT INTO coarse_segments VALUES(?1,'sys','session','system',?2,?3,'收到','test')",
        params![Uuid::new_v4().to_string(), START, END],
    )
    .unwrap();
    transcribe_range(&mut db, START, END, EventSources::Both, NOW).unwrap();
    let mut original = None;
    for n in 0..2 {
        let t = evidence_task(&mut db, CloudProvider::Asr, 1 + 2 * n);
        if t.source.as_deref() == Some("system") {
            mark_submit_intent(&db, &t, NOW + 2 + 2 * n).unwrap();
            db.execute("UPDATE cloud_tasks SET state='failed',error_code='provider_read_failed' WHERE id=?1",[t.id.to_string()]).unwrap();
            original = Some(t.remote_id);
        } else {
            publish_asr(&mut db, &t, &[evidence_text(10, 500)], NOW + 2 + 2 * n).unwrap();
        }
    }
    db.execute(
        "UPDATE audio_blocks SET media_path=NULL,retention_decision='raw_audio'",
        [],
    )
    .unwrap();
    refresh_candidates(&mut db, 2_000_000, false).unwrap();
    let t = evidence_task(&mut db, CloudProvider::Llm, 2_000_000);
    let sent = llm_input(&db, &t).unwrap();
    assert_eq!(publish_fit_with_input(&mut db,&t,&sent,json!({"events":[{"start_ms":START,"end_ms":END,"sources":"both","title":"双轨","summary":"记录","tag_ids":[OTHER_TAG]}]}),2_030_000).unwrap(),1);
    refresh(&mut db, 2_040_000).unwrap();
    let id = timeline(&db, START, END)
        .unwrap()
        .into_iter()
        .find_map(|row| row.id)
        .unwrap();
    let d = event_detail(&db, id, 0, 10).unwrap();
    assert_eq!(d.processing_state, "partial_asr_failed");
    let action = |input| Action::Run {
        event_id: id,
        strategy_id: strategy,
        expected_revision: d.revision.unwrap(),
        config_revision: 2,
        input,
    };
    let res = change(&mut db, action(ManualInput::Configured), 2_050_000);
    assert_eq!(res["error"]["details"]["prepare_precise"], true);
    change(&mut db, action(ManualInput::PreparePrecise), 2_060_000);
    let retry = take_task(&mut db, CloudProvider::Asr, 2_070_000)
        .unwrap()
        .unwrap();
    assert_eq!(Some(retry.remote_id), original);
    assert_eq!(retry.submit_attempts, 1);
}

#[test]
fn confirmed_link_does_not_keep_an_empty_automatic_candidate_alive() {
    for explicit in [false, true] {
        let mut db = database();
        block(&db);
        refresh_candidates(&mut db, 2_000_000, false).unwrap();
        let task = evidence_task(&mut db, CloudProvider::Llm, 2_000_000);
        let id = event(&mut db, json!([OTHER_TAG]));
        if explicit {
            task_failed(&db, &task, "provider_http_403", 2_021_000).unwrap();
        } else {
            defer_paused(&mut db, &task, 2_021_000).unwrap();
            db.execute(
                "INSERT INTO event_candidate_links VALUES(?1,0,?2)",
                params![task.target_id, id.to_string()],
            )
            .unwrap();
        }
        assert_eq!(
            change(
                &mut db,
                Action::Complete {
                    event_id: id,
                    expected_revision: 1,
                    started_ms: None,
                    ended_ms: None
                },
                2_030_000
            )["ok"],
            true
        );
        if explicit {
            retry_task(&db, task.id, 2_040_000).unwrap();
        }
        let next = take_task(&mut db, CloudProvider::Llm, 2_050_000).unwrap();
        assert_eq!(next.map(|t| t.id), explicit.then_some(task.id));
    }
}

#[test]
fn cross_day_context_lists_a_whole_manual_range_once() {
    let db = database();
    let day = 86_400_000;
    let id = Uuid::new_v4();
    db.execute(
        "INSERT INTO manual_ranges VALUES(?1,?2,?3,1,1)",
        params![id.to_string(), day - 1000, day + 1000],
    )
    .unwrap();
    db.execute(
        "INSERT INTO coarse_segments VALUES(?1,'b','s','microphone',?2,?3,'跨日','test')",
        params![Uuid::new_v4().to_string(), day - 1000, day + 1000],
    )
    .unwrap();
    let q = loppi_protocol::context::Query::parse(
        "list",
        json!({"time":{"from":"1970-01-01T00:00:00Z","to":"1970-01-03T00:00:00Z"}}),
    )
    .unwrap();
    let result = crate::context::query(&db, &q, Uuid::new_v4());
    let items = result["data"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["manual_range_id"], id.to_string());
}

#[test]
fn explicit_repair_of_a_shorter_event_never_resubmits_the_full_range() {
    for failed in [false, true] {
        let mut db = database();
        let (_, strategy) = settings(&db, Input::Precise, false);
        block(&db);
        transcribe_range(&mut db, START, END, EventSources::Microphone, NOW - 4).unwrap();
        let old = evidence_task(&mut db, CloudProvider::Asr, -3);
        if failed {
            task_failed(&db, &old, "provider_http_403", NOW - 2).unwrap();
        } else {
            publish_asr(&mut db, &old, &[], NOW - 2).unwrap();
        }
        let (a, b) = (START + 1000, START + 3000);
        let id = Uuid::new_v4();
        let tx = db.transaction().unwrap();
        insert_generated_event(&tx, &id.to_string(), a, b, 1, "短事件", None, None, END).unwrap();
        let input = json!({"classification":classification_context(&tx).unwrap()});
        observe(
            &tx,
            &id.to_string(),
            &input,
            &json!({"tag_ids":[OTHER_TAG]}),
        )
        .unwrap();
        tx.commit().unwrap();
        complete(&mut db, id);
        let res = change(
            &mut db,
            run(id, strategy, ManualInput::PreparePrecise),
            NOW + 1,
        );
        assert_eq!(res["data"]["state"], "waiting_precise");
        let fresh = evidence_task(&mut db, CloudProvider::Asr, 2);
        assert_eq!((fresh.start, fresh.end), (a, b));
        assert_ne!(fresh.id, old.id);
        assert_eq!(
            cloud_task_by_id(&db, old.id).unwrap().remote_id,
            old.remote_id
        );
        assert!(
            take_task(&mut db, CloudProvider::Asr, NOW + 3)
                .unwrap()
                .is_none()
        );
        publish_asr(&mut db, &fresh, &[evidence_text(20, 500)], NOW + 4).unwrap();
        assert!(
            take_task(&mut db, CloudProvider::Llm, NOW + 5)
                .unwrap()
                .is_some()
        );
    }
}
