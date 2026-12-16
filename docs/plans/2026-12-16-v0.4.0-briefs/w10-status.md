# W10 — detailed `/status` and `praxis daemon status`, usage over time windows

User request (2026-12-16): `/status` and `praxis daemon status` should show detailed statistics: daemon start time, uptime, active time, memory and resource use, how many workspaces, how many active chats/sessions, how many running, etc.; and model consumption over windows 1h, 2h, 5h, 24h, 7d, 31d. The Feishu bridge will show the same (done separately, in praxis-feishu, after this lands — keep the RPC result self-describing for that).

Current state (verified):
- TUI `/status` is only an alias of `/doctor` (`src/tui/commands.rs:213`; `docs/cli-and-tui.md:203`).
- `daemon/status` returns `DaemonStatusResult { pid, version, build, build_match, sessions }` (`src/rpc/types.rs:72`; registered `src/rpc/server.rs:106`, rejects remote origins via `handlers::reject_remote`). Docs: `docs/design/daemon.md:39,53`, `docs/design/rpc.md`.
- History events have no timestamp column (`migrations/001.sql` events table) and the `model_usage` payload has no time (`docs/design/core.md` event table: purpose, input_tokens, cached_input_tokens, cache_creation_tokens, output_tokens, cost_usd, first_token_ms). Usage is queried with SQL over `kind='model_usage'` (`src/history.rs` ~1742, 1841, 2660).

Decided design:
1. Time on usage: add `at` (unix milliseconds) to every new `model_usage` payload (one place where it is written). No backfill: older events have no `at`; windowed totals only count events that have it, and an all-time total counts everything. Document this in the event table (`docs/design/core.md`).
2. `daemon/status` result gains (keep existing fields):
   - `started_at` (unix ms), `uptime_ms`, `busy_ms` (cumulative wall time sessions spent in turns since the daemon started — track it in the daemon, no persistence), `last_activity_at`.
   - Process resources via the `sysinfo` crate (confirm API via context7; enable only the features needed, macOS + Linux): resident memory, virtual memory, CPU usage percent, total CPU time if available, thread count if cheap; plus the same aggregate for child processes the daemon owns (live Python/Bash interpreters and background processes) and their count.
   - Counts: workspaces (distinct workspaces with sessions loaded in the daemon, and trusted projects), sessions loaded / running a turn / in `/auto` / waiting on a user decision or question, schedules pending, connected RPC clients/subscribers if the daemon tracks them cheaply.
   - `usage`: for windows `1h, 2h, 5h, 24h, 7d, 31d` and `all`, each with requests, input/cached/cache-creation/output tokens and cost (cost `null` when any counted event lacks it, as the meter does), computed by one SQL pass over `model_usage` across all sessions. Also per model (`provider/id`) for the 5h and 24h windows if cheap — skip if it complicates.
3. `daemon/status` with an `origin` (remote bridges such as Feishu): allow it with `read` permission instead of rejecting; with an origin, the session list and counts cover only the projects the origin is admitted to (same rule as `workspace/list`), and usage covers those projects' sessions. Update `docs/design/rpc.md`, `docs/design/bridge.md` permission table, and the JSON schema (`praxis daemon schema`).
4. `praxis daemon status`: human output with sections (process, activity, sessions, usage table by window); `--json` if the command already has a JSON flag convention elsewhere, else just the text.
5. TUI `/status`: its own command (no longer an alias of `/doctor`) showing the daemon status above plus the current session (model, effort, mode, context meter, session cost, goal/auto state) in the existing pager/popup style used by `/doctor` or `/usage`. Under `--remote` it shows the remote daemon's status. Update `docs/cli-and-tui.md` and the help text.

Reference only: jcode has `MODEL_USAGE.md`, `MEMORY_BUDGET.md` docs under `<refs>/jcode/docs/` — ideas only.

Verify with real runs: start a daemon with a temp state dir, run a couple of turns against the mock model, then `praxis daemon status` and the RPC result show non-zero uptime, memory, counts, and usage in the right windows (inject or craft `at` values to check window boundaries in a test). Show the TUI `/status` popup in the TUI test harness.
