---
name: praxis-agents
description: Read before starting child agents or forks, running work in parallel, messaging or waiting for other sessions, using groups, or giving a child its own git worktree.
---

# Child agents and other sessions

All calls are async Python (`praxis` module). A child is a full session with its own history, interpreters and undo snapshot; it shares the workspace unless you ask for a worktree.

```python
agent = await praxis.spawn("inspect the tests", name="tests", model=None, effort=None,
                           detach=False, notify=True, worktree=False, group=None)
print(await agent.wait(timeout=None))      # the child's final reply; raises AgentFailed, Cancelled or TimeoutError
text = await praxis.delegate("summarize src/lib.rs")    # spawn + wait in one call, returns the reply text
fork = await praxis.fork("try the other approach", name="alt")   # copies the committed context; needs the daemon
```

Parallel fan-out and gather:

```python
import asyncio
left, right = await asyncio.gather(praxis.spawn("inspect the tests"), praxis.spawn("inspect the build"))
print(await left.wait(), await right.wait())
done = await praxis.wait([left, right], any=False, timeout=600)   # Agents that finished; any=True returns on the first
```

Wait inside the same program that needs the answer: a coroutine unfinished at the end of a program does not continue. With `notify=True` (default) a finished child's reply also arrives later as a queued message, so a program can end without waiting and the answer comes in a later turn, but only for a child that outlives the turn. A child that is not detached is cancelled when the parent's turn ends; work that must outlive the parent's turn needs `detach=True`. Children are limited by `[agents].max_running` (default 4) and `max_wake_depth` (default 3); `spawn` is refused when either limit is reached (`LimitExceeded` or an error naming the limit).

`worktree=True` gives the child its own git worktree and branch (`praxis/<name>`) from the current `HEAD`, so parallel children do not overwrite each other. Uncommitted changes are not carried over. The completion note names the branch and commit count; merging is up to you or the user.

## Timeouts and background subagents

Do not use short fixed timeouts (such as 30s or 60s) when waiting on a subagent. Size `wait(timeout=...)` (seconds) and the outer `python`/`shell` call's `timeout_ms` (milliseconds) to the task's complexity, or omit them (`timeout=None`, no `timeout_ms`) when no artificial cap is needed:

- Quick lookup or single-file inspection: ~120–180s (or `None`).
- Multi-file investigation, editing, or test verification: ~300–600s (or `None`).
- Heavy, multi-minute work (large refactors, full builds/test suites, deep research): launch a **background subagent** with `detach=True, notify=True` instead of blocking synchronously in one tool call. Its final reply is delivered back automatically when finished, and you can check progress anytime with `await agent.status()` or `agent.events()`.

Note the units: `wait(timeout=...)` and `ask(..., timeout=...)` take **seconds**, whereas tool `timeout_ms` and `praxis host agent wait --timeout` take **milliseconds**. An outer `timeout_ms` kill restarts the interpreter, and ending the turn cancels any child without `detach=True`.

## Messaging and other sessions

```python
print(await praxis.agents())                 # my children
agent = praxis.session("builder")            # any session by id, name or id prefix (6+ chars); also: await praxis.sessions()
st = await agent.status()                    # Status(session_id, status, name, turn_id, usage); running | idle | failed | cancelled
await agent.send("also run clippy", how="queue")   # queue (next turn), steer (into the running turn), redirect (replace the running turn)
answer = await agent.ask("which branch are you on?", timeout=120)   # waits for the reply; the question stays valid after TimeoutError
async for ev in agent.events(after=0): print(ev.seq, ev.kind, ev.text)
await agent.cancel()
await agent.watch(on=["turn_finished", "turn_failed"], wake=True, once=True)   # also decision_opened; unwatch() removes it
await agent.control("set_effort", effort="high")   # also set_model, fold, unfold, pin, unpin
await praxis.reply(question_id, "yes")             # answer a question another session asked me
```

A child talks to its owner through `praxis.parent` (`None` at the top level): `await praxis.parent.send("blocked on X", how="steer")`.

## Groups

```python
g = await praxis.group("release")            # create or get; members: spawn(..., group="release") or await g.add(agent)
await g.send("rebase on main", to="@idle")   # @all | @idle | @running
await g.wait(any=False, timeout=600)         # ids of members whose turn ended
print(await g.members()); await g.cancel()
```

Without the daemon (`exec --foreground`) only directly spawned children work; `redirect`, `watch`, `control`, `ask`, `reply` and groups are refused with `ValueError`.
