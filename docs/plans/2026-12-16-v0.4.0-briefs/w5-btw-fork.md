# W5 — `/btw` side questions and `/fork <prompt>`

1. `/btw <question>` in the TUI plus an RPC method for other clients (document in `docs/design/rpc.md`, `docs/cli-and-tui.md`):
   - Works while a turn runs and when idle.
   - Request = the session's current working view (same instructions and input prefix as the main turn so the prompt cache hits) + the question appended, with no tool calls allowed (pick whatever keeps each adapter's cache prefix stable: omit tools, or declare them with tool_choice none).
   - Single streamed response shown in a separate overlay/popup or clearly marked side cell that is not part of the conversation; Esc closes it.
   - Not written to session history, invisible to the main model; usage/cost IS recorded (model_usage with `purpose` "btw").
   - It must not hold the session writer lock during the main turn — read committed history/view directly (`src/agent.rs` view/restore, `src/daemon.rs`).
2. `/fork <prompt>`: today `/fork` takes no argument (`src/tui/commands.rs:238`) and is refused while a turn runs. With a prompt: fork and immediately send the prompt as the fork's first message, switching to the fork as `/fork` does today. Without an argument: unchanged.

Reference only: prime-agent `<refs>/prime-agent/crates/pa-core/src/session_engine/side_question.rs`; jcode `<refs>/jcode/crates/jcode-tui/src/tui/app/commands.rs:1204`.

Verify against the mock model: `/btw` during an in-flight turn returns an answer, the main history has no trace, model_usage has purpose btw; `/fork <prompt>` creates a fork whose first user message is the prompt.
