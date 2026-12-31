use super::*;
use crate::events::recent::RecentEvents;

struct ReadRecentEvents(ToolDefinition, RecentEvents);

impl Scene<'_> {
    pub(crate) fn with_recent_events(mut self, recent: Option<RecentEvents>) -> Self {
        if let Some(events) = recent {
            let count = events.len();
            let tool = ToolDefinition {
                name: "read_recent_events".into(),
                label: "回看最近事件".into(),
                description: "按 context.recent_events 编号一次选读相关事件的摘要和首尾粗转片段，核实回指的对象。可补看 previous_events 尾段之前的原话。".into(),
                parameters: json!({
                    "type":"object","additionalProperties":false,"required":["numbers"],
                    "properties":{"numbers":{"type":"array","minItems":1,"maxItems":count,
                        "uniqueItems":true,"items":{"type":"integer","minimum":1,"maximum":count}}}
                }),
                execution_mode: None,
            };
            self.queries.push(Arc::new(ReadRecentEvents(tool, events)));
            self.max_turns = Some(2);
        }
        self
    }
}

#[async_trait]
impl AgentTool for ReadRecentEvents {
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
        let numbers = serde_json::from_value::<Vec<usize>>(args["numbers"].clone())
            .map_err(|_| AgentToolError::Validation("invalid event numbers".into()))?;
        if numbers.is_empty()
            || numbers.len() > self.1.len()
            || numbers
                .iter()
                .enumerate()
                .any(|(i, n)| numbers[..i].contains(n))
        {
            return Err(AgentToolError::Validation("invalid event selection".into()));
        }
        let result = self
            .1
            .read(&numbers)
            .map_err(|_| AgentToolError::msg("history unavailable"))?;
        Ok(AgentToolResult::text(&json!(result).to_string()))
    }
}
