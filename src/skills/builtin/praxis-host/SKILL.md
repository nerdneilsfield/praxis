---
name: praxis-host
description: Read before calling the host from Bash with `praxis host ...` (outputs, history, background processes, skills, MCP, child agents, context control, schedules, port forwarding, memory, web fetch/scrape/map/crawl/search).
---

# `praxis host` from Bash

Works in both interpreters and in programs they start (Bash children inherit the host channel; a Python subprocess needs `pass_fds=[99]`). Every command prints JSON. It only works inside a running program. In Python prefer the `praxis` module (`praxis-python`, `praxis-agents`).

```
praxis host capabilities
praxis host image-models
praxis host image-generate PROMPT [--model PROVIDER/ID] [--reference NUMBER] # billable, only on explicit request, one-based user attachment
praxis host output lines ID [--offset BYTES] [--contains TEXT] [--limit N | --all]  # default 500 lines
praxis host history read [--after SEQ] [--limit N]
praxis host history search [QUERY] [--session ID] [--project DIR] [--workspace DIR] [--exclude-bots] [--group NAME] [-k KIND] [-v EXCLUDE] [--since TIME] [--until TIME] [--sort recent|relevance] [--before CURSOR] [-n|--limit N]
# Use -k title, -k tool or -k output and contains:fragment for literal matches.
# Follow links from the returned window with the same session ID and the linked sequence.
praxis host history around SEQ [--session ID] [--before N] [--after N]
praxis host process start COMMAND | read ID [--offset BYTES] [--limit N] | stop ID
praxis host jobs start [--name NAME] [--wake] COMMAND | list [--session ID] [--state STATE] | get ID [--session ID] | read ID [--offset BYTES] [--limit N] [--tail-bytes N] | stop ID
praxis host skills [list | read NAME]
praxis host mcp list | tools SERVER | call SERVER TOOL [ARGS or - for stdin]
praxis host agent spawn [--name NAME] [--model ID] [--effort LEVEL] [--profile NAME] [--detach] [--worktree] [--group NAME] PROMPT
praxis host agent list | status ID | wait [--any] [--timeout MS] [ID...] | events ID [--after SEQ] | cancel ID [--turn ID]
praxis host agent send (ID|parent) TEXT --how queue|steer|redirect|inject [--turn ID]
praxis host session context | context-status | fold [--through SEQ] | unfold | compact [--instructions TEXT] | pin SEQ | unpin SEQ
praxis host handoff create [--through-seq SEQ] [--before N] [--after N] [--file PATH]... [--format prompt|bundle] [--note TEXT] | show ID [--session ID]   # optional in-turn supplement; recipients use standalone CLI without Python
praxis host schedule add (--at SPEC | --every DURATION | --cron EXPR) [--session ID] PROMPT | list | rm ID
praxis host web fetch [--raw] URL
praxis host web scrape [--format FMT]... [--full-page] [--include-tag TAG]... [--exclude-tag TAG]... [--max-length N] [--backend BACKEND] URL
praxis host web map [--search TEXT] [--limit N] [--include-path PATH]... [--exclude-path PATH]... [--backend BACKEND] URL
praxis host web crawl [URL] [--job-id ID] [--limit N] [--max-depth N] [--include-path PATH]... [--exclude-path PATH]... [--backend BACKEND]
praxis host web search [--limit N] [--backend BACKEND] QUERY
praxis host ports forward PORT [--label LABEL] | list | close ID
praxis host memory get ID
praxis host memory list [--scope project|global] [--kind KIND] [--query QUERY] [-n|--limit N]
praxis host memory search QUERY [--scope project|global] [--kind KIND] [-n|--limit N]
praxis host memory create TITLE CONTENT [--scope project|global] [--kind fact|preference|decision|episode] [--tag TAG]... [--importance 1..5] [--pinned] [--no-auto-inject]
praxis host memory update ID [--title TEXT] [--content TEXT] [--kind KIND] [--tag TAG]... [--importance 1..5] [--pinned BOOL] [--auto-inject BOOL]
praxis host memory delete ID
praxis host sleep SECONDS      # rest without using tokens, at most 12 h; a new message for this session ends it early (needs the daemon)
```

Examples:

```bash
praxis host output lines out-7 --contains "error" --limit 20     # read the rest of a truncated result
id=$(praxis host process start "npm run dev" | jq -r .taskId); praxis host process read "$id"
praxis host ports forward 5173 --label "vite dev"                # expose dev server via proxy_path in Praxis Web/Desktop
praxis host memory create "Build command" "Use cargo test --lib" --kind fact --tag build
praxis host memory search "cargo test" --scope project -n 5
praxis host mcp call files read_file '{"path":"a.txt"}'
id=$(praxis host agent spawn --name tests "run the tests and report failures" | jq -r .session_id); praxis host agent wait "$id"
```

Background processes belong to the turn and are stopped when it ends. `praxis host agent wait --timeout` takes **milliseconds** — size it to task complexity or omit it rather than using short caps; for long-running subagents pass `--detach` so they run in the background and report back when finished.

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

## Peer replies and reminders

Use `peer = praxis.session("name-or-id")` in Python. `await peer.summary()` returns the latest turn's status, call count, seq and final answer. Use `await peer.summary("folded")` for a tool list, `"light"` for commands and previews, or `"full"` for stored payloads. Scope any level with `turn_id=` and an exclusive `after=` seq. Spawned agents and `praxis.parent` have the same API.

The daemon retains unread child summaries and ordinary child-to-parent queue messages without waking the parent. Request an explicit callback with `notify=True` when the parent should resume. Successful `praxis host agent wait`, Python agent waits and reading the terminal answer through summary/history consume that reminder. A timeout or progress check preserves it. Python `spawn`, session and group `send` accept `notify="auto"` (default), `True` (always send full reply) or `False` (silent). See `praxis-agents` for background examples.

## Handoffs

`praxis host handoff create` and `praxis host handoff show <id>` are optional in-turn supplements when you are already inside an active Praxis turn. Standalone recipients may have no Python at all, so give them plain-shell CLI pointers as the primary takeover workflow: `praxis handoff show <id> --json`, `praxis history around <session> <seq> --before N --after N --json`, `praxis search <query> --session <session> --json`, `praxis artifacts read <id>`, and `praxis skill praxis-handoff`.
