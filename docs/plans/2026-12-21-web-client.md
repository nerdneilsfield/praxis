# Praxis Web Client (`praxis web`) Implementation Plan

## Goals & Decisions

- **Entrypoint**: `praxis web` subcommand in the main `praxis` binary (gated by default feature `web`, preserving `--no-default-features` thin client builds).
- **Packaging**: Rust thin HTTP/WebSocket gateway (`axum` + `rust-embed`) embedding the compiled `web/dist/` SPA directly into the binary; development mode supports Vite dev server separation (`--dev-origin`).
- **Trust & Deployment Model**: Personal **Owner** mode for `localhost`, LAN, and Tailscale (`100.x.y.z` / `tailscale serve`). Full owner parity with TUI (file editing, `session/markRead`, ACP sessions, board, handoff, etc.).
- **Transport**: WebSocket (`/ws`) carrying 1:1 JSON-RPC 2.0 frames to Daemon (`daemon.sock` or `--remote HOST` via `ssh praxis daemon proxy`), plus minimal HTTP endpoints for auth, embedded SPA assets, and raw binary streaming (`/api/blobs`, `/api/artifacts`, `/api/files/raw`).
- **Frontend Stack**: `bun` + Vite + React 19 + TypeScript + Tailwind CSS v4 + Zustand + TanStack Query + TanStack Virtual + CodeMirror 6 + KaTeX + Mermaid + Shiki/highlight.

## Architecture & Security Contracts

1. **Daemon Isolation**: Praxis Daemon stays Unix-socket-only (`0600`). `praxis web` connects as a local/remote RPC client and can be managed under `[[bridge]]` or launched manually.
2. **Authentication**:
   - Localhost (`127.0.0.1` / `::1`): generates a high-entropy one-time pairing code (`60s` TTL) and prints a clickable URL (`http://127.0.0.1:<port>/?pair=<code>`); also supports explicit `--token` / `PRAXIS_WEB_TOKEN` or auto-generated session token.
   - Non-loopback (`0.0.0.0`, LAN, Tailscale): **requires** a token/password (explicit `--token` / `PRAXIS_WEB_TOKEN` or auto-generated high-entropy token printed with a terminal QR code; `--no-auth` is forbidden on non-loopback).
   - Session cookie: `HttpOnly; SameSite=Lax; Path=/`, port-scoped name `praxis_web_<port>`, signed with HMAC-SHA256; `Secure` is set when `--trust-proxy` sees `X-Forwarded-Proto: https`.
3. **CSWSH & Parameter Guards**:
   - All `/ws` upgrades and non-GET `/api/*` requests enforce strict `Origin` matching against `Host` or `--allowed-origin` / `--dev-origin`.
   - Owner gateway strips any client-supplied `params.origin` before forwarding to Daemon.
   - `daemon/stop` is blocked by default unless `--allow-daemon-stop` is explicitly passed.
4. **Streaming Media**:
   - `GET /api/blobs/:session_id/:sha256`: serves decoded `session/blob` bytes with `Cache-Control: private, max-age=31536000, immutable`.
   - `POST /api/artifacts/token` + `GET /api/artifacts/download/:token`: single-use 60s download token streaming `artifacts/read` (64 KiB chunks) without credentials in URLs.
   - `GET /api/files/raw?workspace=...&path=...`: serves `workspace/fileRead` bytes with `ETag` (`revision`) and `304 Not Modified`.

## Milestones

- **W1 · Rust `praxis web` Gateway & Auth**: `src/web_ui/{mod,auth,ws,media,assets}.rs`, `praxis web` CLI, `tests/web.rs` integration tests.
- **W2 · Frontend Core & Chat Workbench (MVP)**: `web/` scaffolding via `bun`, schema codegen from `praxis daemon schema`, `WsRpcClient` with reconnect/`cursor`/`seq`/`model_retry` rollback, auth/pair flow, workspace/session tree, virtualized timeline, 4 detail levels (`Ctrl+O`), rich markdown/code/images, inbox Queue/Steer/Redirect/Pause/Reorder, slash commands & `!sh`/`!py`.
- **W3 · Decisions, ACP, BTW, Board & Search**: Full Decision Center (`write`/`undo`/`auto`/`escalate`/`question`/`form`/`acp_permission` + countdown), ACP profile launcher & badges, BTW side drawer + fork, Multi-session Board (`/board` up to 4-pane compare), `Cmd+K` palette, `Cmd+Shift+F` FTS5 search + `historyAround` jump, outline, model/effort/permissions/plan/auto/goal/todo/trust/status/doctor/schedules.
- **W4 · File Workbench & Right Drawer**: File tree & fuzzy finder, Markdown preview (with workspace relative images, KaTeX, Mermaid zoom/export, checkbox toggle), CodeMirror 6 editor with `workspace/fileWrite` conflict handling, CSV grid/stats/charts, JSON tree, image viewer, log viewer, `@` selection handoff, Git/Turn diff, Artifacts, Jobs live tail, Web Searches, `/handoff`, mobile responsive layout.
- **W5 · Embedded Single-Binary Verification, Review & Docs**: Production `bun run build` embedded into `praxis`, real daemon + `praxis web` end-to-end verification, independent code review & fixes, `docs/design/web.md`, fmt/clippy/`--no-default-features`/tests.
