# W9 — expose slash-command capabilities to the model

Goal (user, 2026-12-16): like FreeHand, give the model the same levers the user has. Every capability the user reaches through a slash command should be reachable by the model through the `praxis` Python library (and `praxis host …` where the library already mirrors it), unless it crosses a security boundary or is pure UI.

Pattern to follow: new capabilities are `praxis` library functions backed by host requests (`src/host.rs` `Request`, dispatch in `src/runtime.rs`, library in `src/python/praxis/__init__.py`, documented in `docs/design/python.md`, one-line module overview in the system prompt as described there). Reuse the exact code path the slash command uses — do not write a second implementation. Daemon-only capabilities return `denied` under `exec --foreground` with a message saying a daemon is needed (existing convention).

Already reachable by the model (do not redo): goal, todo, context usage/fold/unfold/pin/unpin, compact (W1), schedule, ask_user (grill), plan.propose, mode get, sessions/spawn/delegate/wait/group, session send (queue/steer/redirect)/cancel/watch on other sessions, mcp, skills, web.fetch, history, process.

Add:
1. `praxis.self` (or `session("self")` — pick one, document it): the model's own session as a `Session`, so `control("set_model"|"set_effort", …)` works on itself. The change applies from the next model request; record it like the user's `/model` `/effort`.
2. `praxis.models()`: the model catalog the user sees in `/models` (id, context window, prices, which accounts are usable), so the model can choose for itself or for `spawn(model=…)`.
3. `praxis.fork(prompt=None, *, name=None, …) -> Agent`: fork the current session with its full context into a new session (same code path as `/fork`, including W5's `/fork <prompt>` if merged), optionally sending `prompt` as its first message. Contrast with `spawn`, which starts from an empty context.
4. `praxis.mode.set("plan")`: the model may enter read-only plan mode on its own. Leaving plan mode stays `plan.propose` (user approval) — unchanged.
5. `praxis.auto.start(…)` / `praxis.auto.stop()`: the model may ask to start autonomous mode for its session (goal, optional check, budgets). Starting goes through a user decision with the same mechanism as other decisions (`[decisions.*]`, add `[decisions.auto]` with `on_timeout = "deny"` default), because it spends the user's budget unattended. Stopping needs no approval.
6. `praxis.refine()` and `praxis.distill(…)`: trigger the same flows as `/refine` (memory update — the user still accepts the diff, unchanged) and `/distill` (save a skill from this session).
7. `praxis.revert(…)`: revert the session's own earlier changes through the existing undo path; it goes through `[decisions.undo]` exactly like the user-initiated path.
8. `praxis.name(text)` (rename this session) and `praxis.reload()` (reload skills/config/project instructions, same as `/reload`).

Do NOT expose: `/sandbox` (security boundary; the model already has `escalate`), `/trust`, `/auth` `/login` `/logout`, `/config` (user configuration), and UI-only commands (`/board`, `/copy`, `/help`, `/quit`, `/exit`, `/close`, `/resume`, `/status`, `/version`, `/btw`).

Verify with real runs against the mock model: a model program calls each new function and the effect is observed (model switched on the next request, fork created with context, plan mode entered, auto start produces a decision and starts only after acceptance, revert goes through the undo decision). Update `docs/design/python.md`, `docs/design/core.md` where events/decisions are listed, `docs/configuration.md` for `[decisions.auto]`.
