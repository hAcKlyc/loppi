//! Included only in disposable Core benchmark builds, with no production hooks.
use super::*;
use crate::{cloud, moments, now_ms, task_runtime::tests::queue_integration::isolated_core, usage};
use loppi_protocol::workflow::Tag;
use serde_json::json;
use std::cell::RefCell;
use std::{fs, path::PathBuf, time::Instant};

const MODEL: &str = "deepseek-flash";
const LLM: CloudProvider = CloudProvider::Llm;
const GROUP: Uuid = Uuid::from_u128(70);
const STRATEGY: Uuid = Uuid::from_u128(80);
const EVENT: Uuid = Uuid::from_u128(90);
thread_local! {static TIMES:RefCell<(Instant,Value,String)>=RefCell::new((Instant::now(),json!({}),String::new()));}

pub fn mark(key: &str) {
    TIMES.with_borrow_mut(|(start, t, _)| {
        let now = json!(start.elapsed().as_micros());
        // Track each model response without counting a normal continuation as a retry.
        if key == "wire" {
            if t["turns"].is_null() {
                t["turns"] = json!([]);
            }
            t["turns"].as_array_mut().unwrap().push(json!({}));
        }
        if let Some(turn) = t["turns"].as_array_mut().and_then(|a| a.last_mut()) {
            if turn[key].is_null() {
                turn[key] = now.clone();
            }
        }
        if t[key].is_null() || key == "done" {
            t[key] = now;
        }
    });
}
pub fn received(reason: &Value) {
    mark("done");
    TIMES.with_borrow_mut(|(_, t, _)| {
        t["finish"] = reason.clone();
        if let Some(turn) = t["turns"].as_array_mut().and_then(|a| a.last_mut()) {
            turn["finish"] = reason.clone();
        }
    });
}
pub fn preview(body: &str) {
    mark("first");
    TIMES.with_borrow_mut(|(_, t, last)| {
        if !body.starts_with(last.as_str()) {
            t["backtrack"] = json!(true);
        }
        *last = body.into();
    });
}
fn seed(db: &mut Connection, dir: &std::path::Path, case: &Value) {
    let kind = case["kind"].as_str().unwrap();
    if kind == "verification" {
        return;
    }
    if kind == "screenshot" {
        let relative = PathBuf::from(format!("screenshots/{EVENT}.png"));
        fs::create_dir_all(dir.join("screenshots")).unwrap();
        fs::copy(case["png"].as_str().unwrap(), dir.join(&relative)).unwrap();
        let tx = db.transaction().unwrap();
        moments::save_capture(
            &tx,
            &moments::CaptureResult {
                id: EVENT,
                relative,
                triggered_ms: START,
                captured_ms: START + 1,
                ocr_text: None,
                ocr_state: "failed",
            },
            NOW,
        )
        .unwrap();
        tx.commit().unwrap();
        return;
    }
    if let Some(source) = case["fixture"].as_str() {
        let from = case["from_ms"].as_i64().unwrap();
        let to = case["to_ms"].as_i64().unwrap();
        db.execute(
            "ATTACH DATABASE ?1 AS src",
            [format!("file:{source}?mode=ro&immutable=1")],
        )
        .unwrap();
        for table in ["audio_blocks", "coarse_segments"] {
            let columns: String = db
                .query_row(
                    &format!(
                        "SELECT group_concat(name,',') FROM pragma_table_info('{table}', 'src')"
                    ),
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            db.execute(&format!("INSERT INTO {table}({columns}) SELECT {columns} FROM src.{table} WHERE started_ms<?2 AND ended_ms>?1"),params![from,to]).unwrap();
        }
        db.execute("DETACH DATABASE src", []).unwrap();
    }
    let tx = db.transaction().unwrap();
    for (i, b) in case["rows"].as_array().into_iter().flatten().enumerate() {
        let id = Uuid::from_u128(1000 + i as u128).to_string();
        let (start, end, source, txt) =
            (&b[0], &b[1], b[2].as_str().unwrap(), b[3].as_str().unwrap());
        let (a, z) = (start.as_i64().unwrap(), end.as_i64().unwrap());
        tx.execute("INSERT INTO audio_blocks(id,session_id,source,started_ms,ended_ms,sample_start,frames,bytes,media_path,retention_decision,analysis_state,speech_active)
        VALUES(?1,'session',?2,?3,?4,0,?5,100,?6,'retain','complete',1)",params![id,source,a,z,(z-a)*48,format!("media/{id}.opus")]).unwrap();
        tx.execute(
            "INSERT INTO coarse_segments VALUES(?1,?1,'session',?2,?3,?4,?5,'fixture')",
            params![id, source, a, z, txt],
        )
        .unwrap();
    }
    let typed = case["tags"] == true || kind == "workflow";
    let input = if case["precise"] == true {
        Input::Precise
    } else {
        Input::Coarse
    };
    if typed {
        let mut config = Config {
            tags: vec![Tag {
                id: GROUP,
                name: "项目安排".into(),
                criteria: "讨论具体项目交付时间或负责人".into(),
            }],
            ..Config::default()
        };
        config.auto_asr = AutoAsr::Tags {
            tag_ids: if kind == "workflow" && input == Input::Precise {
                vec![GROUP]
            } else {
                vec![]
            },
        };
        if kind == "workflow" {
            config.strategies.push(Strategy {
                id: STRATEGY,
                name: "纪要".into(),
                prompt: case["prompt"].as_str().unwrap().into(),
                input,
                tag_ids: if case["auto"] == true {
                    vec![GROUP]
                } else {
                    vec![]
                },
            });
        }
        tx.execute(
            "UPDATE workflow_config SET revision=2,document=?1",
            [serde_json::to_string(&config).unwrap()],
        )
        .unwrap();
    }
    for e in case["prior"].as_array().into_iter().flatten() {
        let id = e["id"].as_str().unwrap();
        insert_generated_event(
            &tx,
            id,
            e["start_ms"].as_i64().unwrap(),
            e["end_ms"].as_i64().unwrap(),
            e["source_mask"].as_i64().unwrap(),
            e["title"].as_str().unwrap(),
            e["summary"].as_str().map(String::from),
            e["understanding"]
                .is_object()
                .then(|| e["understanding"].to_string()),
            NOW,
        )
        .unwrap();
        tx.execute(
            "UPDATE named_events SET revision=?2,title_locked=?3,completed_ms=?4 WHERE id=?1",
            params![
                id,
                e["revision"].as_i64().unwrap_or(1),
                e["locked"] == true,
                if e["complete"] == true {
                    Some(NOW)
                } else {
                    None
                }
            ],
        )
        .unwrap();
        if kind == "workflow" {
            observe(
                &tx,
                id,
                &json!({"classification":classification_context(&tx).unwrap()}),
                &json!({"tag_ids":[GROUP]}),
            )
            .unwrap();
        }
    }
    match kind {
        "candidate" => {
            for w in case["windows"].as_array().unwrap() {
                let (id, a, z) = (
                    w["id"].as_str().unwrap(),
                    w["start_ms"].as_i64().unwrap(),
                    w["end_ms"].as_i64().unwrap(),
                );
                tx.execute(
                    "INSERT INTO candidate_windows VALUES(?1,?2,?3,'fixture','pending',NULL)",
                    params![id, a, z],
                )
                .unwrap();
                insert_task(
                    &tx,
                    "llm",
                    kind,
                    id,
                    "fixture",
                    a,
                    z,
                    None,
                    true,
                    NOW,
                    FIT_POLICY_VERSION,
                )
                .unwrap();
            }
        }
        "event" if typed => {
            let answer = write(
                &tx,
                Action::Retag {
                    event_id: EVENT,
                    expected_revision: 1,
                },
                Uuid::from_u128(666),
                NOW,
            )
            .unwrap();
            assert_eq!(answer["ok"], true);
        }
        "event" => {
            rebuild::enqueue(&tx, EVENT, NOW).unwrap();
        }
        "reorganization" => {
            let id = Uuid::from_u128(666);
            if case["adjust"] == true {
                completion::confirm(&tx, id, EVENT, 1, START, END, NOW).unwrap();
            } else {
                reorganization::enqueue(
                    &tx,
                    id,
                    START,
                    END,
                    case["title"].as_str().unwrap(),
                    EventSources::Microphone,
                    NOW,
                )
                .unwrap();
            }
        }
        "workflow" => {
            completion::confirm(&tx, Uuid::from_u128(666), EVENT, 1, START, END, NOW).unwrap();
        }
        _ => panic!(),
    }
    tx.commit().unwrap();
    if kind == "workflow" {
        if input == Input::Precise {
            let task = take_task(db, CloudProvider::Asr, NOW + 2).unwrap().unwrap();
            publish_asr(
                db,
                &task,
                &[cloud::AsrUtterance {
                    start_ms: 0,
                    end_ms: END - START,
                    text: case["rows"][0][3].as_str().unwrap().into(),
                    speaker: Some("fixture".into()),
                    words: None,
                }],
                NOW + 3,
            )
            .unwrap();
        }
        if case["auto"] != true {
            assert_eq!(
                change(db, run(EVENT, STRATEGY, ManualInput::Configured), NOW + 4)["ok"],
                true
            );
        }
    }
}

fn saved(db: &Connection, kind: &str) -> Value {
    match kind {
        "screenshot"=>db.query_row("SELECT image_summary,image_transcript FROM moments",[],|r|Ok(json!({"summary":r.get::<_,Option<String>>(0)?,"transcript":r.get::<_,Option<String>>(1)?}))).unwrap(),
        "workflow"=>db.query_row("SELECT body,automatic,count(*) OVER () FROM workflow_runs",[],|r|Ok(json!({"body":r.get::<_,Option<String>>(0)?,"auto":r.get::<_,bool>(1)?,"versions":r.get::<_,i64>(2)?}))).unwrap(),
        _=>json!({"events":db.prepare("SELECT n.id,started_ms,ended_ms,title,source_mask,summary,understanding_json,completed_ms,labels FROM named_events n LEFT JOIN event_workflow e ON e.event_id=n.id WHERE deleted_ms IS NULL ORDER BY started_ms,n.id").unwrap()
            .query_map([],|r|Ok(json!({"id":r.get::<_,String>(0)?,"start_ms":r.get::<_,i64>(1)?,"end_ms":r.get::<_,i64>(2)?,"title":r.get::<_,String>(3)?,"mask":r.get::<_,i64>(4)?,
              "summary":r.get::<_,Option<String>>(5)?,"understanding":r.get::<_,Option<String>>(6)?.and_then(|s|serde_json::from_str::<Value>(&s).ok()),"complete":r.get::<_,Option<i64>>(7)?.is_some(),"labels":r.get::<_,Option<String>>(8)?}))).unwrap().collect::<Result<Vec<_>,_>>().unwrap()}),
    }
}

fn tally(db: &Connection) -> Value {
    json!(db.prepare("SELECT input_tokens,cached_tokens,output_tokens,cost_nano,state,response_model,started_ms,observed_ms FROM usage_requests ORDER BY rowid").unwrap().query_map([],|r|
        Ok(json!({"input":r.get::<_,Option<i64>>(0)?,"cached":r.get::<_,Option<i64>>(1)?,"output":r.get::<_,Option<i64>>(2)?,"nano":r.get::<_,Option<i64>>(3)?,
        "state":r.get::<_,String>(4)?,"model":r.get::<_,Option<String>>(5)?,"sent":r.get::<_,i64>(6)?,"observed":r.get::<_,i64>(7)?}))).unwrap().collect::<Result<Vec<_>,_>>().unwrap())
}

#[test]
#[ignore = "Only the paired benchmark driver should start this test."]
fn paired_replay() {
    let file = PathBuf::from(std::env::var_os("LOPPI_CASE").unwrap());
    let out = PathBuf::from(std::env::var_os("LOPPI_RESULT").unwrap());
    assert!(!out.exists());
    let case: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    let kind = case["kind"].as_str().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let state = isolated_core(tmp.path());
    let paid = std::env::var("LOPPI_REAL_UNDERSTANDING_ALLOW").as_deref() == Ok("1");
    let account = if paid {
        // Only read the connection reference. No live data enters the fixture.
        let config = Connection::open_with_flags(
            loppi_protocol::data_dir().unwrap().join("loppi.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        credential_reference(&config, LLM).unwrap().unwrap()
    } else {
        "fixture".into()
    };
    {
        let mut store = state.store.lock().unwrap();
        set_configured_with_credential(&store.db, LLM, MODEL, &account).unwrap();
        set_configured(&store.db, CloudProvider::Asr, "bigmodel").unwrap();
        seed(&mut store.db, tmp.path(), &case);
    }
    let mut results = vec![];
    let mut attempts = vec![];
    let windows = case["windows"].as_array().map_or(1, Vec::len);
    for _ in 0..windows {
        let started = Instant::now();
        let mut taskid = None;
        loop {
            TIMES.with_borrow_mut(|t| *t = (started, json!({}), String::new()));
            if kind == "verification" {
                assert!(paid);
                let key = cloud::credential(LLM, &account)
                    .unwrap()
                    .expect("connection unavailable");
                let status = cloud::verify_llm(&key, MODEL, &usage::Recorder::verification(&state));
                results.push(json!({"ok":status.is_ok(),"code":status.err(),"us":started.elapsed().as_micros()}));
                break;
            }
            let mut s = state.store.lock().unwrap();
            let now = now_ms().unwrap();
            let Some(task) = take_task_fair(&mut s.db, LLM, now, 0).unwrap() else {
                if taskid.is_some() {
                    drop(s);
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    continue;
                }
                panic!("no eligible task for {kind}");
            };
            assert_eq!(task.target_kind, kind);
            if let Some(id) = taskid {
                assert_eq!(task.id, id);
            }
            taskid = Some(task.id);
            let input = match kind {
                "workflow" => json!(task_input(&s.db, &task).unwrap()),
                "screenshot" => json!(moments::image(&s.db, tmp.path(), EVENT).unwrap()),
                _ => serde_json::from_str::<Value>(&llm_input(&s.db, &task).unwrap()).unwrap(),
            };
            let hash = format!("{:x}", Sha256::digest(input.to_string().as_bytes()));
            if paid && results.is_empty() && attempts.is_empty() {
                assert_eq!(hash, std::env::var("LOPPI_EXPECTED_HASH").unwrap());
            }
            if !paid {
                results.push(json!({"hash":hash,"bytes":input.to_string().len()}));
                break;
            }
            let owner =
                state
                    .jobs
                    .own(LLM.into(), task.id.to_string(), task.target_version.clone());
            drop(s);
            let result = crate::process_cloud_task(&state, &task, now, &mut None);
            let s = state.store.lock().unwrap();
            if let Err(ref error) = result {
                task_failed_with_retry(
                    &s.db,
                    &task,
                    &error.code,
                    error.retry_after_ms,
                    now_ms().unwrap(),
                )
                .unwrap();
            }
            owner.finish();
            let status: String =
                s.db.query_row(
                    "SELECT state FROM cloud_tasks WHERE id=?1",
                    [task.id.to_string()],
                    |r| r.get(0),
                )
                .unwrap();
            let data = saved(&s.db, kind);
            let us = started.elapsed().as_micros();
            let mut timing = TIMES.with_borrow(|(_, t, _)| t.clone());
            if kind == "workflow" {
                timing["equal"] = json!(TIMES.with_borrow(|(_, _, body)| data["body"] == *body));
            }
            timing["us"] = json!(us);
            timing["code"] = json!(result.err().map(|f| f.code));
            timing["state"] = json!(status);
            attempts.push(timing);
            // Keep already metered attempts if an operator interrupts backoff.
            // Only production queue state, not an attempt count, decides completion.
            if status == "pending" {
                fs::write(
                    out.with_extension("partial"),
                    serde_json::to_vec(
                        &json!({"windows":results,"pending":attempts,"usage":tally(&s.db)}),
                    )
                    .unwrap(),
                )
                .unwrap();
            }
            if status != "pending" {
                results.push(json!({"hash":hash,"ok":status=="complete","attempts":attempts,"us":us,"data":data}));
                attempts.clear();
                break;
            }
        }
        if !paid || results.last().unwrap()["ok"] != true {
            break;
        }
    }
    let costs = tally(&state.store.lock().unwrap().db);
    fs::write(
        &out,
        serde_json::to_vec(&json!({"windows":results,"usage":costs})).unwrap(),
    )
    .unwrap();
    let _ = fs::remove_file(out.with_extension("partial"));
}
