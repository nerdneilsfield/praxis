# ACP Client Sessions implementation plan

Plan readiness: ready.

## Outcome and scope

Praxis can run configured external ACP Agents as first-class Daemon sessions.
The same session can be opened in a TUI tab, addressed by its existing
nickname, observed through RPC and Feishu, messaged by native sessions, and
used as an ACP-backed child through `agent.spawn`.

The current `praxis acp` ACP Agent server remains compatible. This work adds
the ACP Client role and routes it through the existing session/event model.

In scope:

- ACP v1 stdio client for configured local Agent profiles.
- Native and ACP sessions sharing session IDs, nicknames, history, inbox,
  watches, handoff, jobs/board views, and `session/subscribe`.
- `agent.spawn` selecting an ACP profile as a child backend.
- A TUI command and tab flow that makes an ACP session the active Agent.
- ACP streaming text, thought, tool, permission, cancel, config option, plan,
  compaction, and terminal completion states mapped to existing Praxis views.
- RPC, bridge, CLI, Python and built-in skill documentation updates.

Out of scope for the first runnable slice:

- ACP v2 draft-only methods.
- Arbitrary shell commands supplied by a model. External commands come from
  named user configuration profiles.
- A new global `swarm` mode. Existing `agent.*`, groups, watches and the TUI
  board remain the orchestration model.
- Client-provided ACP filesystem/terminal proxy and Praxis MCP bridge. The
  first slice lets the external Agent use its own configured tools. These are
  a later capability only after the base ACP session is stable.

Existing relevant changes: the working tree is clean at release commit
`981fcf7` and the ACP server is in `src/acp.rs`. No implementation changes are
present for this plan.

Authorization: implementation is authorized by the request to write this plan
and hand it to the Antigravity implementation panel.

## Design and constraints

### Current boundaries

`src/acp.rs:94-218` implements only the ACP Agent role. It accepts editor
requests and translates them to Daemon RPC. The production dependency enables
the ACP `stdio` transport, but not the process-launch feature needed to start
an external ACP Agent.

Praxis sessions already provide the required long-lived identity and transport.
`History::create` allocates the nickname under the same write transaction as
the session row. `session/subscribe` and the existing `agent.*` operations
already carry event history, parent ownership, notifications, and cross-session
messages. TUI `TabEntry::Session` therefore remains the tab identity for an ACP
session.

### Chosen session model

An ACP-backed session is a normal row in `sessions`, with a backend marker and
the configured ACP profile. It has the same `session_id`, nickname,
`parent_session`, project, workspace, inbox and history as a native session.
The backend marker decides who consumes `turn/start` and queued messages.

The daemon owns the ACP child process. TUI and Feishu are clients of the
daemon, so closing either client does not kill the external Agent. A daemon
restart marks an ACP session unavailable until the configured profile can
reconnect it. The implementation must return an explicit unavailable error and
must not silently create a new conversation or duplicate the last prompt.

The ACP process manager is the only new seam. It owns one ACP connection per
active external session, serializes prompts and cancellation for that session,
and emits ordinary Praxis events through the session event bus. It is reused by
root ACP sessions and ACP child sessions.

### Shared contracts

- `session/create` accepts an optional backend/profile selection. The default
  remains native. ACP selection resolves only a named configured profile.
- `agent.spawn` accepts the same backend/profile selection. Existing native
  callers keep their current behavior.
- The ACP Agent receives the child session's absolute workspace and opening
  prompt through `session/new` and `session/prompt`.
- ACP text deltas become the normal Praxis `delta` stream. The committed final
  response becomes the normal `model_output` and `turn_finished` history.
- ACP thought, tool, plan, compaction, usage and user-facing notice updates use
  existing event shapes where they exist. Backend-specific details may be
  retained under an `acp` field, but they must not be inserted into model
  prompt text.
- ACP permission requests become the existing Praxis decision flow. The TUI
  can answer them, while a disconnected client leaves the decision available to
  other Praxis clients. No permission is auto-approved by the ACP adapter.
- An ACP session's nickname is allocated by the existing nickname allocator.
  Its tab label, `/sessions`, board, Feishu cards, `agent.list`, `handoff`, and
  `session.send` all use that same name and ID.
- `session.send`, `agent.send`, `agent.wait`, `agent.events`, `watch`, and
  `handoff` remain backend-neutral. Sending to an ACP session enters its ACP
  prompt queue using the existing queue/steer/redirect semantics.
- ACP config options are exposed only when the external Agent advertises them.
  `control/apply` changes an advertised option through ACP and returns an
  explicit unsupported error for native-only controls.

### Lifecycle and failure rules

1. Create the normal session and allocate its nickname before starting a turn.
2. Start or reuse the ACP process for the profile and workspace.
3. Complete ACP initialize and `session/new` before accepting the opening
   prompt as running.
4. Register the session event subscriber before sending the prompt, following
   the same no-gap ordering used by native turns.
5. Stream updates into the event bus and finish exactly once with
   `turn_finished`, `turn_cancelled`, or `turn_failed`.
6. On ACP EOF or non-zero exit, finish the active turn as failed, retain the
   session and history, and allow a later user turn to reconnect. Do not retry a
   prompt whose acceptance is unknown.
7. On cancellation, send ACP `session/cancel`, stop waiting for the foreground
   prompt, and keep already committed events. A late ACP update must not reopen
   the turn.
8. A second prompt while one ACP prompt is active follows the existing session
   busy/queue rules. It is never sent concurrently through one ACP session.

### TUI interaction

The first user-visible entry point is `/agent`. It opens a profile picker, and
`/agent <profile>` opens that profile directly. `Ctrl+X a` opens the same picker.
The result is an ordinary session tab, so existing `Ctrl+Tab`, `Alt+number`,
nickname display, `/jobs`, `/sessions`, `/handoff`, and close/reopen behavior
continue to work. The tab shows the profile as a small backend marker beside
the nickname.

The active ACP session uses the normal editor and input path. Enter prompts the
ACP Agent, `Ctrl+C` cancels it, and existing message control commands operate
on its daemon inbox. No second chat editor is introduced.

### Linux test failure disposition

The reported Linux `BrokenPipe` is from the concurrent RPC test fixture's SSE
writer at `tests/rpc.rs:843-846`, reached by the phase-two write at
`tests/rpc.rs:1047-1048`. It is not a reason to skip the production ACP work.
The fixture must distinguish an expected close of the cancelled stream from a
failure of the still-live stream. A Linux-only ignored test is allowed only as
an emergency temporary CI workaround and is not part of the accepted plan.

## Acceptance map

| ID | Behavior or invariant | Task | Check and expected result |
| --- | --- | --- | --- |
| A1 | Linux concurrent BTW test does not fail on an expected cancelled-stream close | T1 | Run the targeted RPC test repeatedly with `--test-threads=1` and `--test-threads=8`; no unexplained `BrokenPipe` and the live stream still completes |
| A2 | External ACP process initializes and creates a session | T2 | Scripted ACP fixture completes initialize and `session/new`; a named Praxis session is returned |
| A3 | ACP prompt streams and finishes through normal Praxis events | T2 | Fixture emits text, thought, tool and completion updates; `session/subscribe` sees ordered deltas and one terminal event |
| A4 | Nickname and parent ownership are shared with native sessions | T3 | Spawn an ACP child and verify `sessions/list`, `agent.list`, `/jobs` data and child parent all use the same session ID/name |
| A5 | Native session communication reaches an ACP session | T3 | `session.send` queue/steer/cancel and `agent.wait` work against an ACP child without a second protocol-specific route |
| A6 | TUI can make an ACP session the active main tab | T4 | `/agent <profile>` and `Ctrl+X a` open a normal tab, stream the response, retain the nickname, and leave the daemon running after tab close |
| A7 | Permission and cancellation state is visible and answerable | T4 | A scripted permission request opens the existing decision UI, accepts or rejects, and cancellation ends the turn once |
| A8 | Feishu and bridge observe the same ACP session | T5 | Existing sessions/list, session/subscribe, handoff and watch RPCs show ACP sessions without ACP-specific client code |
| A9 | Profile and ACP session contracts are documented | T5 | `praxis daemon schema`, skills and design docs describe profile selection, lifecycle, unsupported capabilities and nickname semantics |
| A10 | Full assembled behavior is verified | T6 | Rust format, clippy, no-default-features check, targeted ACP/RPC/TUI tests and Feishu typecheck/tests pass |

## Ordered tasks

### T1: Make the Linux concurrency fixture deterministic

Status: pending
Depends on: none
Acceptance: A1
Targets: `tests/rpc.rs` concurrent gateway fixture and the existing BTW test

- Keep the test's assertion that the uncancelled request remains isolated and
  completes. Treat only the cancelled request's peer-close as expected.
- Do not mark the whole test ignored and do not change production cancellation
  behavior without a reproduced production failure.
- Verify from the repository root with the existing cargo-slot command and the
  targeted RPC test at both requested thread counts. Expected result is zero
  failures and no unexplained broken-pipe output.
- Inspect and commit only the fixture correction.

Intended commit: `test(rpc): make concurrent BTW gateway cancellation deterministic`.

### T2: Add the reusable ACP Client connection and event adapter

Status: pending
Depends on: T1
Acceptance: A2, A3
Targets: new `src/acp_client.rs`, `Cargo.toml`/`Cargo.lock`, scripted ACP tests

- Enable the ACP SDK process feature for the local daemon build while retaining
  the existing ACP server and `--no-default-features` remote build.
- Provide a small process/profile connection module. It owns initialize,
  session creation, prompt serialization, update reception, cancellation and
  child exit reporting. It does not know TUI layout or Python APIs.
- Translate the stable ACP v1 messages needed by the current agents and ignore
  unknown optional updates without corrupting the active turn.
- Add a scripted local ACP fixture using the SDK's process transport. Verify
  text streaming, reasoning, tool updates, permission request, cancel and
  terminal completion through one connection.
- Commit the reusable connection and its direct protocol tests.

Intended commit: `feat(acp): add process client and update adapter`.

### T3: Store and run ACP sessions inside the Daemon

Status: pending
Depends on: T2
Acceptance: A4, A5
Targets: latest migration, `src/history.rs`, `src/rpc/types.rs`,
`src/rpc/handlers.rs`, `src/rpc/schema.rs`, `src/rpc/server.rs`,
`src/daemon.rs`, `src/agent.rs`, `src/host.rs`, `src/runtime.rs`

- Add the smallest session backend/profile metadata needed to distinguish
  native and ACP sessions. Preserve native defaults for every old row and every
  existing RPC caller.
- Resolve a profile from trusted configuration and validate its workspace
  before starting the child. The model may choose a profile name but cannot
  provide an arbitrary command, environment or credential.
- Route `turn/start`, queued delivery, cancellation, `agent.wait`, and
  `agent.events` through the ACP connection when the session backend is ACP.
- Write all externally visible lifecycle events through the existing history
  and event bus, preserving nickname, parent, depth, notification and watch
  behavior.
- Keep the ACP process owned by the daemon. A TUI or Feishu disconnect only
  removes its subscription.
- Add RPC and agent tests covering root creation, child spawn, shared nickname,
  queue/steer/cancel, wait, failure and reconnect without duplicate prompts.
- Regenerate the daemon schema and commit the backend contract with migration.

Intended commit: `feat(daemon): run ACP-backed sessions through the normal event model`.

### T4: Add TUI ACP Agent tabs and permissions

Status: pending
Depends on: T3
Acceptance: A6, A7
Targets: `src/tui/commands.rs`, `src/tui/app.rs`, `src/tui/driver.rs`,
`src/tui/state.rs`, `src/tui/popup.rs`, `src/tui/view.rs`, `src/tui/tests.rs`

- Add `/agent` profile selection and direct profile invocation. Add `Ctrl+X a`
  to the existing leader menu.
- Open the returned session through the ordinary `TabEntry::Session` path.
  Do not add a second tab state machine or a separate draft/history store.
- Render the ACP backend marker beside the existing session nickname and keep
  nickname-based switching, `@session`, `/jobs`, `/handoff`, and board behavior.
- Map ACP permission requests to the current decision popup and preserve the
  decision for other clients when the TUI disconnects.
- Map ACP config options, plan, tool, compaction and notice updates to existing
  cells where the event contract supports them. Show an explicit compact notice
  for an update type that has no current cell instead of dropping a user-facing
  state silently.
- Verify with a real TestBackend/PTY path that the tab streams, cancels, closes
  and reopens by nickname while the daemon-owned session remains observable.

Intended commit: `feat(tui): open ACP agents as normal session tabs`.

### T5: Expose the backend through existing communication surfaces

Status: pending
Depends on: T3 and T4
Acceptance: A8, A9
Targets: `src/main.rs`, `src/cli_style.rs`, `src/host.rs`, Python bindings,
`src/skills/builtin/praxis-agents/SKILL.md`, `src/skills/builtin/praxis-host/SKILL.md`,
`docs/design/acp.md`, `docs/design/agents.md`, `docs/design/rpc.md`,
`docs/design/tui.md`, and the generated Feishu RPC types only if the schema
changes require them

- Add CLI/profile inspection and a direct ACP session entry point without
  duplicating session control commands.
- Document `backend=acp`, named profiles, nickname identity, parent/child
  semantics, queue/control behavior, and process lifetime.
- Ensure Feishu and bridge continue to use existing session RPCs. Add only the
  backend display field or command that is required by the actual schema.
- Do not claim filesystem proxy, terminal proxy or MCP bridge support until it
  is implemented and advertised by ACP capabilities.
- Verify the generated schema, help output, built-in skills and Feishu type
  generation against the same daemon binary.

Intended commit: `docs(acp): document external session backends and agent profiles`.

### T6: Final integration acceptance

Status: pending
Depends on: T1, T2, T3, T4 and T5
Acceptance: A10
Targets: no new production scope

- Run from the Rust repository with `scripts/cargo-slot-macos.sh`:
  `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`,
  `cargo clippy --locked --no-default-features -- -D warnings`, the targeted
  ACP/RPC/TUI tests, and the existing full test command.
- Run the Feishu repository typecheck, build and test commands using the newly
  generated Praxis schema when T5 changes it.
- Exercise one root ACP tab, one ACP child spawned by a native session, one
  nickname-based cross-session message, one cancellation, one watch and one
  handoff. Expected result is one shared session identity throughout.
- Inspect the assembled diff, update this plan with evidence, and commit only
  the coherent implementation units.

## Execution and progress

Run tasks in order. After each task, run its acceptance check, inspect the
task-scoped diff, commit it, and update this section before starting the next
task. Do not start T3 until T2's process client has a working scripted ACP
connection. Do not add client filesystem/terminal/MCP proxy work to this plan
unless a real supported Agent fails the base flow and the interface is first
re-scoped.

Current status: T1–T6 completed locally on macOS (not pushed).

Commits (Rust `praxis`):
- T1 `492e33d` — `test(rpc): make concurrent BTW gateway cancellation deterministic`
- T2 `fda1157` — `feat(acp): replace prototype with persistent streaming ACP v1 process client`
- T3 `17a1628` — `feat(daemon): integrate persistent ACP agent sessions into daemon, history, and RPC`
- T4 `c67fbdf` — `feat(tui): add /agent command, Ctrl+X a shortcut, and ACP badges on normal session tabs`
- T5 `a7def53` — `feat(cli,python,docs): add praxis agent CLI, Python profile spawn, and ACP design docs`

Commits (`praxis-feishu`):
- T5 `5daa7ca` — `feat(acp): sync RPC schema types and show ACP backend badge on session cards`

Verification evidence (macOS):
- `cargo fmt --check`: pass
- `cargo clippy --locked --all-targets -- -D warnings`: pass
- `cargo clippy --locked --no-default-features -- -D warnings`: pass
- `cargo test --locked --lib acp_client:: -- --test-threads=2`: 2/2 pass
- `cargo test --locked --lib history:: -- --test-threads=2`: 27/27 pass
- `cargo test --locked --lib config:: -- --test-threads=2`: 27/27 pass
- `cargo test --locked --lib host:: -- --test-threads=2`: 6/6 pass
- `cargo test --locked --lib skills:: -- --test-threads=2`: 4/4 pass
- `cargo test --locked --lib tui:: -- --test-threads=2`: 198/198 pass (1 ignored sample export)
- `cargo test --locked --test rpc rpc_acp_ -- --test-threads=2`: 2/2 pass
- `cargo test --locked --test rpc rpc_btw_subscribe_isolates_concurrent_requests_and_keeps_main_stream_clean`: pass (1-thread & 8-thread runs)
- `cargo test --locked --test acp -- --test-threads=2`: 6/6 pass (existing `praxis acp` server compatibility)
- `python3 -m unittest tests/python/test_praxis.py`: 43/43 pass
- `praxis-feishu`: `npm run typecheck`, `npm run build`, `PRAXIS_BIN=... npm test`: 15/15 files, 133/133 tests pass

Environment limitation:
- T1 concurrent BTW fixture fix was verified on macOS (`--test-threads=1` and `--test-threads=8`), not on a Linux CI runner; Linux CI verification remains to be confirmed when pushed.

## Final acceptance

The feature is complete only when an external ACP process can be opened as a
normal nicknamed Praxis session, receive a prompt in a TUI tab, stream and
finish, be cancelled, be messaged by a native session, be waited on and handed
off, and remain visible through the existing RPC/bridge surfaces. The local
full test suite and the Feishu checks must pass. A Linux-only ignored test is
not an accepted substitute for fixing the concurrent fixture.
