---
name: praxis-history
description: Recover a prior decision, failed command, archived log or interrupted session. Covers @session references, memory, turn diffs, folding and compaction.
---

# Recover the relevant evidence

Use the smallest source that answers the question. The snippets use native Praxis Python. In an external ACP client use `praxis-acp`. For an immutable transfer to another person or agent use `praxis-handoff`.

| Need | Start here | Continue only if needed |
| --- | --- | --- |
| Resume this task | Latest request, `await praxis.goal.get()`, `await praxis.todo.get()` | Recover a missing fact by session and event number |
| What did the user ask for? | `history.search` with `kinds=["question"]` | Read the event and any later corrections |
| Did a particular run succeed? | `peer.calls(turn_id=turn)` | Inspect exit status, timeout and the relevant archived lines |
| Which change was made? | `await peer.diff(turn, path=path)` when a turn snapshot exists | Compare to the current file before editing |
| What is another Chat doing? | `await peer.recap()` on the daemon | `await peer.inspect()` for the active phase |
| A long-lived convention | Project memory, then its source session | Check whether the decision applies here |

## Follow a decision back to the user

For `@session:<id>` pass the ID without the prefix. For a nickname, resolve ambiguity by workspace and the exact ID in `await praxis.sessions()`. A search with no scope can include other visible sessions. Keep the scope as narrow as requested.

```python
# Set target to the requested session ID.
page = await praxis.history.search("contains:timeout", session=target,
                                   kinds=["question", "answer"], sort="recent", limit=6)
for hit in page.items:
    print(hit.session_id, hit.seq, hit.kind, hit.snippet[:180])
```

Pick the hit about the right operation. A suggestion in an assistant answer does not establish what the user decided.

```python
hit = page.items[index]  # index chosen from the matches above
window = await praxis.history.around(hit, before=2, after=3)
for event in window.events:
    print(event.seq, event.kind, event.text[:500])
print([(link.relation, link.seq) for link in window.links])
```

For a linked execution outside the window, call `await praxis.history.around(hit.session_id, link.seq, before=1, after=1)` for the selected link. If you already have a sequence, go straight to `around`. Use `session_id` with `seq` because sequence numbers are local to a session. Use `turn_id` to correlate a question, commands and answer. Report the session and event number when they help the user locate evidence.

For a date range, omit the query and set `since` and `until`. Use `workspace` for a directory, `project` for the project, `session_ids` for several selected Chats, and `include_bots=False` to exclude Bots. An empty ID list matches nothing. For older results pass `before=page.next_before` with the same filters and `sort="recent"`. Stop once the question is settled or the cursor is `None`. If empty, check the date, scope and spelling before broadening the search.

## Diagnose without repeating the operation

```python
peer = praxis.session(target)
for call in await peer.calls(turn_id=hit.turn_id, failed=True, limit=3):
    print(call.seq, call.exit_code, call.timed_out, call.error, str(call.output)[:250])
    if call.outputId and call.truncated:
        print((await call.output.search("error", limit=5)).lines)
```

A failed-only filter can omit the successful retry. When the outcome matters, inspect the last relevant call without that filter. `call.output` is a preview. `await call.output.tail(30)` reads the end in that session. With no `outputId` only the preview is available. For a truncated result from your current tool call use `await praxis.output.lines(output_id, contains="error", limit=20)` and continue from `page.nextOffset` in bytes. Do not expose sensitive command arguments or logs in the answer.

## Recover after compaction

`await peer.compactions(limit=3)` lists attempts in ascending sequence order. A `context_compact` event is a checkpoint. Its payload gives inclusive `from_seq` and `to_seq` bounds. Retrieve just that range with `await peer.calls(after=start-1, before=end+1, limit=20)` or `peer.history` with the same bounds. For another page use the earliest returned sequence as `before`. Use `praxis.self` for the current session.

Before a large operation, check `await praxis.context.status()` if space is tight. Filter tool output before printing. `await praxis.context.fold(through=seq)` hides verbose results from the working view. `await praxis.context.unfold()` restores them. `await praxis.context.pin(seq)` keeps a specific user message through compaction. Unpin obsolete constraints with `await praxis.context.unpin(seq)`.

When the conversation itself is the problem, request compaction once with specific instructions. It takes effect before the next model request. Keep the active goal, latest corrections, decisions, scope, unresolved error, files and event IDs, running job IDs and the next action. Resume the next unfinished step without replaying completed work.

## Durable decisions

Use `await praxis.memory.search(topic, scope="project", limit=5)` on the daemon. `await praxis.memory.get(item.id)` retrieves the full record. `source_session_id` points back to history. Record only stable, appropriate knowledge. Update an existing decision if it changed. A transient workaround, pending job, credential or one-off instruction does not belong in global memory. For reusable findings across projects see `praxis-forum`.
