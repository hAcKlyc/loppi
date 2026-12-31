// Exercises the published Grain loop, not a second implementation of the loop.
// The original demo's "propose" is an ordinary AgentTool with authorized edit #7.
use super::*;
use std::time::Duration;

#[derive(Clone, Copy)]
enum Reply {
    Text,
    Valid,
    Unknown,
    ExtraFlag,
    Mixed,
    Duplicate,
    Truncated,
    Refused,
    Cancel,
    Empty,
    Hang,
}

struct Fixture(Vec<Reply>, AtomicUsize);

#[async_trait]
impl LlmStream for Fixture {
    async fn stream(
        &self,
        _: &Model,
        ctx: &LlmContext,
        _: &StreamOptions,
        token: CancellationToken,
    ) -> Result<AssistantStream, StreamError> {
        use Reply::*;
        let i = self.1.fetch_add(1, SeqCst);
        let step = self.0[i]; // Any unexpected additional call fails the test.
        if i > 0 {
            assert!(matches!(ctx.messages.last(), Some(Message::ToolResult(_))));
        }
        let call = |slot, name: &str, arguments| {
            AssistantContent::ToolCall(ToolCall {
                id: format!("call-{i}-{slot}"),
                name: name.into(),
                arguments,
            })
        };
        let submit = || call(1, "propose", json!({"id":7}));
        let (reason, content) = match step {
            Text => (
                StopReason::Stop,
                vec![AssistantContent::Text(TextContent { text: "ok".into() })],
            ),
            Valid => (StopReason::ToolUse, vec![submit()]),
            Unknown => (
                StopReason::ToolUse,
                vec![call(1, "unregistered", json!({}))],
            ),
            ExtraFlag => (
                StopReason::ToolUse,
                vec![call(1, "propose", json!({"id":7,"stop":true}))],
            ),
            Mixed => (
                StopReason::ToolUse,
                vec![submit(), call(2, "lookup", json!({}))],
            ),
            Duplicate => (
                StopReason::ToolUse,
                vec![submit(), call(2, "propose", json!({"id":7}))],
            ),
            Truncated => (StopReason::Length, vec![submit()]),
            Refused => (StopReason::Refused, vec![submit()]),
            Cancel => {
                token.cancel();
                (StopReason::Aborted, vec![submit()])
            }
            Empty => return Ok(futures::stream::empty().boxed()),
            Hang => return Ok(futures::stream::pending().boxed()),
        };
        let result = AssistantMessage {
            content,
            stop_reason: reason,
            api: "mock".into(),
            provider: "offline".into(),
            model: "fixture".into(),
            usage: Usage::default(),
            error_message: None,
            timestamp: 0,
        };
        let event = if matches!(step, Cancel) {
            AssistantMessageEvent::Error {
                error: "cancelled".into(),
                result,
            }
        } else {
            AssistantMessageEvent::Done { result }
        };
        Ok(futures::stream::iter([event]).boxed())
    }
}

async fn exercise(plan: &[Reply], single: bool) -> Vec<AgentMessage> {
    let mut cfg = config();
    if single {
        // One simple product policy, independent of tool name. Grain provides the hook.
        cfg.before_tool_call = Some(Arc::new(|ctx, _| {
            Box::pin(async move {
                let msg = ctx.assistant_message;
                let count = msg
                    .content
                    .iter()
                    .filter(|b| matches!(b, AssistantContent::ToolCall(_)))
                    .count();
                (msg.stop_reason != StopReason::ToolUse || count != 1).then(|| {
                    BeforeToolCallResult {
                        block: true,
                        reason: Some("expected one complete call".into()),
                    }
                })
            })
        }));
    }
    // A two-turn test budget. Real send authorization remains with Loppi.
    cfg.should_stop_after_turn = Some(Arc::new(|ctx| {
        Box::pin(async move {
            ctx.new_messages
                .iter()
                .filter(|m| m.as_assistant().is_some())
                .count()
                >= 2
        })
    }));
    let provider = Arc::new(Fixture(plan.to_vec(), AtomicUsize::new(0)));
    let ended = Arc::new(AtomicUsize::new(0));
    let counter = ended.clone();
    let messages = run_agent_loop(
        vec![AgentMessage::user(UserMessage {
            content: vec![UserContent::text("洛皮")],
            timestamp: 0,
        })],
        context(vec![]),
        cfg,
        Arc::new(move |e| {
            if matches!(e, AgentEvent::AgentEnd { .. }) {
                counter.fetch_add(1, SeqCst);
            }
            Box::pin(async {})
        }),
        CancellationToken::new(),
        provider.clone(),
    )
    .await
    .unwrap();
    assert_eq!(ended.load(SeqCst), 1);
    assert_eq!(provider.1.load(SeqCst), plan.len());
    messages
}
fn tools(messages: &[AgentMessage]) -> Vec<(&str, bool)> {
    messages
        .iter()
        .filter_map(|m| match m {
            AgentMessage::Standard(Message::ToolResult(r)) => {
                Some((r.tool_name.as_str(), r.is_error))
            }
            _ => None,
        })
        .collect()
}

use Reply::*;
#[tokio::test]
async fn ordinary_tool_can_finish_without_another_model_response() {
    assert_eq!(tools(&exercise(&[Valid], true).await), [("propose", false)]);
}
#[tokio::test]
async fn natural_text_stop_is_not_a_submission() {
    let result = exercise(&[Text], true).await;
    assert!(tools(&result).is_empty());
    assert_eq!(
        result.last().unwrap().as_assistant().unwrap().stop_reason,
        StopReason::Stop
    );
}
#[tokio::test]
async fn bad_argument_then_correction() {
    assert_eq!(
        tools(&exercise(&[ExtraFlag, Valid], true).await),
        [("propose", true), ("propose", false)]
    );
}
#[tokio::test]
async fn repeated_unknown_tools_exhaust_test_budget() {
    assert_eq!(
        tools(&exercise(&[Unknown, Unknown], true).await),
        [("unregistered", true); 2]
    );
}
#[tokio::test]
async fn native_mixed_batch_continues_despite_first_termination_vote() {
    let result = exercise(&[Mixed, Text], false).await;
    assert_eq!(tools(&result), [("propose", false), ("lookup", false)]);
}
#[tokio::test]
async fn sequential_alone_does_not_prevent_duplicates() {
    assert_eq!(
        tools(&exercise(&[Duplicate], false).await),
        [("propose", false); 2]
    );
}
#[tokio::test]
async fn hook_rejects_multi_call_batches_before_execution() {
    for case in [Duplicate, Mixed] {
        let r = exercise(&[case, Text], true).await;
        assert_eq!(tools(&r).len(), 2);
        assert!(tools(&r).iter().all(|(_, err)| *err));
    }
}
#[tokio::test]
async fn truncated_and_refused_calls_cannot_submit_with_hook() {
    for case in [Truncated, Refused] {
        let r = exercise(&[case, Text], true).await;
        assert_eq!(tools(&r), [("propose", true)]);
    }
}
#[tokio::test]
async fn abort_and_broken_stream_also_emit_end() {
    for (case, reason) in [(Cancel, StopReason::Aborted), (Empty, StopReason::Error)] {
        let r = exercise(&[case], true).await;
        assert!(tools(&r).is_empty());
        assert_eq!(
            r.last().unwrap().as_assistant().unwrap().stop_reason,
            reason
        );
    }
}
#[tokio::test]
async fn host_deadline_bounds_a_hung_stream() {
    assert!(
        tokio::time::timeout(Duration::from_millis(30), exercise(&[Hang], true))
            .await
            .is_err()
    );
}
