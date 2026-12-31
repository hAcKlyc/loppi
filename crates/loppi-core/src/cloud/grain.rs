//! One Grain run per queue claim. Core owns the borrowed meter, HTTP and publication.
use super::{Failure, complete_chat_content, decode_json, image_content};
use async_trait::async_trait;
use futures::{
    StreamExt,
    channel::{mpsc, oneshot},
    executor::block_on,
    future::{Either, select},
    stream,
};
use grain_agent_core::*;
use loppi_protocol::OutputFinishReason;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

// DeepSeek streams the function name and raw JSON separately. Do not decode
// arguments to a map until UniqueJson has checked nested duplicate keys.
#[derive(Default)]
struct CallParts {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Default)]
pub(super) struct ToolDelta {
    calls: Vec<CallParts>,
    bytes: usize,
    invalid: bool,
}

impl ToolDelta {
    pub fn push(&mut self, chunk: &Value) {
        let Some(choices) = chunk["choices"].as_array() else {
            return;
        };
        let Some(first) = choices.first() else { return };
        if choices.len() != 1 || first["index"].as_u64().unwrap_or(0) != 0 {
            self.invalid = true;
        }
        let calls = &first["delta"]["tool_calls"];
        if calls.is_null() {
            return;
        }
        let Some(parts) = calls.as_array() else {
            self.invalid = true;
            return;
        };
        if parts.is_empty() {
            self.invalid = true;
        }
        for part in parts {
            let Some(index) = part["index"].as_u64() else {
                self.invalid = true;
                return;
            };
            if index == self.calls.len() as u64 {
                self.calls.push(CallParts::default());
            }
            let Some(call) = self.calls.get_mut(index as usize) else {
                self.invalid = true;
                return;
            };
            if !part["type"].is_null() && part["type"] != "function" {
                self.invalid = true;
            }
            if let Some(id) = part["id"].as_str() {
                if !call.id.is_empty() && call.id != id {
                    self.invalid = true;
                }
                if call.id.is_empty() {
                    self.bytes += id.len();
                    call.id = id.into();
                }
            }
            if let Some(name) = part["function"]["name"].as_str() {
                self.bytes += name.len();
                call.name.push_str(name);
            }
            if let Some(args) = part["function"]["arguments"].as_str() {
                self.bytes += args.len();
                call.arguments.push_str(args);
            }
        }
    }

    pub(super) fn payload_bytes(&self) -> usize {
        self.bytes
    }

    pub fn finish(self) -> Value {
        if self.invalid {
            return json!([]);
        }
        if self.calls.is_empty() {
            return Value::Null;
        }
        Value::Array(self.calls.into_iter().map(|call| {
            json!({"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.arguments}})
        }).collect())
    }
}

struct Submit(ToolDefinition);

#[async_trait]
impl AgentTool for Submit {
    fn definition(&self) -> &ToolDefinition {
        &self.0
    }

    fn validate_arguments(&self, args: &Value) -> Result<(), AgentToolError> {
        // Validate the envelope. Existing publishers own all domain decisions,
        // including whether to retain an older title, summary or evidence.
        let valid = match self.0.name.as_str() {
            "submit_screenshot" => {
                args["summary"]
                    .as_str()
                    .is_some_and(|v| !v.trim().is_empty())
                    && args["transcript"].is_string()
            }
            "submit_event_rebuild" => {
                // The task fixes the scope. Title or labels can be useful on their own.
                args.is_object() && args.get("start_ms").is_none() && args.get("end_ms").is_none()
            }
            "submit_reorganization" => {
                args["events"].is_array() && args["retire_event_ids"].is_array()
            }
            _ => args["events"].is_array(),
        };
        if valid {
            Ok(())
        } else {
            Err(AgentToolError::Validation("invalid output".into()))
        }
    }

    async fn execute(
        &self,
        _: &str,
        args: Value,
        _: CancellationToken,
        _: ToolUpdateCallback,
    ) -> Result<AgentToolResult, AgentToolError> {
        // A rebuild tool accepts one event directly. Keep Core's publication
        // contract shared with the other event tasks.
        let details = if self.0.name == "submit_event_rebuild" {
            let mut event = args;
            let mut understanding = json!({});
            for key in ["topics", "key_points", "mentioned_objects"] {
                if let Some(value) = event.as_object_mut().and_then(|e| e.remove(key)) {
                    understanding[key] = value;
                }
            }
            event["understanding"] = understanding;
            json!({"events":[event]})
        } else {
            args
        };
        Ok(AgentToolResult {
            content: vec![],
            details,
            terminate: Some(true),
        })
    }
}

pub(super) fn submit_tool(kind: &str) -> Result<Arc<dyn AgentTool>, Failure> {
    let (name, description, parameters) = match kind {
        "candidate" | "reorganization" => {
            let mut schema: Value = serde_json::from_str(include_str!("../events/fit_schema.json"))
                .expect("static fit schema");
            if kind == "candidate" {
                schema["properties"]
                    .as_object_mut()
                    .unwrap()
                    .remove("retire_event_ids");
                schema["$defs"]["event"]["properties"]
                    .as_object_mut()
                    .unwrap()
                    .remove("event_id");
                (
                    "submit_event_fit",
                    "提交本窗全部可辨认的活动。续接用 merge_with_event_id，无新增内容也要提交活动范围。",
                    schema,
                )
            } else {
                schema["required"] = json!(["events", "retire_event_ids"]);
                (
                    "submit_reorganization",
                    "提交事件变更和明确退役的 ID。无变更时提交两个空数组。若仅拆出部分音源，必须同时提交两项：原 event_id 保留原时间、标题和未选音源，另用 event_id=null 新建选中音源的事件。例如只选麦克风，旧 both 项改为 system 并新建 microphone 项。切勿漏交旧项，否则声源重叠。",
                    schema,
                )
            }
        }
        "event" => (
            "submit_event_rebuild",
            "提交原边界的一场事件。",
            serde_json::from_str(include_str!("../events/rebuild_schema.json"))
                .expect("static rebuild schema"),
        ),
        "screenshot" => (
            "submit_screenshot",
            "提交截图转录和摘要。",
            json!({
                "type":"object","properties":{"summary":{"type":"string","minLength":1},"transcript":{"type":"string"}},
                "additionalProperties":false,"required":["summary","transcript"]
            }),
        ),
        _ => return Err("invalid_fit_input".to_owned().into()),
    };
    Ok(Arc::new(Submit(ToolDefinition {
        name: name.into(),
        label: name.into(),
        description: description.into(),
        parameters,
        execution_mode: None,
    })))
}

mod recent;

pub(crate) struct Scene<'a> {
    pub kind: &'a str,
    pub max_turns: Option<usize>,
    pub queries: Vec<Arc<dyn AgentTool>>,
    pub submit: Option<Arc<dyn AgentTool>>,
}

fn wire_message(msg: &Message) -> Result<Value, Failure> {
    Ok(match msg {
        Message::User(user) => {
            let content = match user.content.as_slice() {
                [UserContent::Text(t)] => json!(t.text),
                [UserContent::Image(png)] => image_content(&png.data),
                _ => return Err(invalid()),
            };
            json!({"role":"user","content":content})
        }
        Message::Assistant(m) => {
            let mut message = json!({"role":"assistant","content":null});
            let mut calls = Vec::new();
            for block in &m.content {
                match block {
                    AssistantContent::Text(t) => message["content"] = json!(t.text),
                    AssistantContent::Thinking(t) => message["reasoning_content"] = json!(t.thinking),
                    AssistantContent::ToolCall(c) => calls.push(json!({
                        "id":c.id,"type":"function","function":{"name":c.name,"arguments":c.arguments.to_string()}
                    })),
                    AssistantContent::Image(_) => return Err(invalid()),
                }
            }
            if !calls.is_empty() {
                message["tool_calls"] = Value::Array(calls);
            }
            message
        }
        Message::ToolResult(r) => {
            let mut text = String::new();
            for part in &r.content {
                let UserContent::Text(t) = part else {
                    return Err(invalid());
                };
                text.push_str(&t.text);
            }
            json!({"role":"tool","tool_call_id":r.tool_call_id,"content":text})
        }
    })
}

fn request(
    ctx: &LlmContext,
    model: &str,
    kind: &str,
    submit: Option<&str>,
) -> Result<Value, Failure> {
    let mut messages = vec![json!({"role":"system","content":ctx.system_prompt})];
    for message in &ctx.messages {
        messages.push(wire_message(message)?);
    }
    let thinking = !matches!(kind, "screenshot" | "event");
    let mut body = json!({"model":model,"thinking":{"type":if thinking {"enabled"}else{"disabled"}},
        "stream":true,"stream_options":{"include_usage":true},"messages":messages});
    if kind == "candidate" {
        body["top_p"] = json!(0.95);
    }
    if !ctx.tools.is_empty() {
        body["tools"] = Value::Array(ctx.tools.iter().map(|t|
            json!({"type":"function","function":{"name":t.name,"description":t.description,"parameters":t.parameters}})
        ).collect());
        body["tool_choice"] = match (thinking, ctx.tools.as_slice(), submit) {
            (false, [_], Some(name)) => json!({"type":"function","function":{"name":name}}),
            _ => json!("auto"),
        };
    } else if kind == "verification" {
        body["response_format"] = json!({"type":"json_object"});
    }
    Ok(body)
}

fn invalid() -> Failure {
    "provider_incomplete_output".to_owned().into()
}

fn assistant(
    response: &Value,
    ctx: &LlmContext,
    model: &str,
    submit: Option<&str>,
) -> Result<AssistantMessage, Failure> {
    let choice = &response["choices"][0];
    let message = &choice["message"];
    let mut content = Vec::new();
    let stop_reason = if choice["finish_reason"] == "tool_calls" {
        let calls = message["tool_calls"]
            .as_array()
            .filter(|c| !c.is_empty())
            .ok_or_else(invalid)?;
        if let Some(reasoning) = message["reasoning_content"].as_str() {
            content.push(AssistantContent::Thinking(ThinkingContent {
                thinking: reasoning.into(),
                signature: None,
                provider_metadata: None,
            }));
        }
        if let Some(text) = message["content"].as_str().filter(|s| !s.is_empty()) {
            content.push(AssistantContent::Text(TextContent { text: text.into() }));
        }
        let mut ids = std::collections::HashSet::new();
        for call in calls {
            let id = call["id"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(invalid)?;
            let name = call["function"]["name"].as_str().ok_or_else(invalid)?;
            // A batch may contain several queries, but a submission stands alone.
            if !ids.insert(id)
                || !ctx.tools.iter().any(|t| t.name == name)
                || (Some(name) == submit && calls.len() != 1)
            {
                return Err(invalid());
            }
            let arguments = decode_json(
                call["function"]["arguments"].as_str().ok_or_else(invalid)?,
                OutputFinishReason::ToolCalls,
            )?;
            content.push(AssistantContent::ToolCall(ToolCall {
                id: id.into(),
                name: name.into(),
                arguments,
            }));
        }
        StopReason::ToolUse
    } else {
        let text = complete_chat_content(response)?;
        if submit.is_some() || !message["tool_calls"].is_null() {
            return Err(invalid());
        }
        content.push(AssistantContent::Text(TextContent { text: text.into() }));
        StopReason::Stop
    };
    Ok(AssistantMessage {
        content,
        api: "chat-completions".into(),
        provider: "deepseek".into(),
        model: model.into(),
        timestamp: 0,
        stop_reason,
        error_message: None,
        usage: Usage::default(),
    })
}

// Grain requires a 'static provider. Hand each request to the calling thread
// so the borrowed meter, key and live preview never escape or need a new runtime.
type Exchange = (LlmContext, oneshot::Sender<AssistantMessage>);
struct Provider(mpsc::UnboundedSender<Exchange>);

#[async_trait]
impl LlmStream for Provider {
    async fn stream(
        &self,
        _: &Model,
        ctx: &LlmContext,
        _: &StreamOptions,
        _: CancellationToken,
    ) -> Result<AssistantStream, StreamError> {
        let (tx, rx) = oneshot::channel();
        self.0
            .unbounded_send((ctx.clone(), tx))
            .map_err(|_| StreamError::Aborted)?;
        let result = rx.await.map_err(|_| StreamError::Aborted)?;
        Ok(stream::iter([
            AssistantMessageEvent::Start {
                partial: result.clone(),
            },
            AssistantMessageEvent::Done { result },
        ])
        .boxed())
    }
}

pub(super) fn run(
    scene: Scene<'_>,
    model: &str,
    system: &str,
    user: &str,
    mut send: impl FnMut(Value) -> Result<Value, Failure>,
) -> Result<Value, Failure> {
    let Scene {
        kind,
        max_turns,
        queries,
        submit,
    } = scene;
    if max_turns == Some(0) {
        return Err(invalid());
    }
    let submit_name = submit.as_ref().map(|t| t.definition().name.clone());
    let content = if kind == "screenshot" {
        UserContent::Image(ImageContent {
            data: user.into(),
            mime_type: "image/png".into(),
        })
    } else {
        UserContent::text(user)
    };
    let prompt = AgentMessage::user(UserMessage {
        content: vec![content],
        timestamp: 0,
    });
    let context = AgentContext {
        system_prompt: system.into(),
        tools: queries.into_iter().chain(submit).collect(),
        ..Default::default()
    };
    let mut config = AgentLoopConfig::new(
        Model {
            id: model.into(),
            provider: "deepseek".into(),
            ..Default::default()
        },
        Arc::new(|messages| {
            Box::pin(async move {
                messages
                    .into_iter()
                    .filter_map(|m| {
                        if let AgentMessage::Standard(m) = m {
                            Some(m)
                        } else {
                            None
                        }
                    })
                    .collect()
            })
        }),
    );
    config.tool_execution = ToolExecutionMode::Sequential;
    if let Some(limit) = max_turns {
        config.should_stop_after_turn = Some(Arc::new(move |turn| {
            Box::pin(async move {
                turn.new_messages
                    .iter()
                    .filter(|m| m.as_assistant().is_some())
                    .count()
                    >= limit
            })
        }));
    }
    let (tx, mut rx) = mpsc::unbounded();
    let mut agent = std::pin::pin!(run_agent_loop(
        vec![prompt],
        context,
        config,
        Arc::new(|_| Box::pin(async {})),
        CancellationToken::new(),
        Arc::new(Provider(tx)),
    ));
    // Only service HTTP here, outside block_on. Grain drives tool execution,
    // conversation history and the decision to request another response.
    let submit = submit_name.as_deref();
    let mut messages = loop {
        match block_on(select(agent.as_mut(), rx.next())) {
            Either::Left((out, _)) => break out.map_err(|_| invalid())?,
            Either::Right((Some((ctx, reply)), _)) => {
                let response = send(request(&ctx, model, kind, submit)?)?;
                reply
                    .send(assistant(&response, &ctx, model, submit)?)
                    .map_err(|_| invalid())?;
            }
            Either::Right((None, _)) => return Err(invalid()),
        }
    };
    match messages.pop() {
        Some(AgentMessage::Standard(Message::ToolResult(r)))
            if Some(r.tool_name.as_str()) == submit =>
        {
            if r.is_error {
                // A completed submission with invalid fields must retain the
                // publisher's retry class. Only interrupted streams are transient.
                let code = match kind {
                    "screenshot" => "provider_invalid_image_result",
                    "event" => "invalid_fit_boundary_range",
                    _ => "invalid_fit_schema",
                };
                return Err(code.to_owned().into());
            }
            Ok(r.details)
        }
        Some(AgentMessage::Standard(Message::Assistant(m)))
            if submit.is_none() && m.stop_reason == StopReason::Stop =>
        {
            let [AssistantContent::Text(t)] = m.content.as_slice() else {
                return Err(invalid());
            };
            if kind == "verification" {
                decode_json(&t.text, OutputFinishReason::Stop)
            } else {
                Ok(json!(t.text))
            }
        }
        _ => Err(invalid()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::streamed_chat;
    use std::time::{Duration, Instant};

    fn reply(kind: &str, chunks: &[Value]) -> Result<Value, Failure> {
        run(
            crate::cloud::scene(kind)?,
            "deepseek-flash",
            "rules",
            "material",
            |body| {
                assert_eq!(
                    body.get("top_p"),
                    (kind == "candidate").then(|| json!(0.95)).as_ref()
                );
                if let Some(t) = body["tools"].as_array() {
                    assert_eq!(t.len(), 1);
                    assert!(body.get("response_format").is_none());
                    if matches!(kind, "screenshot" | "event") {
                        assert_eq!(
                            body["tool_choice"]["function"]["name"],
                            t[0]["function"]["name"]
                        );
                        assert_eq!(body["thinking"]["type"], "disabled");
                    } else {
                        assert_eq!(body["tool_choice"], "auto");
                        assert_eq!(body["thinking"]["type"], "enabled");
                    }
                } else {
                    assert!(matches!(kind, "workflow" | "verification"))
                }
                let mut s = String::new();
                for c in chunks {
                    s.push_str(&format!("data: {c}\n\n"))
                }
                s.push_str("data: [DONE]\n\n");
                streamed_chat(
                    s.as_bytes(),
                    Instant::now() + Duration::from_secs(1),
                    None,
                    &mut Value::Null,
                    false,
                )
            },
        )
    }

    fn call(name: &str, args: &str) -> Value {
        json!({"index":0,"id":"call_a","type":"function","function":{"name":name,"arguments":args}})
    }

    fn end(calls: Value, reason: &str) -> Value {
        json!({"choices":[{"delta":{"tool_calls":calls},"finish_reason":reason}]})
    }

    #[test]
    fn automatic_fit_has_no_manual_reorganization_instructions_or_fields() {
        let automatic = submit_tool("candidate").unwrap();
        let manual = submit_tool("reorganization").unwrap();
        for (tool, system, is_manual) in [
            (automatic, crate::events::FIT_SYSTEM, false),
            (manual, crate::events::reorganization::SYSTEM, true),
        ] {
            let schema = &tool.definition().parameters;
            assert_eq!(system.contains("user_instruction"), is_manual);
            assert_eq!(system.contains("retire_event_ids"), is_manual);
            assert_eq!(
                schema["properties"]["retire_event_ids"].is_object(),
                is_manual
            );
            let event = &schema["$defs"]["event"]["properties"];
            assert_eq!(event["event_id"].is_object(), is_manual);
            assert!(event["merge_with_event_id"].is_object());
            assert_eq!(system.contains("confirmed_ranges"), !is_manual);
            assert_eq!(system.contains("compress"), !is_manual);
            assert!(
                schema["$defs"]["object"]["properties"]
                    .get("entity_id")
                    .is_none()
            );
        }
    }

    #[test]
    fn only_one_native_submission_for_each_kind() {
        let cases = [
            ("candidate", "submit_event_fit", json!({"events":[]})),
            (
                "reorganization",
                "submit_reorganization",
                json!({"events":[],"retire_event_ids":[]}),
            ),
            (
                "screenshot",
                "submit_screenshot",
                json!({"summary":"便签","transcript":""}),
            ),
        ];
        let data = json!({"title":"题","summary":"内容","topics":[],"key_points":[],"mentioned_objects":[],"tag_ids":["a"]});
        let response = end(
            json!([call("submit_event_rebuild", &data.to_string())]),
            "tool_calls",
        );
        assert_eq!(
            reply("event", &[response]).unwrap(),
            json!({"events":[{"title":"题","summary":"内容","understanding":{"topics":[],"key_points":[],"mentioned_objects":[]},"tag_ids":["a"]}]})
        );
        for (kind, name, data) in cases {
            let response = end(json!([call(name, &data.to_string())]), "tool_calls");
            assert_eq!(reply(kind, &[response]).unwrap(), data);
        }
    }

    #[test]
    fn arguments_assemble_across_escapes_and_thinking_is_not_body() {
        let out = json!({"summary":"文档","transcript":"# 说明\n\n| 帐号 | \"A\" |\n| --- | --- |\n| 路径 | C:\\tmp |"});
        let encoded = out.to_string();
        let mut stream = vec![
            json!({"choices":[{"delta":{"reasoning_content":"do not publish"}}]}),
            json!({"choices":[{"delta":{"tool_calls":[call("submit_screenshot","")]}}]}),
        ];
        for c in encoded.chars() {
            stream.push(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":c.to_string()}}]}}]}));
        }
        stream.push(json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}));
        stream.push(json!({"choices":[],"usage":{"prompt_tokens":3}}));
        assert_eq!(reply("screenshot", &stream).unwrap(), out);
        let text = json!({"choices":[{"delta":{"content":"# 正文"},"finish_reason":"stop"}]});
        assert_eq!(
            reply("workflow", &[stream[0].clone(), text]).unwrap(),
            "# 正文"
        );
    }

    #[test]
    fn reject_wrong_duplicate_truncated_or_text_only_without_another_send() {
        let name = "submit_event_fit";
        let ok = call(name, r#"{"events":[]}"#);
        let fail = vec![
            end(json!([ok, ok]), "tool_calls"),
            end(json!([call("wrong", "{}")]), "tool_calls"),
            end(json!([call(name, "{}")]), "tool_calls"),
            end(
                json!([call(name, r#"{"events":[{"a":1,"a":2}]}"#)]),
                "tool_calls",
            ),
            end(json!([call(name, r#"{"events":["#)]), "tool_calls"),
            end(json!([ok]), "length"),
            end(json!([ok]), "content_filter"),
            end(json!([ok]), "stop"),
            end(json!([]), "tool_calls"),
            json!({"choices":[{"delta":{"content":"{\"events\":[]}"},"finish_reason":"stop"}]}),
        ];
        for response in fail {
            assert!(reply("candidate", &[response]).is_err());
        }
        let first = json!({"choices":[{"delta":{"tool_calls":[ok]}}]});
        let second = end(
            json!([{"index":1,"id":"call_b","function":{"name":name,"arguments":"{}"}}]),
            "tool_calls",
        );
        assert!(reply("candidate", &[first, second]).is_err());
        assert!(reply("workflow", &[end(json!([ok]), "tool_calls")]).is_err());
    }

    #[test]
    fn rebuild_preserves_independently_valid_fields_for_publication() {
        let partial = json!({"title":"人工确认","tag_ids":["tag"]});
        let submit = |data: Value| {
            reply(
                "event",
                &[end(
                    json!([call("submit_event_rebuild", &data.to_string())]),
                    "tool_calls",
                )],
            )
        };
        let receipt = submit(partial).unwrap();
        assert_eq!(receipt["events"][0]["title"], "人工确认");
        assert_eq!(receipt["events"][0]["tag_ids"], json!(["tag"]));
        assert!(receipt["events"][0]["understanding"]["key_points"].is_null());
        assert!(submit(json!({"summary":"重建内容"})).is_ok());
        assert!(submit(json!({"start_ms":1,"end_ms":2,"summary":"越权改写"})).is_err());
        let tool = submit_tool("event").unwrap();
        let schema = &tool.definition().parameters;
        for field in ["start_ms", "end_ms"] {
            assert!(schema["properties"].get(field).is_none());
            assert!(
                !schema["required"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(field))
            );
        }
    }

    #[test]
    fn verification_and_interrupted_streams_have_no_tool_result() {
        let ok = json!({"choices":[{"delta":{"content":"{\"ok\":true}"},"finish_reason":"stop"}]});
        assert_eq!(reply("verification", &[ok]).unwrap(), json!({"ok":true}));
        let no_id =
            json!({"index":0,"function":{"name":"submit_event_fit","arguments":"{\"events\":[]}"}});
        assert!(reply("candidate", &[end(json!([no_id]), "tool_calls")]).is_err());
        let tool = call("submit_event_fit", r#"{"events":[]}"#);
        assert!(reply("candidate", &[end(json!([tool]), "length")]).is_err());
        assert!(
            reply(
                "candidate",
                &[json!({"choices":[{"delta":{"tool_calls":[tool]}}]})]
            )
            .is_err()
        );
    }

    #[test]
    fn bad_fields_keep_the_existing_non_retryable_queue_class() {
        use crate::events;
        use loppi_protocol::CloudProvider;
        for (kind, name, args, expected) in [
            (
                "screenshot",
                "submit_screenshot",
                json!({"summary":"缺少正文"}),
                "provider_invalid_image_result",
            ),
            (
                "screenshot",
                "submit_screenshot",
                json!({"summary":" ","transcript":""}),
                "provider_invalid_image_result",
            ),
            (
                "event",
                "submit_event_rebuild",
                json!({"start_ms":1,"summary":"改写范围"}),
                "invalid_fit_boundary_range",
            ),
        ] {
            let mut store =
                crate::Store::new(rusqlite::Connection::open_in_memory().unwrap()).unwrap();
            events::set_configured_with_credential(
                &store.db,
                CloudProvider::Llm,
                "deepseek-flash",
                "deepseek:mock",
            )
            .unwrap();
            let id = uuid::Uuid::new_v4();
            let tx = store.db.transaction().unwrap();
            crate::moments::save_capture(
                &tx,
                &crate::moments::CaptureResult {
                    id,
                    relative: "screenshots/fixture.png".into(),
                    triggered_ms: 1000,
                    captured_ms: 1001,
                    ocr_text: None,
                    ocr_state: "failed",
                },
                1002,
            )
            .unwrap();
            tx.commit().unwrap();
            let mut task = events::take_task(&mut store.db, CloudProvider::Llm, 2000)
                .unwrap()
                .unwrap();
            // Isolate queue classification from unrelated material generation.
            task.target_kind = kind.into();
            store
                .db
                .execute(
                    "UPDATE cloud_tasks SET target_kind=?1,possible_charges=1 WHERE id=?2",
                    rusqlite::params![kind, task.id.to_string()],
                )
                .unwrap();
            let error = reply(
                kind,
                &[end(json!([call(name, &args.to_string())]), "tool_calls")],
            )
            .unwrap_err();
            assert_eq!(error.code, expected);
            events::task_failed_with_retry(
                &store.db,
                &task,
                &error.code,
                error.retry_after_ms,
                3000,
            )
            .unwrap();
            let state: (String, i64, i64) = store
                .db
                .query_row(
                    "SELECT state,attempts,possible_charges FROM cloud_tasks WHERE id=?1",
                    [task.id.to_string()],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            assert_eq!(state, ("failed".into(), 1, 1));
        }
    }

    #[test]
    fn failure_does_not_lose_retry_metadata() {
        for error in ["provider_deadline", "provider_http_429", "queue_deferred"] {
            let failed = run(
                crate::cloud::scene("candidate").unwrap(),
                "deepseek-flash",
                "rules",
                "material",
                |_| {
                    Err(Failure {
                        code: error.into(),
                        retry_after_ms: Some(314),
                        context: Default::default(),
                    })
                },
            )
            .unwrap_err();
            assert_eq!(failed.code, error);
            assert_eq!(failed.retry_after_ms, Some(314));
        }
    }
}

#[cfg(test)]
pub(super) mod turns;
