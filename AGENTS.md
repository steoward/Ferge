# Ferge (OpenWorldEngine) - agent rules

## Tool-call discipline (mandatory)

- Never write a tool call as text. Do not emit XML/JSON tool-call markup such as
  `<subagent>`, `<agent>`, `<prompt>`, `<parameter>`, `<model>`, `<tool_call>`,
  `<function_calls>` or `<invoke>` inside a message. Text that looks like a call is
  never executed: the user sees it, no tool runs, and the turn ends idle.
- The only way to launch a subagent is the real `subagent` tool through the tool
  channel.
- Before ending a turn, re-read your outgoing message. If it contains tool-call
  markup or an agent prompt written as prose, delete it and re-issue it as a real
  tool call in the same turn. End the turn only after that.
- If a prompt was sent to the user instead of an agent, re-issue it immediately as
  a tool call; an apology alone is not a fix.
- Never claim agents were launched unless the same turn contains the matching
  number of real `subagent` tool calls.

## Swarm policy

- Routing contract: see `docs/agent-dispatch.md` (USER text / AGENT calls /
  COMMAND calls are never mixed; a call written as text is a failed turn).
- Keep the swarm full: **at least 15 concurrent subagents** (target 15-20) while
  independent work items exist, with non-overlapping file ownership. Never drop
  below 15.
- Do not end a turn with "I will continue..." while open work exists. Call tools,
  wait for background results, or start the next item instead.
