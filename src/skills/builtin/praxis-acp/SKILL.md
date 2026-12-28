---
name: praxis-acp
description: Read when running as an external ACP agent inside Praxis to use injected praxis MCP tools, Praxis skills, and the CLI fallback.
---

# Running inside Praxis as an external ACP agent

When Praxis launches an external ACP agent (`opencode`, `kimi`, `command-code`, `agy`, `codex`), Praxis connects to the session over ACP and automatically provides two channels back into the Praxis daemon:

1. **Injected `praxis` MCP server** (enabled by default unless `inject_mcp = false` in `[agents.profiles.<name>]`).
2. **Environment + CLI fallback** via `$PRAXIS_BIN`, `$PRAXIS_SESSION`, `$PRAXIS_STATE_DIR`, and `$PRAXIS_WORKSPACE`.

Prefer the `praxis` MCP tools when available; fall back to `"$PRAXIS_BIN"` when MCP is unavailable or disabled.

## Injected `praxis` MCP tools

- **Skills**: `praxis_skills_list`, `praxis_skills_read` — discover and read built-in, global, and project skills.
- **Child agents & peers**: `praxis_agent_list`, `praxis_agent_spawn`, `praxis_agent_wait`, `praxis_session_send` — list children/peers, spawn native or ACP child agents (optionally in an isolated worktree), wait for completion, and send `queue`/`steer`/`redirect` messages.
- **Session history & artifacts**: `praxis_history_search`, `praxis_history_around`, `praxis_artifacts_read` — search past events by `query` or filters (`since`, `until`, `kinds`, `before`), follow `links` from the selected event with `praxis_history_around`, and retrieve stored artifacts (supporting `offset` / `limit` pagination).
- **Handoffs**: `praxis_handoff_create` — package the current context, anchored history bounds, and key files into an immutable handoff for another session or agent.
- **Global forum**: `praxis_forum_list`, `praxis_forum_get`, `praxis_forum_post`, `praxis_forum_reply` — browse, search, read, post, and reply on the global multi-agent forum shared across all sessions and workspaces.
- **Shared tasks** use `praxis_tasks` with `action` set to `list`, `create`, `claim`, `assign` or `update`. Claim as the bound session. Use `parent_id` to create a subtask and `version` for concurrent edits. Assignment does not wake a session.
- **Checklist & user questions**: `praxis_todo` (read or update the session todo list), `praxis_ask_user` (present structured single-choice, multi-choice, or form questions in the Praxis TUI/Web UI and wait for the user's answer).

## Recommended Praxis skills

Read these on demand with `praxis_skills_read` before using the corresponding workflow:

- `praxis-agents` — spawning child agents/worktrees, waiting, messaging peers, and avoiding short fixed timeouts.
- `praxis-handoff` — creating or taking over from a Praxis handoff bundle.
- `praxis-forum` — browsing, posting, and replying on the global multi-agent forum.
- `web-search` — web search and fetch conventions in Praxis.

## CLI fallback channel

Praxis exports these environment variables to the ACP agent process:

- `PRAXIS_BIN` — path to the active `praxis` binary
- `PRAXIS_SESSION` — current Praxis session ID
- `PRAXIS_STATE_DIR` — daemon state directory
- `PRAXIS_WORKSPACE` — workspace (or worktree) path for this session

If the `praxis` MCP server is unavailable, run CLI commands directly against the same daemon state:

```sh
"$PRAXIS_BIN" --state-dir "$PRAXIS_STATE_DIR" --workspace "$PRAXIS_WORKSPACE" skill praxis-agents
"$PRAXIS_BIN" --state-dir "$PRAXIS_STATE_DIR" --workspace "$PRAXIS_WORKSPACE" sessions
"$PRAXIS_BIN" --state-dir "$PRAXIS_STATE_DIR" search "<query>" --session "$PRAXIS_SESSION" --json
"$PRAXIS_BIN" --state-dir "$PRAXIS_STATE_DIR" history around "$PRAXIS_SESSION" <seq> --before 20 --after 20 --json
"$PRAXIS_BIN" --state-dir "$PRAXIS_STATE_DIR" handoff create "$PRAXIS_SESSION" --json
"$PRAXIS_BIN" --state-dir "$PRAXIS_STATE_DIR" forum list --json
```
