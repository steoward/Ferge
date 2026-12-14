import assert from "node:assert/strict";
import test from "node:test";

import plugin, { guardChatStream } from "../plugins/ferge-routing/index.js";

function event(delta, finish_reason = null) {
  return `data: ${JSON.stringify({ choices: [{ index: 0, delta, finish_reason }] })}\r\n\r\n`;
}

async function replayRaw(frames, correcting = false) {
  const bytes = new TextEncoder().encode(frames.join("") + "data: [DONE]\r\n\r\n");
  const input = new ReadableStream({
    start(controller) {
      for (let offset = 0; offset < bytes.length; offset += 3) {
        controller.enqueue(bytes.subarray(offset, offset + 3));
      }
      controller.close();
    },
  });
  let blocked = 0;
  const output = await new Response(guardChatStream(input, {
    correcting,
    onBlocked: () => { blocked += 1; },
  })).text();
  assert.ok(output.endsWith("data: [DONE]\r\n\r\n"));
  return { output, blocked };
}

async function replay(frames, correcting = false) {
  const { output, blocked } = await replayRaw(frames, correcting);
  const choices = [...output.matchAll(/^data: (\{.*\})$/gm)]
    .flatMap((match) => JSON.parse(match[1]).choices ?? []);
  return {
    content: choices.map((choice) => choice.delta.content ?? "").join(""),
    calls: choices.flatMap((choice) => choice.delta.tool_calls ?? []),
    blocked,
  };
}

test("suppresses a split dispatch while preserving the Arabic status", async () => {
  const output = await replay([
    event({ content: "بدأ الفحص.\n<su" }),
    event({ content: "bagent>agent-only instructions" }),
    event({ content: "</subagent>" }),
    event({}, "stop"),
  ]);
  assert.deepEqual(output, { content: "بدأ الفحص.\n", calls: [], blocked: 1 });
});

test("suppresses model-native tool delimiters split over response frames", async () => {
  const output = await replay([
    event({ content: "<" }),
    event({ content: "|tool_call_" }),
    event({ content: "start|>[read(example)]<|tool_call_end|>" }),
    event({}, "stop"),
  ]);
  assert.deepEqual(output, { content: "", calls: [], blocked: 1 });
});

test("preserves native tool call deltas while flagging a misplaced call in the same reply", async () => {
  const call = { index: 0, id: "call_1", type: "function", function: { name: "shell" } };
  const output = await replay([
    event({ content: "<shell>discard this</shell>" }),
    event({ tool_calls: [call] }),
    event({}, "tool_calls"),
  ]);
  assert.deepEqual(output, { content: "", calls: [call], blocked: 1 });
});

test("reports a second failure without forwarding JSON or scheduling another try", async () => {
  const output = await replay([
    event({ content: '{"name": "sub' }),
    event({ content: 'agent", "arguments": {}}' }),
    event({}, "stop"),
  ], true);
  assert.match(output.content, /تعذّر توجيه استدعاء الأداة/);
  assert.doesNotMatch(output.content, /arguments|subagent/);
  assert.equal(output.blocked, 0);
});

test("preserves ordinary text across frame and tag-like boundaries", async () => {
  const output = await replay([
    event({ content: "a <" }),
    event({ content: " b and {value}" }),
    event({ content: " and unfinished Markdown `<frag" }),
    event({}, "stop"),
  ]);
  assert.deepEqual(output, {
    content: "a < b and {value} and unfinished Markdown `<frag",
    calls: [],
    blocked: 0,
  });
});

async function setupPlugin() {
  const hooks = new Map();
  const continuations = [];
  await plugin.setup({
    session: {
      hook: async (name, callback) => hooks.set(name, callback),
      synthetic: async (message) => continuations.push(message),
    },
  });
  return { hooks, continuations };
}

function blockedResponse() {
  return new Response(
    'data: {"choices":[{"delta":{"content":"<subagent>private"},"finish_reason":"end"}]}\n\n',
    { headers: { "content-type": "text/event-stream" } },
  );
}

function responseEvent(sessionID, response, agent = "build") {
  return {
    agent,
    kind: "primary",
    sessionID,
    request: new Request("https://example.invalid/inference/openai/v1/chat/completions"),
    response,
  };
}

test("keeps a pending correction across an unrelated primary response", async () => {
  const { hooks, continuations } = await setupPlugin();
  const sessionID = "ses_correction";
  const run = async (response) => {
    const event = responseEvent(sessionID, response);
    hooks.get("http.response")(event);
    return event.response.text();
  };
  await run(blockedResponse());
  await hooks.get("experimental.idle")({ sessionID });
  assert.equal(continuations.length, 1);
  // Not a guarded chat stream: it must not consume the correction.
  await run(new Response("{}", { headers: { "content-type": "application/json" } }));
  assert.match(await run(blockedResponse()), /تعذّر توجيه استدعاء الأداة/);
  await hooks.get("experimental.idle")({ sessionID });
  assert.equal(continuations.length, 1);
});

test("a new user prompt cancels a pending correction", async () => {
  const { hooks, continuations } = await setupPlugin();
  const sessionID = "ses_prompt";
  const event = responseEvent(sessionID, blockedResponse());
  hooks.get("http.response")(event);
  await event.response.text();
  await hooks.get("prompt")({ sessionID });
  await hooks.get("experimental.idle")({ sessionID });
  assert.equal(continuations.length, 0);
});

test("injects the routing instruction only for the build agent", async () => {
  const { hooks } = await setupPlugin();
  const context = (agent) => {
    const event = { agent, sessionID: "ses_context", tools: { subagent: {} }, system: [] };
    hooks.get("context")(event);
    return event.system;
  };
  assert.equal(context("build").length, 1);
  assert.equal(context("explore").length, 0);
  assert.equal(context("general").length, 0);
});

test("an empty dispatch triggers just one native session continuation", async () => {
  const hooks = new Map();
  const continuations = [];
  await plugin.setup({
    session: {
      hook: async (name, callback) => hooks.set(name, callback),
      synthetic: async (message) => continuations.push(message),
    },
  });
  const sessionID = "ses_test";
  const run = async (model) => {
    const event = {
      agent: "build",
      kind: "primary",
      sessionID,
      model,
      request: new Request("https://example.invalid/inference/openai/v1/chat/completions"),
      response: new Response(
        'data: {"choices":[{"delta":{"content":"<subagent>private"},"finish_reason":"end"}]}\n\n',
        { headers: { "content-type": "text/event-stream" } },
      ),
    };
    hooks.get("http.response")(event);
    return event.response.text();
  };
  const primary = { providerID: "opencode", id: "subq-savant-1.4-free", variant: "max" };
  assert.doesNotMatch(await run(primary), /private/);
  await hooks.get("experimental.idle")({ sessionID });
  assert.equal(continuations.length, 1);
  assert.equal(continuations[0].sessionID, sessionID);
  assert.match(await run(primary), /تعذّر توجيه استدعاء الأداة/);
  await hooks.get("experimental.idle")({ sessionID });
  assert.equal(continuations.length, 1);
});

// Regressions for the serialized-call matching gaps: a JSON call whose object
// closes without a trailing comma, and a lone brace released before the key
// that identifies it arrived.
test("blocks a serialized call whose JSON ends without a trailing comma", async () => {
  const output = await replay([
    event({ content: '{"name":"shell"}' }),
    event({}, "stop"),
  ]);
  assert.deepEqual(output, { content: "", calls: [], blocked: 1 });
});

test("keeps a lone brace held across whitespace until the JSON key arrives", async () => {
  const output = await replay([
    event({ content: `{${" ".repeat(101)}` }),
    event({ content: '"tool_calls": []}' }),
    event({}, "stop"),
  ]);
  assert.deepEqual(output, { content: "", calls: [], blocked: 1 });
});

test("still guards a chat stream whose request URL is relative", async () => {
  const { hooks } = await setupPlugin();
  const event = responseEvent("ses_relative", blockedResponse());
  event.request = { url: "/inference/openai/v1/chat/completions" };
  hooks.get("http.response")(event);
  assert.doesNotMatch(await event.response.text(), /private/);
});

test("replays held text before [DONE] when a stream ends without a finish event", async () => {
  const { output } = await replayRaw([event({ content: "text <frag" })]);
  assert.ok(
    output.indexOf("text <frag") < output.indexOf("[DONE]"),
    "the replayed tail must be emitted before [DONE]",
  );
  const output2 = await replay([event({ content: "text <frag" })]);
  assert.deepEqual(output2, { content: "text <frag", calls: [], blocked: 0 });
});
