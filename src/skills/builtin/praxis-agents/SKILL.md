---
name: praxis-agents
description: Read before starting child agents or forks, running work in parallel, messaging or waiting for other sessions, using groups, or giving a child its own git worktree.
---

# Child agents and other sessions

All calls are async Python (`praxis` module). A child is a full session with its own history, interpreters and undo snapshot; it shares the workspace unless you ask for a worktree.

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
agent = await praxis.spawn("inspect the tests", name="tests", model=None, effort=None,
                           profile=None, detach=False, notify="auto", worktree=False, group=None)
print(await agent.wait(timeout=None))      # the child's final reply; raises AgentFailed, Cancelled or TimeoutError
text = await praxis.delegate("summarize src/lib.rs", profile=None)    # spawn + wait in one call, returns the reply text
fork = await praxis.fork("try the other approach", name="alt")   # copies the committed context; needs the daemon
```

Pass `profile="<name>"` to spawn a named external ACP agent configured under `[agents.profiles.<name>]` in the user's `config.toml` (requires a running daemon; models cannot supply arbitrary shell commands or credentials). ACP child sessions use normal Praxis session IDs and nicknames and work with `agent.wait`, `agent.send`, `agent.events`, `watch`, and `handoff`.

Parallel fan-out and gather:

```python
import asyncio
left, right = await asyncio.gather(praxis.spawn("inspect the tests"), praxis.spawn("inspect the build"))
print(await left.wait(), await right.wait())
done = await praxis.wait([left, right], any=False, timeout=600)   # Agents that finished; any=True returns on the first
```

Only the main agent can spawn or fork. Spawned agents and model-created forks must return follow-up work to the main agent.

Wait inside the same program that needs the answer: a coroutine unfinished at the end of a program does not continue. A child that is not detached is cancelled when the parent's turn ends; work that must outlive the parent's turn needs `detach=True`. Users can set `[agents].max_running`, `max_wake_depth` and `max_unattended_wakes` (unlimited by default); `spawn` is refused when a limit is reached (`LimitExceeded` or an error naming the limit).

`worktree=True` gives the child its own git worktree and branch (`praxis/<name>`) from the current `HEAD`, so parallel children do not overwrite each other. Uncommitted changes are not carried over. The completion note names the branch and commit count; merging is up to you or the user.

## Read another agent's work

Use the same methods on a spawned Agent, a Session from `praxis.sessions()`, a group member addressed by session ID, or `praxis.parent` inside a child. Start small and expand only the relevant turn.

```python
peer = praxis.session("blueberry-vole")
state = await peer.inspect()                  # current phase, command and partial text
print(await peer.summary())                   # status, completed call count, seq and final answer
print(await peer.summary("folded"))           # one line per tool, with exit status
print(await peer.summary("light"))            # commands, durations, errors and output previews
print(await peer.summary("full", turn_id=state.turn_id))  # stored events and raw tool payloads
calls = await peer.calls(limit=5)
if calls:
    print(await peer.summary("light", after=calls[-1].seq))
```

`after` excludes that seq. The default turn is the active or latest one. Counts cover the selected range. Use `history(turn_id=..., before=..., limit=20)` for a page instead of printing a whole long turn. Use `await peer.worktree()` for isolated worktree status and `await peer.diff(from_turn, to_turn=None, path=None)` for net snapshot diffs. For a group, iterate `await group.members()` and use `praxis.session(member["session_id"])` for each peer.

In daemon sessions, `spawn`, `Session.send` and `Group.send` default to `notify="auto"`. A successful agent wait or reading the final answer with summary/history consumes your automatic reminder for that turn, including one still in the queue. Checking status, reading only calls, waiting for group IDs, or timing out leaves it armed. An already started turn cannot be withdrawn. Failed turns and pending decisions still notify. Use `notify=True` to always queue the full reply, or `False` for silence. An explicit watch is independent.

## Structured handoff

Before finishing a delegated task, record the conclusion and actual checks once, for example `await praxis.submit_report("Fixed the parser", validation="12 tests passed", blockers=None, data=None)` (or `await praxis.report.submit(...)`). This writes a turn event without waking the sender. Leave unknown fields empty. The last submission in a turn wins. Return your final answer normally.

Read `report = await peer.report()` or pass `turn_id=`. Use `report.task`, `report.summary`, `report.validation`, `report.blockers`, `report.files` and `report.data` (optional structured `data` is also exposed on `agent.data` after `agent.wait()` or `praxis.wait()`). The final answer supplies a missing summary. File paths come from the workspace change event and can be None without a snapshot. Reading a completed report consumes the automatic reminder.

## Timeouts and background subagents

Do not use short fixed timeouts (such as 30s or 60s) when waiting on a subagent. Size `wait(timeout=...)` (seconds) and the outer `python`/`shell` call's `timeout_ms` (milliseconds) to the task's complexity, or omit them (`timeout=None`, no `timeout_ms`) when no artificial cap is needed:

- Quick lookup or single-file inspection: ~120–180s (or `None`).
- Multi-file investigation, editing, or test verification: ~300–600s (or `None`).
- Heavy, multi-minute work (large refactors, full builds/test suites, deep research): launch a **background subagent** with `detach=True, notify="auto"` instead of blocking synchronously in one tool call. An unread completion leaves a quiet summary in the parent inbox, and you can check progress anytime with `await agent.status()` or `agent.events()`.

Note the units: `wait(timeout=...)` and `ask(..., timeout=...)` take **seconds**, whereas tool `timeout_ms` and `praxis host agent wait --timeout` take **milliseconds**. An outer `timeout_ms` kill restarts the interpreter, and ending the turn cancels any child without `detach=True`.

## Messaging and other sessions

```python
print(await praxis.agents())                 # my children
agent = praxis.session("builder")            # any session by id, name or id prefix (6+ chars); also: await praxis.sessions()
st = await agent.status()                    # Status(session_id, status, name, turn_id, usage, progress); running | idle | failed | cancelled
await agent.send("also run clippy", how="queue")   # queue (next turn), steer (into the running turn), redirect (replace the running turn), inject (steer if busy, persist context if idle)
d = await agent.send_message("check logs", how="queue", turn_id=None)   # returns Delivery(session_id, seq, duplicate, state, turn_id, replaced_by); d.status()/wait()/cancel()
await agent.inbox.list()                     # also agent.inbox.edit(seq, text), move(seq, before=None), remove(seq) for your queued messages
answer = await agent.ask("which branch are you on?", timeout=120)   # waits for the reply; the question stays valid after TimeoutError
async for ev in agent.events(after=0): print(ev.seq, ev.kind, ev.text)
await agent.cancel()
# Stopping a job skips its owner's job_exited wake. Notify-only and other sessions' watches still fire.
await agent.watch(on=["turn_finished", "turn_failed"], wake=True, once=True, inject=False)   # legacy pair-scoped watch (also decision_opened); unwatch() removes it
wid = await agent.watch(on=["job_exited", "agent_report", "result_published"], source_id=None, prompt="check result", wake=True, once=True, inject=False)   # independent scoped watch; wake=False emits replayable session_notice (and inject=True queues context without waking); unwatch(wid) cancels only that watch without stopping jobs
await praxis.watches()                               # list all active watches of the current session
await agent.control("set_effort", effort="high")   # also set_model, fold, unfold, pin, unpin
await praxis.reply(question_id, "yes")             # answer a question another session asked me
```

Use `await praxis.submit_report(summary)` for routine results. A child’s `await praxis.parent.send(text)` and its default success summary are retained without queuing a parent turn. Use `notify=True` on spawn or reuse for an explicit completion wake. Reserve `how="steer"` for a change the parent needs during its active turn.

## Groups

```python
g = await praxis.group("release")            # create or get; members: spawn(..., group="release") or await g.add(agent)
await g.send("rebase on main", to="@idle")   # @all | @idle | @running
await g.wait(any=False, timeout=600)         # ids of members whose turn ended
print(await g.members()); await g.cancel()
```

Without the daemon (`exec --foreground`) only directly spawned children work; `redirect`, `watch`, `control`, `ask`, `reply` and groups are refused with `ValueError`.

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
