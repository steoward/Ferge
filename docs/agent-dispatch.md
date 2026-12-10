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
