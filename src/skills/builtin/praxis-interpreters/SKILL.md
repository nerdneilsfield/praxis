---
name: praxis-interpreters
description: Read when a shell or python call behaves unexpectedly (state lost, timeout, truncated output, sandbox denial) or before using timeout_ms, reset or escalate.
---

# The shell and python tools

`shell(command)` runs Bash, `python(code)` runs Python 3 (ordinary synchronous code or top-level `await`). Each interpreter is one persistent process per session: variables, functions, imports and the working directory survive between calls. The two share the workspace files but not memory. Spawned agents and model-created forks release both interpreters when their queue drains. After waking from idle they start fresh.

Arguments, all optional besides the program text:

- `timeout_ms`: limit for this call. If the user also configured a limit, the shorter wins. With neither, shell calls time out after 10 minutes and Python calls have no limit. Set a longer limit for slow builds. Use `bash -n script.sh` to check syntax without disabling execution in the persistent shell.
- `reset`: true restarts that interpreter before running.
- `escalate` with `justification`: see below.

Result of a finished call: `exitCode`, `cwd`, `output` (stdout then stderr), `outputId`, `truncated`, `stateReset`. A timed-out call returns `timedOut`, `elapsedMs`, `outputId` (the output so far is readable) and the interpreter is restarted. A cancelled turn returns `error`.

- `stateReset: true` means that interpreter was restarted since the last call (Bash `exit` or `set -e` failure, timeout, sandbox policy change, `reset`): variables, functions and the working directory are gone. Redefine what you need.
- A Python exception keeps the variables defined so far.
- Long output is cut to the configured size and `truncated` is true. The complete text stays stored under `outputId`: `await praxis.output.lines(id, contains="error", limit=50)` or `praxis host output lines ID --contains error`. Print only what you need instead.
- Programs run in a sandbox when one is configured (the note at the end of the system prompt says which paths are writable and whether the network is open). `praxis` calls and `praxis.web.fetch` still work inside it.
- To leave the sandbox (install dependencies, write outside the workspace), call again with `escalate: true` and a one-line `justification`. The user approves each program; it runs once in a fresh process that shares no variables, imports or working directory with the persistent interpreter. Denied: `{"error": "user denied escalation"}`; disabled: `{"error": "escalation disabled by approval = never"}`.
- `python` runs the configured or system `python3` (standard library + `praxis`, no managed venv); for third-party libraries, run the project's `.venv/bin/python` or `uv run --with <pkg> ...` as a subprocess (with `escalate: true` if the sandbox blocks network or cache access).
- Background processes (`praxis.process.start`, `praxis host process start`) belong to the turn and are stopped when it ends.
