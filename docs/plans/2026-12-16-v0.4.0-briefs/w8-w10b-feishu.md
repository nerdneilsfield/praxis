# W8 + W10b — praxis-feishu: receive images, `/status`

Repo: praxis-feishu (TypeScript). Work in the worktree /opt/dengqi/Source/langs/typescript/praxis-feishu-v040 (branch v040-images-status). Run `npm ci` there first. Checks: `npm run typecheck`, `npx vitest run`.

Praxis RPC changes this depends on (already on Praxis master; see /opt/dengqi/Source/langs/rust/praxis/docs/design/rpc.md and `praxis daemon schema`, regenerate `server/rpc-types.ts` with the repo's `scripts/generate-rpc-types.ts` from the schema of a Praxis built from master — build it with `scripts/cargo-slot.sh build -j2` in /opt/dengqi/Source/langs/rust/praxis if target/debug/praxis is stale, then `target/debug/praxis daemon schema`):
- `turn/start`, `inbox/queue`, `inbox/steer`, `inbox/redirect` accept `images: [{mime, data (base64), name?}]`; the daemon decodes, resizes and stores them.
- `daemon/status` accepts an `origin` with `read` permission and returns detailed status: process (start time, uptime, memory, CPU, children), counts (workspaces, sessions loaded/running/auto/waiting), and `usage` per window (1h, 2h, 5h, 24h, 7d, 31d, all) with requests, tokens and cost.

W8 — images: when the Feishu user sends an image message (or a post with images), download the image with the Feishu SDK already in use (message resource API; confirm the exact API via context7 for @larksuiteoapi/node-sdk), and send it with the next message to the chat's session through the same path text uses (turn/start when idle, inbox/queue when busy). An image with no text: send it with a short default text such as the image's caption or nothing if the RPC allows an empty message; pick the simplest that the RPC accepts and document it. Do not resize in the bridge (the daemon does).

W10b — `/status`: a `/status` chat command that calls `daemon/status` with the bridge's origin and replies with a card: process line (uptime, memory, CPU), counts, and a usage table for the windows (requests, tokens, cost). Reuse the existing card builders' style (server/cards.ts). Add it to `/help`.

Rules: read /opt/dengqi/Source/langs/rust/praxis/docs/plans/2026-12-16-v0.4.0-briefs/common.md and follow everything that applies (no global searches, mature libraries confirmed with context7, no defensive programming, explicit `git add` paths, commit trailer `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`, no push). Update README.md and docs/zh-CN/README.md. Tests: unit tests in the existing style for the image download → RPC params path and the status card.
