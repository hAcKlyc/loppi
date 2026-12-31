// Synthetic model and two in-memory tools. No HTTP, audio, disk writes or product data.
use async_trait::async_trait;
use futures::StreamExt;
use grain_agent_core::*;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Replay(AtomicUsize);
#[async_trait]
impl LlmStream for Replay {
    async fn stream(
        &self,
        model: &Model,
        ctx: &LlmContext,
        _: &StreamOptions,
        _: CancellationToken,
    ) -> Result<AssistantStream, StreamError> {
        let call = self.0.fetch_add(1, SeqCst) + 1;
        let (name, arguments) = match ctx.messages.last().unwrap() {
            Message::User(u) if call == 1 && u.content == [UserContent::text("洛皮")] => {
                ("lookup", json!({}))
            }
            Message::ToolResult(t) if call == 2 && t.tool_name == "lookup" && !t.is_error => {
                assert_eq!(t.tool_call_id, "tool-1");
                let UserContent::Text(text) = &t.content[0] else {
                    panic!()
                };
                let edit: Value = serde_json::from_str(&text.text).unwrap();
                assert_eq!(edit["to"], "Loppi");
                ("propose", json!({"id":edit["id"]}))
            }
            _ => panic!("unexpected call {call}"),
        };
        let result = AssistantMessage {
            content: vec![AssistantContent::ToolCall(ToolCall {
                id: format!("tool-{call}"),
                name: name.into(),
                arguments,
            })],
            api: model.api.clone(),
            provider: model.provider.clone(),
            model: model.id.clone(),
            timestamp: 0,
            stop_reason: StopReason::ToolUse,
            error_message: None,
            usage: Usage::default(),
        };
        Ok(futures::stream::iter([
            AssistantMessageEvent::Start {
                partial: result.clone(),
            },
            AssistantMessageEvent::Done { result },
        ])
        .boxed())
    }
}
#[derive(Debug)]
struct Action(ToolDefinition);
impl Action {
    fn new(name: &str) -> Self {
        let parameters = if name == "lookup" {
            json!({"type":"object","properties":{},"additionalProperties":false})
        } else {
            json!({"type":"object","properties":{"id":{"type":"integer"}},"required":["id"],"additionalProperties":false})
        };
        Self(ToolDefinition {
            name: name.into(),
            label: name.into(),
            description: name.into(),
            parameters,
            execution_mode: None,
        })
    }
}
#[async_trait]
impl AgentTool for Action {
    fn definition(&self) -> &ToolDefinition {
        &self.0
    }
    fn validate_arguments(&self, args: &Value) -> Result<(), AgentToolError> {
        match self.0.name.as_str() {
            "lookup" if args == &json!({}) => Ok(()),
            "propose" if args == &json!({"id":7}) => Ok(()),
            _ => Err(AgentToolError::Validation(
                "not an authorized evidence reference".into(),
            )),
        }
    }
    async fn execute(
        &self,
        _: &str,
        args: Value,
        _: CancellationToken,
        _: ToolUpdateCallback,
    ) -> Result<AgentToolResult, AgentToolError> {
        self.validate_arguments(&args)?;
        if self.0.name == "lookup" {
            return Ok(AgentToolResult::text(
                json!({"from":"洛皮","to":"Loppi","id":7,"source":"other_event_user_edit"})
                    .to_string(),
            ));
        }
        let mut result = AgentToolResult::text("pending");
        result.terminate = Some(true);
        Ok(result)
    }
}
fn context(messages: Vec<AgentMessage>) -> AgentContext {
    AgentContext {
        system_prompt: "Synthetic term check".into(),
        messages,
        tools: vec![
            Arc::new(Action::new("lookup")),
            Arc::new(Action::new("propose")),
        ],
    }
}
fn config() -> AgentLoopConfig {
    let mut c = AgentLoopConfig::new(
        Model::unknown(),
        Arc::new(|messages| {
            Box::pin(async move {
                messages
                    .into_iter()
                    .map(|msg| match msg {
                        AgentMessage::Standard(m) => m,
                        _ => panic!(),
                    })
                    .collect()
            })
        }),
    );
    c.tool_execution = ToolExecutionMode::Sequential;
    c
}
#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mode = std::env::args().nth(1).unwrap_or("resume".to_owned());
    let provider = Arc::new(Replay::default());
    let emit: EventSink = Arc::new(|_| Box::pin(async {}));
    let mut cfg = config();
    if mode != "continuous" {
        cfg.should_stop_after_turn = Some(Arc::new(|_| Box::pin(async { true })));
    }
    let prompt = AgentMessage::user(UserMessage {
        content: vec![UserContent::text("洛皮")],
        timestamp: 0,
    });
    let mut all = run_agent_loop(
        vec![prompt],
        context(vec![]),
        cfg,
        emit.clone(),
        CancellationToken::new(),
        provider.clone(),
    )
    .await
    .unwrap();
    if mode != "continuous" {
        assert_eq!(provider.0.load(SeqCst), 1);
        assert!(
            matches!(all.last(),Some(AgentMessage::Standard(Message::ToolResult(t))) if t.tool_name=="lookup" && !t.is_error)
        );
        let saved = serde_json::to_vec(&all).unwrap();
        // Simulate a fresh job claim. In production check permissions, charges and evidence versions first.
        if mode == "revoked" {
            println!("grain-agent-core calls=1 tools=[lookup] status=stopped");
            return;
        }
        let restored = serde_json::from_slice(&saved).unwrap();
        let more = run_agent_loop_continue(
            context(restored),
            config(),
            emit,
            CancellationToken::new(),
            provider.clone(),
        )
        .await
        .unwrap();
        all.extend(more);
    }
    let tools: Vec<_> = all
        .iter()
        .filter_map(|m| match m {
            AgentMessage::Standard(Message::ToolResult(t)) if !t.is_error => {
                Some(t.tool_name.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(tools, ["lookup", "propose"]);
    assert_eq!(provider.0.load(SeqCst), 2);
    assert!(
        matches!(all.last(),Some(AgentMessage::Standard(Message::ToolResult(t))) if t.content==[UserContent::text("pending")])
    );
    println!("grain-agent-core calls=2 tools={tools:?} status=pending mode={mode}");
}

#[cfg(test)]
mod end_tests;
