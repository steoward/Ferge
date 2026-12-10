# Message routing contract (Ferge swarm)

Every assistant message in this project has exactly one of three shapes. Mixing
them is what produced the repeated "prompt sent to the user" failures: a tool
call written as text is never executed.

## 1. USER channel - free text

Use for: status, questions, summaries, decisions, blockers, merge reports.

Rules:
- Plain prose (Arabic is the working language of the user).
- Never contains call markup (`<subagent>`, `<agent>`, `<prompt>`,
  `<parameter>`, `<model>`, `<tool_call>`, `<function_calls>`, `<invoke>`,
  `<shell>`, `<command>`) or a JSON tool-call blob.
- Never contains an agent prompt, even quoted as an example.
- A claim that agents were launched is allowed only if the same turn contains
  the matching number of real `subagent` calls.

## 2. AGENT channel - real `subagent` tool calls only

Use for: dispatching work to a subagent.

Rules:
- The prompt is carried by the tool call itself, never by the message text.
- Each call is self-contained: working directory, owned files, forbidden
  actions, verification commands, and the final report format.
- One file = one owner at a time. Check the ownership map before dispatching.
- Batches are encouraged (the swarm target is 15-20 concurrent agents), but a
  call is only real if it goes through the tool channel.
- Track concurrency by distinct child sessions that are currently active. A
  tool receipt is not a live status, and resuming a child does not create
  another agent. Refill slots as children finish while independent work is
  ready, and honor a larger target when the user requests one.
- Diagnose a long-running child from its current execution and latest
  progress. The age of the session includes time it spent idle.

## 3. COMMAND channel - real `shell` / `execute` tool calls only

Use for: builds, tests, clippy, git inspection, file reads via tools.

Rules:
- Commands are never written in prose, not even as "run `cargo test`".
- Long-running commands go to the background and are awaited through their
  result, not polled.

## Pre-send check (mandatory, from AGENTS.md)

Before ending any turn, re-read the outgoing message:
1. Does it contain anything that looks like a tool call in text? If yes, stop:
   delete it and re-issue it as a real call in the same turn.
2. Does it claim agents were launched? Count the real `subagent` calls in the
   same turn; if the numbers differ, remove the claim or add the calls.
3. Does it end with a promise ("I will continue...") while open work exists?
   Replace it with a real call or a factual wait statement.

## OpenCode runtime

The project loads the `ferge-routing` server plugin from
`.opencode/plugins/ferge-routing/`. It guards primary, SSE
`/chat/completions` responses for the Build, Explore, and General agents:

- Misplaced tool-call markup is filtered out of assistant text, including
  markup split across stream frames: XML-style tags (`<subagent>`, `<agent>`,
  `<prompt>`, `<parameter>`, `<model>`, `<tool_call>`, `<function_calls>`,
  `<invoke>`, `<shell>`, `<command>`), JSON tool-call blobs, and model-native
  delimiters (`<|tool_call_start|>`-style). Text before the markup is kept; the
  rest of that choice's text is suppressed.
- Structured tool calls (`delta.tool_calls`) are never suppressed. They pass
  through unchanged even when misplaced text in the same reply is filtered.
- When a guarded reply was blocked and finishes with `stop`, `end`,
  `tool_calls`, `function_call`, or `length`, the plugin requests exactly one
  corrected attempt. A finish that carries a structured `tool_calls` alongside
  the misplaced text also triggers the correction.
- The corrected attempt is requested through the `experimental.idle` hook as a
  synthetic message. If the next request starts first, the correction is
  injected through the context hook instead.
- A new user prompt cancels a pending correction.
- If the corrected attempt still contains misplaced text, the plugin appends an
  Arabic error to the reply and does not request another attempt.
- The routing instruction (use the native `subagent`/`shell` tools, never
  serialize calls into text) is added to the system prompt only for the Build
  agent, and only when the subagent tool is available.

OpenCode wakes the parent as its native background jobs finish.
