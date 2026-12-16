# W4 — image input and rendering

Today Praxis has no image support (no image code in `src/`).

Decided design (deviations go in the report):
- TUI input (`src/tui/editor.rs`, `app.rs`, `commands.rs`):
  a. Ctrl+V reads an image from the local clipboard with `arboard` (confirm API via context7; enable Wayland data-control and X11). No image in clipboard → Ctrl+V does what it does today (check binding conflicts first; if taken, pick a free key and document it).
  b. Pasted text that is exactly a path (or file:// URL) to an existing image file — what drag-and-drop produces — is attached instead of inserted.
  c. `/image <path>` attaches a file.
  Attachments show in the input as `[image #N]`; deleting the marker removes the attachment.
- Decode/resize with the `image` crate (cap the long edge ~2048 px; only png, jpeg, gif, webp).
- Transport: the session message RPC (`src/rpc/types.rs` + handlers) gains `images: [{"mime": "...", "data": "<base64>"}]` so `--remote` works. Update `praxis daemon schema` and `docs/design/rpc.md`.
- Persistence: the daemon stores each image once by content hash under `<state_dir>/blobs/<sha256>.<ext>`; the `user_message` event references `images: [{"sha256","mime","width","height"}]`. Update the event table in `docs/design/core.md`.
- Providers (`src/provider.rs`, `src/provider/*`): native parts — Responses/Codex `input_image` (data URL), Chat Completions `image_url` (data URL), Anthropic `image` base64 source. Make history replay (`src/checkpoint.rs`, `src/context_budget.rs`, `src/agent.rs` restore/view) carry the images. Count images in the estimate at a fixed token cost. Compaction summaries keep a text reference, not bytes.
- Rendering: fullscreen TUI renders images in the message cell with `ratatui-image` (newest stable compatible with ratatui 0.30 — latest is 13.0.0-rc.2, jcode uses 10.0.6 with ratatui 0.30; confirm via context7; disable default features pulling dynamic native libs like chafa). Protocol auto-detection, halfblocks last. Inline mode (`src/tui/term.rs:43`) does NOT render images: placeholder line like `[image #1 · 1280×720 · screenshot.png]`.
- ACP (`src/acp.rs`): accept image content blocks into the same path if straightforward; otherwise report.

Reference only: prime-agent `<refs>/prime-agent/crates/pa-tui/src/clipboard_image.rs`, `image_markers.rs`; jcode `<refs>/jcode/crates/jcode-tui/src/tui/ui_inline_image.rs`, protocol picking `crates/jcode-tui-mermaid/src/mermaid_runtime.rs:252-303`.

Verify: (1) integration test with the mock model asserting the outgoing request contains the image part for Responses and Chat (and Anthropic if mockable); (2) blob written once, replay re-sends it; (3) TUI test harness renders an image cell in both modes. State clearly that real-desktop clipboard reading was not tested if it was not.
