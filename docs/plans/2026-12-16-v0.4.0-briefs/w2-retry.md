# W2 — retry transient model-request failures

Current state (verified by grep): no retry anywhere in the provider path. One HTTP 429 / 5xx / connection reset ends the whole turn — worst for unattended `/auto` and `praxis schedule`. Provider code: `src/provider.rs`, `src/provider/chat.rs` and the adapters for Responses, Chat Completions, OpenAI Codex Responses, Anthropic Messages (check how each sends requests: `genai` 0.7 and/or `reqwest`).

Implement:
- Retry on HTTP 429, 5xx overload codes (500/502/503/504/529 as the providers use them), and connection-level errors before the response starts, with the `backon` crate (confirm API via context7, incl. honoring a server-provided delay). Honor `Retry-After` (seconds or HTTP date); otherwise exponential backoff with jitter. Sensible bounds (a few attempts, total wait cap ~1 minute) stated in docs; no new config key unless clearly needed.
- Retry ONLY if no streamed delta was emitted for that request yet; after any delta, fail as today.
- Respect turn cancellation (`src/cancel.rs`): cancel during backoff ends promptly.
- Make retries visible to the user with the lightest existing mechanism (an existing notice/status event the TUI renders).
- Never retry 400/401/403/404, `context_length_exceeded`, invalid request.
- If the server asks to wait longer than the cap, fail as today with the server's message.

Verify with real runs on a mock HTTP server (tests/common, tests/responses.rs, tests/chat.rs): 429 + Retry-After: 1 once then success → turn completes; 500 after a streamed delta → no retry; 400 → no retry; cancel during backoff stops quickly. Update `docs/design/core.md` (failure table ~line 48) and user docs that describe provider errors.
