---
name: praxis-interpreters
description: Read when a shell or python call behaves unexpectedly (state lost, timeout, truncated output, sandbox denial) or before using timeout_ms, reset or escalate.
---

# The shell and python tools

`shell(command)` runs Bash, `python(code)` runs Python 3 (ordinary synchronous code or top-level `await`). Each interpreter is one persistent process per session: variables, functions, imports and the working directory survive between calls. The two share the workspace files but not memory. Spawned agents and model-created forks release both interpreters when their queue drains. After waking from idle they start fresh.

## Diagnose from the result

| Signal | Next action |
| --- | --- |
| Output was truncated | Retrieve only the missing lines using `outputId`. Truncation alone says nothing about success |
| `exitCode` is nonzero | Inspect the first relevant error, arguments and working directory. A pipeline can report the last stage's status |
| Timed out or interrupted | Determine whether the effect already happened. Recover a running job by its ID before trying another launch |
| Python variable or shell function disappeared | Check `stateReset`, interpreter choice and whether this was an escalated call. Restore only required definitions |
| Permission error | Distinguish a path or ownership error from sandbox policy. Use a permitted host operation for its intended purpose or the configured approval path |

For a multi-stage Bash command whose first stage determines success, scope `pipefail` to a subshell, for example `(set -o pipefail; build_command 2>&1 | tail -40)`. Avoid changing persistent options for later calls. Avoid printing full environments or process arguments containing secrets.

## Tool arguments and lifetime

Arguments, all optional besides the program text:

- `timeout_ms`: limit for this call. If the user also configured a limit, the shorter wins. Shell uses `timeouts.shell_ms` when omitted (default unlimited). Zero disables that default. Use `bash -n script.sh` when the open question is shell syntax.
- `reset`: true restarts that interpreter before running.
- `escalate` with `justification`: see below.

Result of a finished call: `exitCode`, `cwd`, `output` (stdout then stderr), `outputId`, `truncated`, `stateReset`. A timed-out call returns `timedOut`, `elapsedMs`, `outputId` (the output so far is readable) and the interpreter is restarted. A cancelled turn returns `error`.

- `stateReset: true` means that interpreter was restarted since the last call (Bash `exit` or `set -e` failure, timeout, sandbox policy change, `reset`): variables, functions and the working directory are gone. Redefine what you need.
- A Python exception keeps the variables defined so far.
- Long output is cut to the configured size and `truncated` is true. The complete text stays stored under `outputId`: `await praxis.output.lines(id, contains="error", limit=50)` or `praxis host output lines ID --contains error`. Python returns 500 lines by default. Continue at `page.nextOffset` or pass `limit=None` for all lines.
- Programs run in a sandbox when one is configured (the note at the end of the system prompt says which paths are writable and whether the network is open). `praxis` calls and `praxis.web.fetch` still work inside it.
- For work outside the sandbox, use `escalate: true` and a one-line `justification`. Auto runs it immediately in a fresh process starting in the workspace. Low permissions can ask once or remember the exact command in this session. Full access already runs directly. Explicit `approval = "never"` disables escalation.
- `python` runs the configured or system `python3` (standard library + `praxis`, no managed venv); for third-party libraries, run the project's `.venv/bin/python` or `uv run --with <pkg> ...` as a subprocess within the current policy. Escalate only for a necessary permitted operation.
- Background processes (`praxis.process.start`, `praxis host process start`) belong to the turn and are stopped when it ends.
