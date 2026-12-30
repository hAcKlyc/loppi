import assert from "node:assert/strict";
import { agentLoop } from "@earendil-works/pi-agent-core";
import { createAssistantMessageEventStream } from "@earendil-works/pi-ai";

// Synthetic data only. No model provider or persistent store.
const current = { event: "demo-2", term: "洛皮" };
const correction = { event: "demo-1", source: "user_edit", from: "洛皮", to: "Loppi" };
const candidates = [];
const schema = (...keys) => ({
  type: "object", additionalProperties: false, required: keys,
  properties: Object.fromEntries(keys.map(k => [k, {type: "string"}])),
});
const result = (value, terminate = false) => ({
  content: [{type: "text", text: JSON.stringify(value)}], details: value, terminate,
});

const tools = [
  {
    name: "lookup", label: "查找用户校对", description: "只返回另一个事件中的用户校对证据。",
    parameters: schema("term"),
    async execute(_, {term}) {
      assert.equal(term, correction.from);
      assert.notEqual(current.event, correction.event);
      return result(correction);
    },
  },
  {
    name: "propose", label: "提议候选词", description: "以已有校对为依据提出候选，等待确认。",
    parameters: schema("from", "to", "evidence"),
    async execute(_, args) {
      assert.equal(args.from, current.term);
      assert.equal(args.to, correction.to);
      assert.equal(args.evidence, correction.event);
      candidates.push({...args, status: "pending"});
      return result({status: "pending"}, true);
    },
  },
];

let calls = 0;
function mockStream(model, context) {
  const last = context.messages.at(-1);
  assert.ok(++calls <= 2, "unexpected third model request");
  let tool;
  if (calls === 1) {
    assert.equal(last.role, "user");
    tool = {name: "lookup", arguments: {term: JSON.parse(last.content).term}};
  } else {
    assert.equal(last.role, "toolResult");
    assert.equal(last.toolCallId, "call-1");
    assert.equal(last.isError, false);
    const evidence = JSON.parse(last.content[0].text);
    assert.deepEqual(evidence, correction);
    tool = {name: "propose", arguments: {
      from: evidence.from, to: evidence.to, evidence: evidence.event,
    }};
  }
  const message = {
    role: "assistant", model: model.id, provider: model.provider, api: model.api,
    content: [{type: "toolCall", id: "call-" + calls, ...tool}],
    timestamp: Date.now(), stopReason: "toolUse",
    usage: {input: 0, output: 0, cacheRead: 0, cacheWrite: 0, totalTokens: 0,
      cost: {input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0}},
  };
  const stream = createAssistantMessageEventStream();
  stream.push({type: "done", reason: "toolUse", message});
  stream.end();
  return stream;
}

const stream = agentLoop(
  [{role: "user", content: JSON.stringify(current), timestamp: Date.now()}],
  {messages: [], tools},
  {model: {id: "synthetic", api: "mock", provider: "offline"}, convertToLlm: m => m, toolExecution: "sequential"},
  undefined, mockStream,
);
const executed = [];
let turns = 0, ended = false;
for await (const event of stream) {
  if (event.type === "turn_end") turns++;
  if (event.type === "tool_execution_end") {
    assert.equal(event.isError, false);
    executed.push(event.toolName);
  }
  if (event.type === "agent_end") ended = true;
}
assert.equal(ended, true);
assert.equal(turns, 2);
assert.equal(calls, 2);
assert.deepEqual(executed, ["lookup", "propose"]);
assert.deepEqual(candidates, [{from: "洛皮", to: "Loppi", evidence: "demo-1", status: "pending"}]);
console.log(JSON.stringify({turns, mockModelCalls: calls, tools: executed, candidates, ended}));
