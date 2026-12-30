---
name: praxis-jobs
description: Choose between a turn process, persistent job, completion wake, schedule and Auto. Resume monitoring, inspect logs, stop work or forward a preview port.
---

# Choose the lifetime first

| Request | Use | Completion evidence |
| --- | --- | --- |
| Run a short command | `shell` | Exit status and relevant output |
| Work on something else while it runs in this turn | `praxis.process.start` | `await proc.wait()` returns the exit code |
| Continue across turns and report back | `praxis.jobs.start(command, wake=True)` | `job.state`, `job.exit_code` and the requested outcome |
| Wake for a peer's report | `peer.watch` or `notify=True` on dispatch | The matching report or turn, see `praxis-agents` |
| Run a future or recurring prompt | `praxis.schedule.add` | A matching run in `schedule.runs` |
| Keep iterating on a goal under user-approved limits | `praxis.auto.start` | Goal result, limit, stop or explicit blocker |

A schedule wakes a model to process a prompt. A job runs a command. A successful submission to a remote queue only proves submission. Keep a monitor attached to the actual work if the user wants completion. Avoid duplicate wake paths.

## Start or resume a persistent job

Use native Python. When availability is uncertain, query `await praxis.capabilities("jobs")`. If the daemon is unavailable, a process cannot meet a requirement to survive the turn. Explain that limit and keep monitoring in this turn if appropriate.

```python
# command is the authorized command, running in the foreground of the job.
job = await praxis.jobs.start(command, wake=True)
print(job.id, job.state, job.wake)
```

Keep the ID with the task. A short job may already have finished. When asked for status or resuming after interruption, use the existing ID. If it was lost, match `await praxis.jobs.list()` by session, command, directory and start time. Never launch a second copy just because the interpreter restarted.

```python
job = await praxis.jobs.get(job_id)
print(job.state, job.exit_code, job.reason, job.wake_status)
print((await job.read(tail_bytes=4096)).text)
```

- `starting` or `running` means work is pending. If the next action depends on it now, `job = await job.wait()` returns a terminal Job. A wait timeout in seconds ends the wait only. If returning before completion, keep a requested follow-up attached and describe what is still running.
- On wake, match the ID and inspect the outcome. A nonzero exit, `failed`, `stopped` or `interrupted` needs a clear next action or a blocker. A stop request takes precedence over an earlier instruction to continue. `await job.stop()` stops the selected job and suppresses its normal completion wake.
- To recover a log segment use `await job.read(offset=offset, limit=4096)` and continue at `chunk.nextOffset`. `tail_bytes` cannot be combined with a nonzero offset. A log reaching EOF while running only means no more bytes yet.

## Keep work in this turn

A `Process` survives across tool calls in the same turn. Keep the handle. `asyncio.create_task` alone cannot keep host requests alive across calls. `proc.read()` returns a chunk whose exit field is `exitCode`. A Job uses `exit_code`.

```python
proc = await praxis.process.start(command)
# Work independently, then collect only what you need.
code = await proc.wait()
print(code, (await proc.read(limit=2048)).text)
```

For a server, wait for its ready signal instead of process exit. Reuse the user's requested server. When a preview is requested, `await praxis.ports.list()` shows existing forwards. For an authorized port use `fwd = await praxis.ports.forward(port, label="Preview")` and give the user `fwd.proxy_path`. A forward alone does not keep a turn-scoped server running. Close only your own temporary forward with `await fwd.close()` and stop your own server when finished. Avoid exposing private services.

## Scheduled and autonomous work

Inspect `await praxis.schedule.list()` before adding a schedule. Match the target, trigger and prompt. Check `await praxis.schedule.runs(schedule_id, limit=3)` when the user asks whether it ran. If timing matters, resolve the time zone and deadline. Supply exactly one of `at`, `every` or `cron`. A scheduled prompt must stand alone with the workspace, inputs, expected output, stopping condition and allowed side effects.

```python
# Only for a requested recurring check, after checking existing schedules.
sid = await praxis.schedule.add("Read the current build status and report changes only.", every="30m")
print(sid)
```

`await praxis.schedule.remove(sid)` cancels future invocations of that schedule. A running command has its own lifetime. For a one-off pause, `await praxis.sleep(seconds)` can wake early on a message. Check for new instructions before continuing.

For user-requested autonomous iteration, agree on the outcome and limits. `await praxis.auto.start(goal=goal, time=budget, overnight=True)` requests approval. Overnight mode can continue beyond one Todo batch. Use `interval="10m"` for a requested ten-minute minimum between automatic turn starts. A busy turn finishes first and missed intervals never stack. Waiting counts toward the time budget. Respect a decline, use the established goal and avoid a competing schedule. `await praxis.auto.stop()` ends autonomous continuation. Report remaining work when a limit is reached.
