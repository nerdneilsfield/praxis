# Web · 嵌入式前后端分离工作台（`praxis web`）

[设计哲学](SPEC.md) · [Daemon](daemon.md) · [RPC](rpc.md) · [TUI](tui.md) · [Bridge](bridge.md)

`praxis web` 为个人 Owner 提供一套浏览器工作台，覆盖本机、局域网与 Tailscale 远程访问。前端源码位于 `web/`（Bun + Vite + React 19 + TypeScript + Tailwind CSS v4），生产构建产物 `web/dist/` 通过 `rust-embed` 直接嵌入 `praxis` 单二进制，开发期保持前后端彻底分离与 Vite 热更新。

## 架构边界

- **Daemon 零侵入**：Praxis Daemon 保持 `0600` 本地 Unix socket，不内置 HTTP/WS 服务。`praxis web` 作为独立进程通过本机 `daemon.sock`（自动拉起）或 `--remote HOST`（经 `ssh -T -- HOST praxis daemon proxy`）连接 Daemon，也可配进 `[[bridge]]` 随服务代管。
- **1:1 WebSocket JSON-RPC 2.0 透传（`/ws`）**：每条已认证浏览器 WS 连接对应一条独立上游 Daemon 流，直接复用全部 107 个 RPC 方法与 8 个订阅（含 `events/watch`、`session/subscribe`、`session/btwSubscribe`、`workspace/gitStatus` 与 Owner 专属的 `workspace/gitAction`）。浏览器断线或心跳超时（20s Ping / 60s 超时）后，网关立即关闭上游流，由 Daemon 自动回收全部订阅。
- **二进制媒体与大文件走 HTTP 流**：
  - `GET /api/blobs/{session_id}/{sha256}`：直接解码 `session/blob` 并附 `Cache-Control: private, max-age=31536000, immutable`；
  - `POST /api/artifacts/token` + `GET /api/artifacts/download/{token}`：60s 单次消费下载令牌，循环拉取 64 KiB `artifacts/read` 分块流式下发，避免在 URL 中泄露凭据；
  - `GET /api/files/raw?workspace=...&path=...`：复用 `workspace/fileRead`、`ETag` / `304 Not Modified` 与 `Content-Security-Policy: sandbox` 隔离渲染工作区图片与原始文件。

## 安全与认证（本机 / 局域网 / Tailscale）

- **Owner 身份与防伪造**：网关在转发任何 JSON-RPC 前剥离 `params.origin`，强制以本机 Owner 身份运行（完整支持文件编辑、标记已读、ACP 会话与导入导出）；默认拦截 `daemon/stop`，需显式传 `--allow-daemon-stop` 才开放。
- **非回环强制认证**：监听非 `127.0.0.1` / `::1` 地址时拒绝 `--no-auth`。未传 `--token` / `PRAXIS_WEB_TOKEN` 时自动生成高熵口令，并同时签发 5 分钟有效的一次性配对链接与终端二维码（非回环时打印，可用 `--no-qr` 关闭）。
- **防 CSWSH 与 CSRF**：
  - 所有 `/ws` 升级与非 GET `/api/*` 写接口均严格校验 `Origin` Header 匹配当前 `Host`（启用 `--trust-proxy` 时匹配 `X-Forwarded-Host`）或 `--allowed-origin` / `--dev-origin` 白名单；
  - 会话 Cookie 使用按端口命名的 `praxis_web_<port>`（`HttpOnly; SameSite=Lax; Path=/`，HMAC-SHA256 签名），在 `--trust-proxy` 检测到 `X-Forwarded-Proto: https` 时自动附加 `Secure`。

## 使用方式

```sh
# 1. 构建前端并嵌入主二进制
bun install --cwd web
bun run --cwd web gen:types
bun run --cwd web build
cargo build --release

# 2. 本机使用（打印一次性配对链接，--open 自动打开）
praxis web --open

# 3. 局域网 / Tailscale 手机访问（自动打印高熵口令与扫码二维码）
praxis web --bind 0.0.0.0:3847

# 4. 配合 Tailscale Serve / Caddy HTTPS 反向代理
praxis web --bind 127.0.0.1:3847 --trust-proxy --token "$PRAXIS_WEB_TOKEN"

# 5. 前后端分离热更新开发
praxis web --bind 127.0.0.1:3847 --dev-origin http://localhost:5173
bun run --cwd web dev
```
