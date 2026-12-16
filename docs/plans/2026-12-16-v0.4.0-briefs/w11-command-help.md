# W11 — explanatory text while typing slash commands

User request (2026-12-16): when typing `/<command>` in the input box, show a paragraph explaining the command.

Current state (verified): `src/tui/commands.rs` `COMMANDS: &[(&str, &str)]` holds a one-line description per command; `matches()` filters by prefix; `src/tui/view.rs` (~770-795, inline popup) draws up to 8 rows `name  one-line description`; the menu disappears once the input no longer prefix-matches a command name (i.e. as soon as the user types arguments, e.g. `/steer fix the test`). `/help` prints the one-liners.

Implement:
- Give every command a short help paragraph (2–4 lines, Chinese, same tone as the docs): what it does, its arguments and options, one example when arguments exist, and notable limits (e.g. `/steer` joins the running turn, `/redirect` replaces it, images allowed). Take facts from `docs/cli-and-tui.md` and the command parser, not from memory. Keep it next to the existing one-liner (e.g. a third field in `COMMANDS` or a parallel table) — one source of truth for `/help`, the menu and docs.
- Show the help paragraph of the selected menu item below the menu (muted style), and keep showing the matched command's help while the user types its arguments (`/steer …`, `/image …`, `/fork …`) until the input stops starting with that command.
- Respect the available room: drop the help lines before shrinking the menu; in fullscreen and inline modes alike.
- `/help` may show the long text too if it fits the existing pager; otherwise leave `/help` as is.

Verify with the TUI test harness / snapshots: typing `/st` shows the menu plus `/steer`'s help; typing `/steer abc` still shows `/steer`'s help; a small terminal height drops the help first.
