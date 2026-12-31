//! Synthetic lookup tools exercise the generic loop without application data.
use super::*;
use crate::cloud::{scene, streamed_chat};
use std::time::{Duration, Instant};

mod recent;

const MODEL: &str = "deepseek-flash";
struct Lookup(ToolDefinition, String, String);

#[async_trait]
impl AgentTool for Lookup {
    fn definition(&self) -> &ToolDefinition {
        &self.0
    }

    async fn execute(
        &self,
        _: &str,
        args: Value,
        _: CancellationToken,
        _: ToolUpdateCallback,
    ) -> Result<AgentToolResult, AgentToolError> {
        assert_eq!(args["key"], self.1);
        Ok(AgentToolResult::text(&self.2))
    }
}

fn lookup(name: &str, key: &str, value: &str) -> Arc<dyn AgentTool> {
    Arc::new(Lookup(
        ToolDefinition {
            name: name.into(),
            label: name.into(),
            description: "Return the value for the given key.".into(),
            parameters: json!({"type":"object","properties":{"key":{"type":"string"}},"required":["key"]}),
            execution_mode: None,
        },
        key.into(),
        value.into(),
    ))
}

fn fixture(max_turns: Option<usize>, middle: &str, answer: &str) -> Scene<'static> {
    Scene {
        kind: "workflow",
        max_turns,
        queries: vec![
            lookup("first_lookup", "start", middle),
            lookup("second_lookup", middle, answer),
        ],
        submit: Some(submit_tool("screenshot").unwrap()),
    }
}

fn call(index: usize, id: &str, name: &str, args: Value) -> Value {
    json!({"index":index,"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}})
}

fn stream_calls(calls: Value) -> Result<Value, Failure> {
    let start = json!({"choices":[{"delta":{"reasoning_content":"private "}}]});
    let end = json!({"choices":[{"delta":{"reasoning_content":"trace","tool_calls":calls},"finish_reason":"tool_calls"}]});
    let data = format!("data: {start}\n\ndata: {end}\n\ndata: [DONE]\n\n");
    streamed_chat(
        data.as_bytes(),
        Instant::now() + Duration::from_secs(1),
        Some(&mut |_| panic!("reasoning or arguments reached preview")),
        &mut Value::Null,
        true,
    )
}

#[test]
fn native_queries_then_submit_stop_with_or_without_a_budget() {
    for (limit, expected) in [
        (None, 3),
        (Some(4), 3),
        (Some(3), 3),
        (Some(2), 2),
        (Some(1), 1),
        (Some(0), 0),
    ] {
        let mut sends = 0;
        let result = run(
            fixture(limit, "middle", "answer"),
            MODEL,
            "rules",
            "input",
            |body| {
                sends += 1;
                let m = &body["messages"];
                assert_eq!(body["tools"].as_array().unwrap().len(), 3);
                assert_eq!(body["tool_choice"], "auto");
                assert_eq!(m.as_array().unwrap().len(), sends * 2);
                assert_eq!(m[0]["content"], "rules");
                assert_eq!(m[1]["content"], "input");
                if sends >= 2 {
                    assert_eq!(m[2]["reasoning_content"], "private trace");
                    assert_eq!(
                        m[2]["tool_calls"][0]["function"]["arguments"],
                        r#"{"key":"start"}"#
                    );
                    assert_eq!(
                        m[3],
                        json!({"role":"tool","tool_call_id":"a","content":"middle"})
                    );
                }
                let c = match sends {
                    1 => call(0, "a", "first_lookup", json!({"key":"start"})),
                    2 => call(0, "b", "second_lookup", json!({"key":"middle"})),
                    3 => {
                        assert_eq!(
                            m[5],
                            json!({"role":"tool","tool_call_id":"b","content":"answer"})
                        );
                        call(
                            0,
                            "c",
                            "submit_screenshot",
                            json!({"summary":"ok","transcript":"answer"}),
                        )
                    }
                    _ => panic!("request after submission"),
                };
                stream_calls(json!([c]))
            },
        );
        assert_eq!(sends, expected);
        if sends == 3 {
            assert_eq!(
                result.unwrap(),
                json!({"summary":"ok","transcript":"answer"})
            );
        } else {
            assert_eq!(result.unwrap_err().code, "provider_incomplete_output");
        }
    }
}

#[test]
fn parallel_calls_count_as_one_turn_then_text_stops() {
    let mut s = fixture(Some(2), "middle", "answer");
    s.submit = None;
    let mut sends = 0;
    let text = run(s, MODEL, "rules", "input", |body| {
        sends += 1;
        if sends == 1 {
            return stream_calls(json!([
                call(0, "a", "first_lookup", json!({"key":"start"})),
                call(1, "b", "second_lookup", json!({"key":"middle"}))
            ]));
        }
        assert_eq!(sends, 2);
        let m = &body["messages"];
        assert_eq!(m[2]["tool_calls"].as_array().unwrap().len(), 2);
        assert_eq!(m[3]["tool_call_id"], "a");
        assert_eq!(m[4]["tool_call_id"], "b");
        Ok(json!({"choices":[{"message":{"content":"# final"},"finish_reason":"stop"}]}))
    })
    .unwrap();
    assert_eq!(text, "# final");
    assert_eq!(sends, 2);
}

#[test]
fn submit_cannot_share_a_batch_and_a_later_transport_error_survives() {
    let result = run(
        fixture(None, "middle", "answer"),
        MODEL,
        "rules",
        "input",
        |_| {
            stream_calls(json!([
                call(0, "a", "first_lookup", json!({"key":"must not execute"})),
                call(
                    1,
                    "b",
                    "submit_screenshot",
                    json!({"summary":"ok","transcript":""})
                )
            ]))
        },
    );
    assert_eq!(result.unwrap_err().code, "provider_incomplete_output");
    let mut sends = 0;
    let result = run(
        fixture(None, "middle", "answer"),
        MODEL,
        "rules",
        "input",
        |_| {
            sends += 1;
            if sends == 1 {
                return stream_calls(json!([call(
                    0,
                    "a",
                    "first_lookup",
                    json!({"key":"start"})
                )]));
            }
            Err("provider_deadline".to_owned().into())
        },
    );
    assert_eq!(sends, 2);
    assert_eq!(result.unwrap_err().code, "provider_deadline");
}

#[test]
fn scenes_without_lookups_budget_one_model_response() {
    for kind in [
        "candidate",
        "event",
        "reorganization",
        "screenshot",
        "workflow",
        "verification",
    ] {
        let s = scene(kind).unwrap();
        assert_eq!(s.max_turns, Some(1));
        assert!(s.queries.is_empty());
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn probe(
    key: &str,
    endpoint: Option<&str>,
    meter: &dyn crate::usage::Meter,
    middle: &str,
    answer: &str,
) -> Value {
    crate::cloud::run_query(fixture(Some(4),middle,answer), key, MODEL,
        "Call exactly one tool per turn. First call first_lookup with key start. Then call second_lookup with its exact result as key. Finally call submit_screenshot with summary ok and transcript equal to the exact second result. No commentary.",
        "Run the synthetic test.",Instant::now()+Duration::from_secs(90),meter,endpoint.unwrap_or(crate::cloud::DEEPSEEK_URL),None).unwrap()
}
