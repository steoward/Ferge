const guardedAgents = new Set(["build", "explore", "general"]);
const routingError = "تعذّر توجيه استدعاء الأداة بعد إعادة المحاولة.";
const routingInstruction = [
  "Use the native subagent tool for delegated prompts and the native shell tool for commands.",
  "Assistant text is for the user. Do not serialize tool calls or their arguments into assistant text.",
  "Independently scoped ready tasks can be dispatched in parallel. Count live child sessions,",
  "refill available slots as work completes, and report only launches acknowledged by the tool.",
].join(" ");
const correction = [
  "The preceding response attempted to dispatch in assistant text.",
  "Continue with actual native tools when they are available and check existing child sessions before launching more.",
  "If tools are unavailable, answer in plain text using the evidence already supplied.",
].join(" ");
const completeReasons = new Set(["stop", "end", "tool_calls", "function_call", "length"]);
const doneFrame = /^data:\s*\[DONE\]$/;

const callStart = /<\/?(?:subagent|agent|prompt|parameter|model|tool_call|function_calls|invoke|shell|command)(?=[\s/>])|<\|tool_(?:call(?:s_section)?_(?:start|begin|end)|sep)\|>|\{\s*"(?:tool_calls?|function_calls?|invoke)"\s*:|\{\s*"(?:name|tool)"\s*:\s*"(?:subagent|shell)"\s*[,}]/i;
// A tail is held back only while it can still grow into one of those call
// starts: a partial element/delimiter name, a bare `{` (optionally followed by
// whitespace), or `{` + a quoted key fragment. The quoted-key branch is capped
// because it must stay bounded, but a `{` alone is held until real content
// decides it, so `{` + whitespace + `"tool_calls"` split across frames is still
// caught instead of being released early.
const partialCall = /(?:<\/?[a-z_]{0,20}|<\|[a-z_]{0,36}\|?|\{\s*|\{\s*"[^{}\r\n]{0,100})$/i;

function replaceEventData(frame, transform) {
  const lines = frame.split(/\r?\n/);
  const data = lines
    .filter((line) => line.startsWith("data:"))
    .map((line) => line.slice(5).replace(/^ /, ""))
    .join("\n");
  if (!data || data === "[DONE]") return frame;

  let event;
  try {
    event = JSON.parse(data);
  } catch {
    return frame;
  }
  if (!transform(event)) return frame;
  const firstDataLine = lines.findIndex((line) => line.startsWith("data:"));
  lines[firstDataLine] = `data: ${JSON.stringify(event)}`;
  return lines
    .filter((line, index) => index === firstDataLine || !line.startsWith("data:"))
    .join("\n");
}

export function guardChatStream(body, { correcting, onBlocked }) {
  let buffer = "";
  let reported = false;
  const choices = new Map();

  // The `[DONE]` sentinel ends the stream for a compliant client, so text that
  // is still held back has to be replayed before it rather than after it.
  function takeHeldText() {
    let frames = "";
    for (const [index, state] of choices) {
      if (!state.tail) continue;
      frames += `data: ${JSON.stringify({
        choices: [{ index, delta: { content: state.tail } }],
      })}\n\n`;
      state.tail = "";
    }
    choices.clear();
    return frames;
  }

  function guardEvent(frame) {
    return replaceEventData(frame, (event) => {
      let changed = false;
      for (const choice of event?.choices ?? []) {
        const index = choice.index ?? 0;
        const state = choices.get(index) ?? { tail: "", blocked: false };
        const delta = choice.delta ?? {};
        const content = typeof delta.content === "string" ? delta.content : "";

        let visible = "";
        if (!state.blocked) {
          visible = state.tail + content;
          state.tail = "";
          const call = callStart.exec(visible);
          if (call) {
            visible = visible.slice(0, call.index);
            state.blocked = true;
          } else if (!choice.finish_reason) {
            const partial = partialCall.exec(visible);
            if (partial) {
              state.tail = partial[0];
              visible = visible.slice(0, partial.index);
            }
          }
        }

        if (state.blocked && completeReasons.has(choice.finish_reason)) {
          if (correcting) {
            visible += `\n\n${routingError}`;
          } else if (!reported) {
            reported = true;
            onBlocked();
          }
        }

        if (visible !== content) {
          choice.delta = { ...delta, content: visible };
          changed = true;
        }
        if (choice.finish_reason) {
          choices.delete(index);
        } else {
          choices.set(index, state);
        }
      }
      return changed;
    });
  }

  return body.pipeThrough(new TextDecoderStream()).pipeThrough(new TransformStream({
    transform(chunk, controller) {
      buffer += chunk;
      let boundary = /\r?\n\r?\n/.exec(buffer);
      while (boundary) {
        const frame = buffer.slice(0, boundary.index);
        const held = doneFrame.test(frame.trim()) ? takeHeldText() : "";
        controller.enqueue(held + guardEvent(frame) + boundary[0]);
        buffer = buffer.slice(boundary.index + boundary[0].length);
        boundary = /\r?\n\r?\n/.exec(buffer);
      }
    },
    flush(controller) {
      if (buffer) {
        controller.enqueue(guardEvent(buffer));
        buffer = "";
      }
      // An abnormally truncated stream sends neither a finish event nor the
      // `[DONE]` sentinel, so `guardEvent` cannot re-emit the text it held
      // back: forward each surviving tail as a final content delta instead of
      // losing the last fragment of the reply.
      controller.enqueue(takeHeldText());
    },
  })).pipeThrough(new TextEncoderStream());
}

export default {
  id: "ferge-routing",
  async setup(ctx) {
    const pending = new Set();
    const corrections = new Set();
    await ctx.session.hook("context", (event) => {
      if (event.agent === "build" && event.tools.subagent) {
        event.system.push({ type: "text", text: routingInstruction });
      }
      if (pending.delete(event.sessionID)) {
        corrections.add(event.sessionID);
        event.system.push({ type: "text", text: correction });
      }
    });

    await ctx.session.hook("http.response", (event) => {
      if (event.kind !== "primary" || !guardedAgents.has(event.agent)) return;

      const { sessionID, response } = event;
      if (
        !response.ok || !response.body ||
        !response.headers.get("content-type")?.includes("text/event-stream")
      ) return;
      // A relative or malformed request URL must not abort the hook: fall back
      // to the raw URL's path portion so the stream is still guarded.
      let pathname;
      try {
        pathname = new URL(event.request.url).pathname;
      } catch {
        pathname = String(event.request?.url ?? "").split(/[?#]/)[0];
      }
      if (!pathname.endsWith("/chat/completions")) return;

      // Only a guarded chat stream consumes the pending correction; another
      // primary response in between must not turn the retry into a fresh failure.
      const correcting = corrections.delete(sessionID);
      const headers = new Headers(response.headers);
      headers.delete("content-length");
      headers.delete("content-encoding");
      const body = guardChatStream(response.body, {
        correcting,
        onBlocked: () => pending.add(sessionID),
      });
      event.response = new Response(body, {
        headers,
        status: response.status,
        statusText: response.statusText,
      });
    });

    await ctx.session.hook("experimental.idle", async ({ sessionID }) => {
      if (!pending.delete(sessionID)) return;
      corrections.add(sessionID);
      try {
        await ctx.session.synthetic({
          sessionID,
          text: correction,
          metadata: { source: "ferge-routing" },
        });
      } catch (error) {
        corrections.delete(sessionID);
        throw error;
      }
    });

    await ctx.session.hook("prompt", ({ sessionID }) => {
      pending.delete(sessionID);
      corrections.delete(sessionID);
    });
  },
};
