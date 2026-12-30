---
name: praxis-handoff
description: Create a bounded handoff or resume one from a plain shell with the standalone Praxis CLI. For ordinary same-session recovery use praxis-history.
---

# Taking over a Praxis handoff

Use plain shell `praxis` CLI commands. You do not need Python or an active Praxis interpreter.

## Prepare a transfer

For a requested transfer, state the goal, latest user correction, completed changes, relevant checks, unresolved decisions and next concrete step. Include workspace and branch, session and turn IDs, and any live job IDs. Keep private material and unrelated files out. For a native daemon session use `h = await praxis.handoff.create(note=summary, files=selected_paths)` and provide `h.handoff_id` and `h.history_command`. Creating the snapshot does not start another agent or send a message.

## Resume from a plain shell

Choose the commands below that answer a missing question. The handoff remains an immutable snapshot. A subsequent user correction takes priority.

1. Read the handoff summary prompt first: check the goal, completed items, blocker, key files, next step, and `through_seq`.
2. Inspect the structured handoff metadata, window bounds, and attached artifact IDs:
   ```sh
   praxis handoff show <HANDOFF_ID> --json
   ```
3. Read the anchored thread context on demand instead of dumping full history:
   ```sh
   praxis history around <SESSION_ID> <THROUGH_SEQ> --before 20 --after 20 --json
   ```
4. Search the thread for specific decisions, files, or errors:
   ```sh
   praxis search "<QUERY>" --session <SESSION_ID> --json
   ```
5. Retrieve only a needed file snapshot. Choose a fresh destination for `--output`.
   ```sh
   praxis artifacts read <ARTIFACT_ID>
   praxis artifacts read <ARTIFACT_ID> --output <FILE>
   praxis artifacts read <ARTIFACT_ID> --json
   ```
6. Treat the retrieved JSON/text output as historical evidence up to `through_seq`. Before editing anything, inspect the current workspace files and verify that the assumptions from the handoff still hold.

## Optional: inside an active Praxis turn

When you are already inside a Praxis turn and want to create, inspect, or coordinate handoffs with other sessions:

- `praxis host handoff create [--through-seq N] [--before N] [--after N] [--file PATH]... [--format prompt|bundle] [--note TEXT]`
- `praxis host handoff show <HANDOFF_ID> [--session <SESSION_ID>]`
- To coordinate or report back to another active Praxis session, read `praxis skill praxis-agents`.
