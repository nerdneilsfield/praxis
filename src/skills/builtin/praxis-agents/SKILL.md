---
name: praxis-agents
description: Coordinate agents, Bot dispatch, forks, worktrees, tracked messages, groups and completion callbacks. Ordinary local commands need no child agent.
---

# Child agents and other sessions

All calls are async Python (`praxis` module). A child is a full session with its own history, interpreters and undo snapshot; it shares the workspace unless you ask for a worktree.

## Pick an operation

Work directly for a local change with a single owner. Delegate when allowed and an independent investigation or disjoint work really helps. Give each child the objective, allowed files, constraints, evidence to return and what would count as done. Retain the integration decision in the parent. Avoid two writers in one file.

| Need | Choice |
| --- | --- |
| Follow up on the same issue | Reuse a suitable idle child with its existing context |
| Independent second look | Spawn with the exact scope and a read-only brief |
| Explore another branch of this conversation | Fork committed context. A fork alone does not isolate files |
| Edit overlapping paths in isolation | Use a worktree if allowed and committed HEAD is a valid starting point |
| Ask an existing Chat to do work | Use a tracked delivery. Assignment of a shared task alone does not run it |
| Wait for a command | Use `praxis-jobs` without spawning an agent |

## Reuse a child for related work

When working through the daemon, look for a child that already knows the code, experiment or failure. Keep its handle or recover it by ID from `await praxis.agents()` after a reset. Save model fork handles separately, since the list only includes spawned children. Check the workspace, worktree and requested model still fit. Use a fresh child for unrelated work, an independent review, or parallel tasks that need isolation.

```python
for child in await praxis.agents():
    print(child.id, child.name, child.snapshot)

child = await praxis.reuse("daemon-review", "Fix the race you found and rerun its test.")
print(await child.wait())
```

The snapshot includes status, workspace, model, a short last task excerpt, last activity and context hints. Token counts reflect the latest recorded input or compaction estimate and can be missing. Pass the child handle, ID or name. The daemon checks ownership and rejects busy, paused or archived sessions without queuing a message. Respect user stops. Use `send_message` for intentional queueing and `report(turn_id=delivery.turn_id)` to distinguish multiple turns.

Send the new objective, changed constraints and acceptance checks. Recheck changed files. History survives idle, but shell variables, Python objects and working directories reset. A stable prefix may help provider caching. Cache hits are not guaranteed.

Default `compact="auto"` follows the session threshold. `compact="never"` disables threshold compaction for this turn only. Explicit requests and context overflow recovery still apply. For noisy native sessions choose one of these operations:

```python
# Compact an idle child now and wait for its report. The latest turn stays intact.
print(await child.compact("Keep verified fixes and pending tests."))

# Or compact and continue in one turn, with no intervening dispatch.
child = await praxis.reuse(child, "Check the timeout path.", compact="always",
                           instructions="Keep the race analysis and failed experiments.")
print(await child.wait())
```

`praxis.context.compact()` targets the calling session. External ACP agents manage their own context. Manual compaction requires the session to advertise `/compact`. Supply instructions only when the command accepts input. A failed or unsupported compaction prevents the follow-up prompt. `never` does not disable automatic compaction inside an external agent.

## Start a new child

```python
agent = await praxis.spawn("Trace duplicate delivery in the queue reader. Read only. Return file locations and one failing sequence.", name="reader")
print(agent.id)
answer = await agent.wait()
print(answer)
```

For one blocking request `await praxis.delegate(prompt)` combines spawn and wait. Use `await praxis.fork(prompt, name="alt")` instead when the existing conversation matters and a daemon is present. Pick one dispatch per task.

Pass `profile="<name>"` to spawn a named external ACP agent configured under `[agents.profiles.<name>]` in the user's `config.toml` (requires a running daemon; models cannot supply arbitrary shell commands or credentials). ACP child sessions use normal Praxis session IDs and nicknames and work with `agent.wait`, `agent.send`, `agent.events`, `watch`, and `handoff`.

Parallel fan-out and gather:

```python
import asyncio
left, right = await asyncio.gather(praxis.spawn("inspect the tests"), praxis.spawn("inspect the build"))
print(await left.wait(), await right.wait())
```

Only the main agent can spawn or fork. Spawned agents and model-created forks must return follow-up work to the main agent.

Wait inside the same program that needs the answer: a coroutine unfinished at the end of a program does not continue. A child that is not detached is cancelled when the parent's turn ends; work that must outlive the parent's turn needs `detach=True`. Users can set `[agents].max_running`, `max_wake_depth` and `max_unattended_wakes` (unlimited by default); `spawn` is refused when a limit is reached (`LimitExceeded` or an error naming the limit).

`worktree=True` gives the child its own git worktree and branch (`praxis/<name>`) from the current `HEAD`, so parallel children do not overwrite each other. Uncommitted changes are not carried over. The completion note names the branch and commit count; merging is up to you or the user.

## Read another agent's work

Use the same methods on a spawned Agent, a Session from `praxis.sessions()`, a group member addressed by session ID, or `praxis.parent` inside a child. Start small and expand only the relevant turn.

```python
peer = praxis.session("blueberry-vole")
state = await peer.inspect()                  # current phase, command and partial text
print(await peer.recap())                    # daemon, preserves unread results
```

For a finished turn choose one level of `await peer.summary(detail, turn_id=turn)` as needed. Omit `detail` for the final answer, use `"folded"` for exit status, `"light"` for commands and previews or `"full"` for raw stored events. `await praxis.wait([left, right], any=True)` returns the agents that finished, with optional `.data`.

`after` excludes that seq. The default turn is the active or latest one. Counts cover the selected range. Use `history(turn_id=..., before=..., limit=20)` for a page instead of printing a whole long turn. Use `await peer.worktree()` for isolated worktree status and `await peer.diff(from_turn, to_turn=None, path=None)` for net snapshot diffs. For a group, iterate `await group.members()` and use `praxis.session(member["session_id"])` for each peer.

In daemon sessions, `spawn`, `Session.send` and `Group.send` default to `notify="auto"`. A successful agent wait or reading the final answer with summary/history consumes your automatic reminder for that turn, including one still in the queue. Checking status, reading only calls, waiting for group IDs, or timing out leaves it armed. An already started turn cannot be withdrawn. Failed turns and pending decisions still notify. Use `notify=True` to always queue the full reply, or `False` for silence. An explicit watch is independent.

## Structured handoff

Before finishing a delegated task, record the conclusion and actual checks once, for example `await praxis.submit_report("Fixed the parser", validation="12 tests passed", blockers=None, data=None)` (or `await praxis.report.submit(...)`). This writes a turn event without waking the sender. Leave unknown fields empty. The last submission in a turn wins. Return your final answer normally.

Read `report = await peer.report()` or pass `turn_id=`. Use `report.task`, `report.summary`, `report.validation`, `report.blockers`, `report.files` and `report.data` (optional structured `data` is also exposed on `agent.data` after `agent.wait()` or `praxis.wait()`). The final answer supplies a missing summary. File paths come from the workspace change event and can be None without a snapshot. Reading a completed report consumes the automatic reminder.

## Timeouts and background subagents

Use `await agent.wait()` when the parent needs the answer in this turn. If a time limit is necessary, Python `wait(timeout=...)` and `ask(..., timeout=...)` take seconds. Tool `timeout_ms` and `praxis host agent wait --timeout` take milliseconds. An outer timeout resets the interpreter. A wait timeout leaves the child running. Inspect the original handle before taking further action.

If the child must outlive the turn, use `detach=True`. Choose `notify=True` for a completion wake or `notify="auto"` to leave a successful result quietly in the inbox. Record the session ID. An attached child is cancelled at the end of the parent turn. To resume a detached investigation, match the original session and turn, read its report and investigate only gaps or conflicting evidence.

## Messaging and other sessions

Choose one delivery mode. `queue` starts a later turn. `steer` adjusts an active one. `redirect` replaces the active turn and should be used only when intended. `inject` steers if busy and stores context without waking if idle. For `steer` and `redirect` supply the observed `turn_id` to avoid changing a newer turn. A question to a peer uses `await peer.ask(question)`. A question to the user uses `await praxis.ask_user(questions)`.

```python
# Only after selecting the intended recipient and an authorized assignment.
peer = praxis.session(target_id)
delivery = await peer.send_message(task, how="queue", notify=True)
print(delivery.session_id, delivery.seq, delivery.state)
```

`await delivery.status()` refreshes the receipt. `await delivery.wait()` waits for delivery, not the result. When delivered, correlate `delivery.turn_id` with `await peer.report(turn_id=delivery.turn_id)` after completion. If queued, check the receipt before sending again. `await delivery.cancel()` retracts only a pending delivery. `await peer.cancel(turn_id=turn)` stops a specific active turn. To manage your own queued messages use `peer.inbox.list`, `edit`, `move` or `remove`.

## Bots, watches and groups

For Bot work, match the target against `await praxis.sessions()` by workspace and session ID. Check `is_bot`, `archived` and `await peer.recap()` before dispatch. Create a Chat with `await praxis.create_chat(workspace)` only if the task calls for one and no suitable session exists. Use `await praxis.workspaces()` for registered workspaces. Global Bots discover authorized remote targets through `await praxis.bot_delivery()`. Keep the grant, delivery ID and receipt together. Reuse the same delivery ID when resolving an uncertain send. Do not infer remote permission from local access.

If you need a future event that dispatch notifications do not cover, inspect `await praxis.watches()` first. `wid = await peer.watch(on=["result_published"], once=True, wake=True)` registers a one-shot wake. Set `source_id` for a specific source. `wake=False, inject=True` queues context without waking an idle session. `await peer.unwatch(wid)` removes only that subscription. Watches for turn events alone can replace a prior callback on that pair. Never install a second completion path by default.

`g = await praxis.group(name)` gets or creates a group. Use `spawn(..., group=name)` or `await g.add(agent)`. Read `await g.members()` before an intentional broadcast. `await g.send(prompt, to="@idle")` targets idle members. `await g.wait(any=True)` returns finished IDs. Match their reports to the assignment. Cancellation affects active work, so target only the intended recipients.

Without the daemon (`exec --foreground`), use directly spawned children and `send`. Tracked delivery, watches, groups, forks and reuse require the daemon.

## Inspect a visible Python Session or Agent

Use `state = await peer.inspect()` for status and `state.progress` for current work
(None when idle, last recorded phase locally). For completed tools use
`for c in await peer.calls(limit=5): print(c.tool, c.command, c.exit_code, c.duration_ms, c.output)`.
Filter before paging with `peer.calls(turn_id=state.turn_id, failed=True, limit=5)`.
`c.output` previews up to 512 characters. `c.truncated` flags omitted text.
If `c.outputId is None`, only the preview is available. Otherwise read
`(await c.output.tail(50)).lines` or search the archive with
`page = await c.output.search("error", limit=20)`. Until `page.eof`, use
`offset=page.nextOffset` with the same search. Use `await c.output.lines(offset=0, limit=20)`
for unfiltered pages. Reading calls or their output leaves automatic reminders armed.

Use `page = await peer.history(limit=20)`
for recent events. Both methods return ascending seq order (limit 1–100).
For a nonempty page, pass `before=page[0].seq` for older rows or
`after=page[-1].seq` for newer ones. Use `peer.events(after=seq)` to keep listening.

For ACP profiles, `spawn` and `delegate` accept `connect_timeout`, `commands_timeout`, `idle_timeout`, and `compact_timeout` in seconds. Omit to inherit settings. Zero disables that timer. Choose a longer idle interval for quiet jobs. `wait(timeout=...)` controls only the wait.
