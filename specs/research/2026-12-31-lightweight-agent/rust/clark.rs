use async_trait::async_trait;
use clark_agent::*;
use futures::stream::{self, BoxStream};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Replay {
    calls: AtomicUsize,
    empty: bool,
}

#[async_trait]
impl StreamFn for Replay {
    async fn stream(
        &self,
        req: StreamRequest,
        signal: CancellationToken,
    ) -> BoxStream<'static, StreamEvent> {
        let call = self.calls.fetch_add(1, SeqCst) + 1;
        if self.empty {
            if call == 3 {
                signal.cancel();
            }
            assert!(call <= 3);
            return Box::pin(stream::empty());
        }
        let (name, args) = match req.messages.last().unwrap() {
            AgentMessage::User {
                content: UserContent::Text(s),
                ..
            } if call == 1 && s == "洛皮" => ("lookup", json!({})),
            AgentMessage::ToolResult {
                tool_name,
                is_error: false,
                content,
                ..
            } if call == 2 && tool_name == "lookup" => {
                let e: Value = serde_json::from_str(&content.plain_text()).unwrap();
                assert_eq!(e["to"], "Loppi");
                ("propose", json!({"id":e["id"]}))
            }
            _ => panic!("unexpected step {call}"),
        };
        let message = AgentMessage::Assistant {
            content: AssistantContent {
                blocks: vec![AssistantBlock::ToolCall(ToolCall {
                    id: format!("tool-{call}"),
                    name: name.into(),
                    arguments: args,
                })],
            },
            stop_reason: StopReason::ToolUse,
            error_message: None,
            timestamp: None,
            usage: None,
        };
        Box::pin(stream::iter([StreamEvent::Done { message }]))
    }
}
struct Action(&'static str);
#[async_trait]
impl AgentTool for Action {
    fn name(&self) -> &str {
        self.0
    }
    fn description(&self) -> &str {
        self.0
    }
    fn parameters_schema(&self) -> Value {
        if self.0 == "lookup" {
            json!({"type":"object","properties":{},"additionalProperties":false})
        } else {
            json!({"type":"object","properties":{"id":{"type":"integer"}},"required":["id"],"additionalProperties":false})
        }
    }
    async fn execute(
        &self,
        _: &str,
        args: Value,
        _: CancellationToken,
        _: ToolUpdateSink,
    ) -> Result<ToolResult, ToolError> {
        if self.0 == "lookup" {
            assert_eq!(args, json!({}));
            return Ok(ToolResult::text(
                json!({"from":"洛皮","to":"Loppi","id":7,"source":"other_event_user_edit"})
                    .to_string(),
            ));
        }
        assert_eq!(args, json!({"id":7}));
        let mut result = ToolResult::text("pending");
        result.terminate = true;
        Ok(result)
    }
}
#[tokio::main(flavor = "current_thread")]
async fn main() {
    let empty = std::env::args().any(|x| x == "--empty");
    let replay = Arc::new(Replay {
        empty,
        ..Replay::default()
    });
    let tools = ToolRegistry::new()
        .with(Arc::new(Action("lookup")))
        .with(Arc::new(Action("propose")));
    let config = AgentBuilder::new()
        .stream(replay.clone())
        .tools(tools)
        .build()
        .unwrap();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(6),
        run(
            vec![AgentMessage::User {
                content: UserContent::Text("洛皮".into()),
                timestamp: None,
            }],
            AgentContext::new("Fixture"),
            &config,
            CancellationToken::new(),
        ),
    )
    .await
    .unwrap();
    let count = replay.calls.load(SeqCst);
    if empty {
        assert!(matches!(result, Err(LoopError::Aborted)));
        assert_eq!(count, 3);
        println!("empty response: attempted {count} provider calls, mock host cancelled");
    } else {
        let msgs = result.unwrap().messages;
        let tools: Vec<_> = msgs
            .iter()
            .filter_map(|m| {
                if let AgentMessage::ToolResult {
                    tool_name,
                    is_error: false,
                    ..
                } = m
                {
                    Some(tool_name.as_str())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(tools, ["lookup", "propose"]);
        assert_eq!(count, 2);
        assert!(
            matches!(msgs.last(),Some(AgentMessage::ToolResult{content,..}) if content.plain_text()=="pending")
        );
        println!("clark-agent calls={count} tools={tools:?} status=pending");
    }
}
