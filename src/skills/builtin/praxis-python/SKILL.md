---
name: praxis-python
description: Use native Python host operations for capability discovery, session goals, Todo, shared tasks, questions, panels, plans, MCP and model settings. Choose a focused guide for logs, jobs or files.
---

# The `praxis` module

The native `python` tool already has `praxis` and supports top-level `await`. Use ordinary Python for local data and files. Keep intermediate objects in the persistent interpreter and print small, useful results. With an external ACP client use `praxis-acp` for the injected MCP tools. A standalone Python process does not automatically have this channel.

## Choose a guide by the next decision

| User intent | First operation | Detailed guide |
| --- | --- | --- |
| Find a previous decision or failed run | `await praxis.history.search(query, session=target)` | `praxis-history` |
| Recover cut-off output | `await praxis.output.lines(output_id, contains='error', limit=20)` | `praxis-history` |
| Run a command past the turn, schedule or monitor it | `await praxis.jobs.list()` or `await praxis.schedule.list()` | `praxis-jobs` |
| Read PDF or Office, deliver a file, generate an image | `await praxis.capabilities('documents')` or `await praxis.capabilities('images')` | `praxis-files` |
| Explain a comparison interactively | Inline `praxis` fence in Web or Desktop | `praxis-charts` |
| Search the web or read a URL | Inspect `web.search` or use `await praxis.web.fetch(url)` | `web-search` |
| Coordinate independent work | `await praxis.agents()` or `await praxis.sessions()` | `praxis-agents` |
| Transfer a bounded record | `await praxis.handoff.create(note=summary, files=files)` | `praxis-handoff` |
| Resolve interpreter state loss or a sandbox denial | Inspect `stateReset`, `cwd` and the current sandbox note | `praxis-interpreters` |

Use `print(await praxis.skills.read(name))` for the relevant guide when needed. No need to load the whole set. In a restricted workspace follow actual availability and project instructions.

## Capability discovery and persistent jobs

Use a topic when the operation or its availability is unclear. `info = await praxis.capabilities('jobs')` returns a dictionary. `info['capabilities']` contains matching operations, `available`, `reason`, `help` and, when resolvable, a Python `signature`. Filtering matches words in the operation name, help and first docstring line. An empty result can mean the query is too specific. A true flag does not prove the remote service is online. Check the returned error before choosing another permitted operation.

For a requested cross-turn command, the following example demonstrates starting and resuming with a synthetic command. Use `wake=True` if the session must resume automatically. A turn-scoped process cannot replace a required daemon job.

```python
info = await praxis.capabilities('jobs')
ops = {op['name']: op for op in info['capabilities']}
if ops['jobs.start']['available']:
    job = await praxis.jobs.start('printf done')
    print(job.id)
else:
    print(ops['jobs.start']['reason'])
```

In a later turn set `job_id` to that ID and reuse the existing job. For a long log read a bounded tail. See `praxis-jobs` for lifetimes and wake behavior.

```python
job = await praxis.jobs.get(job_id)
done = await job.wait()
print(done.state, done.exit_code, (await done.read()).text)
```

## Use the right record

- `await praxis.todo.get()` is the current session checklist. A simple edit usually needs none. `await praxis.todo.set(items)` **replaces** the list. Use `await praxis.todo.update(item.id, status='done', notes=result)` for an existing item. Status is `pending`, `in_progress` or `done`. Preserve unrelated work. `phase` groups items, `notes` hold evidence or acceptance criteria.
- `await praxis.goal.get()` returns the objective and any check. Keep the user's active goal across corrections. When the established goal is satisfied, `await praxis.goal.done(summary)` runs its configured check. Read the returned `done` flag and failure output before reporting success. `await praxis.goal.block(reason, category='credential')` records a real external blocker and stops Auto. Do not replace a goal to avoid its check.
- `await praxis.tasks.list(assignee='self')` retrieves shared daemon tasks. Use `await praxis.tasks.create(title, parent_id=parent_id)` for a requested subtask. `mine = await praxis.tasks.claim(task_id)` claims it atomically. On conflict, refresh and respect the holder. After the work, `await praxis.tasks.update(mine.id, status='done', notes=result, version=mine.version)` guards against losing another edit. Shared states also include `blocked` and `cancelled`.
- `await praxis.tasks.assign(task_id, session_id)` changes ownership without waking anyone. For authorized dispatch, send the ID, workspace, scope and expected result with `await praxis.session(session_id).send_message(prompt, how='queue', notify=True)`. Distinguish a queued delivery from a completed result.

## Ask, display or report

When a missing choice materially affects the outcome, use a real question. A useful default and a brief explanation of consequences help the user decide. Respect free text, refusal or `praxis.Declined`. Never infer consent from silence. Continue independent work before a blocking call if possible.

| Need | Native operation | Result |
| --- | --- | --- |
| One or several questions | `await praxis.ask_user(questions)` | Answer list with `choices` and optional `text` |
| Select one or many values | `await praxis.ui.select(title, options, multi=True)` | Stable values, or a single value when `multi=False` |
| Collect several fields | `await praxis.ui.form(title, fields)` | Dictionary by field name |
| Static data during execution | `await praxis.ui.table(columns, rows, title=title)` | Display only |
| Update one visible status | `panel = await praxis.ui.panel(title, body=text)` then `await panel.update(body=new_text)` | Same panel, new revision |
| Progress within one execution | `await praxis.progress(label, current=n, total=count, key=key)` | Current progress, omit unknown totals |
| Durable notice | `await praxis.notify(text, level='warn')` | Timeline notice, no new model turn |

```python
# Use only if the user must choose the target and it cannot be inferred.
choice = await praxis.ui.select('Which project should receive the import?', [
    {'value': 'draft', 'label': 'Draft', 'description': 'Only visible to editors'},
    {'value': 'shared', 'label': 'Shared', 'description': 'Visible to the team'},
])
print(choice)
```

A form field has `name`, `label`, `type` (`text`, `number` or `select`) and optional `required`, `options` and `default`. A panel action has `name`, `label` and optional `kind` (`view`, `answer` or `action`). A card in a final answer is local. It does not replace a required decision or an approval.

## Plan mode

`await praxis.mode()` returns `build` or `plan`. Honor the active mode. In plan mode investigate read-only, put steps in `praxis.todo` and call `await praxis.plan.propose(summary)` last in the program. Include constraints, actions, relevant files and the smallest necessary check so a fresh session can implement it. Approval returns to build mode. A revision request returns `choice` and `text`. Use the approved scope without reopening settled questions. Routine build-mode work needs no plan submission.

## Connected services and model controls

`await praxis.mcp.servers()` lists configured names. Search first when the provider or exact operation is unknown. Inspect only the selected schema and keep private arguments out of printed output.

```python
matches = await praxis.mcp.search('issues', limit=5)
print([(t['server'], t['name']) for t in matches['tools']], list(matches['errors']))
```

For a selected `server` and `name`, use `next(t for t in await praxis.mcp.tools(server) if t.name == name)` and inspect `.inputSchema`. Pass the exact parameters via `await praxis.mcp.call(server, name, **args)`. The result can be structured content, parsed JSON or text. A tool error raises `praxis.McpError`. Resolve a schema or availability error from the evidence. Keep external side effects within the user's authorization.

`await praxis.models()` returns model objects with `key`, `current`, `usable`, `api`, `context_window`, `pricing` and catalog `fast`. This is a chat catalog. Use `praxis.images.models()` for image routes. For a requested model or effort change use `await praxis.self.control('set_model', name=key)` or `await praxis.self.control('set_effort', effort=level)`. They apply on the next model request. Session Fast is controlled by `/fast`, `/fast off` or `/fast default` in the client. Never switch a paid route to work around a failure without the user's choice.

## Durable knowledge and environment

For project preferences or decisions, use `await praxis.memory.search(topic, scope='project')` and follow `source_session_id` when relevant. Save a stable decision with `await praxis.memory.create(title, content, scope='project', kind='decision', tags=tags)` when appropriate. Use `await praxis.memory.update(item.id, content=content)` to correct an existing record. Reserve global scope for cross-project preferences. For a shared, non-private finding see `praxis-forum`.

Use `await praxis.reload()` to refresh configuration and instructions when needed. `await praxis.refine()` queues memory cleanup and `await praxis.distill(goal)` queues a reusable skill after the turn. The user reviews changes. Use them when requested. `await praxis.revert()` is a separate approval-gated operation.

Use the project's existing interpreter for project dependencies. Native document operations need no pip package. The Python and Bash tools share files but retain different state. A Python subprocess using `praxis host` needs `pass_fds=[99]` and must finish in this call. Never pass the host channel to untrusted code. Complete async operations before the program returns. See `praxis-interpreters` on timeout or reset.
