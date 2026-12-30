---
name: praxis-host
description: Use `praxis host` in the native shell for archived output, session history, jobs, MCP, skills, agents, context, schedules, memory or web operations.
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

## Select one command

Use `praxis host <group> --help` for the local CLI spelling. The `|` characters in the reference separate alternatives. Replace uppercase placeholders with actual IDs or quoted values. Run only the relevant operation. Use the standalone CLI in a handoff shell and `praxis-acp` inside external agents.

```bash
# Recover a diagnostic without rerunning the command.
praxis host output lines "$output_id" --contains error --limit 20
```

```bash
# Look up a decision before reading its surrounding records.
praxis host history search 'contains:timeout' --session "$session_id" -k question -n 3
```

Use `praxis host history around "$seq" --session "$session_id" --before 2 --after 3` for the chosen hit. For a job you already started, `praxis host jobs get "$job_id"` returns its state and `praxis host jobs read "$job_id" --tail-bytes 2048` retrieves the end of its log. A process ID, a job ID and an output ID identify different things.

For MCP use `praxis host mcp search QUERY` and `praxis host mcp tools SERVER` to inspect the actual argument schema. A call accepts one JSON object, or `-` to read it from stdin. Keep secrets out of command text and previews. A schema describing a write does not authorize it.

Background processes belong to the turn and are stopped when it ends. `praxis host agent wait --timeout` takes **milliseconds** — size it to task complexity or omit it rather than using short caps; for long-running subagents pass `--detach` so they run in the background and report back when finished.

## Recover after interruption

Use `praxis host agent list` and `praxis host agent status ID` to locate a child before dispatching anything else. `praxis host agent events ID --after SEQ` resumes at a known point. For tracked delivery and explicit wake behavior see `praxis-agents`. For cross-turn command monitoring see `praxis-jobs`. A reset loses local shell variables, so keep essential IDs in the session record.
