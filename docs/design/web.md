# Web · 嵌入式前后端分离工作台（`praxis web` / `praxis-remote web`）

[设计哲学](SPEC.md) · [Daemon](daemon.md) · [RPC](rpc.md) · [TUI](tui.md) · [Bridge](bridge.md)

`praxis web` 与瘦客户端 `praxis-remote web`（关闭 `local` feature、启用 `web` feature 构建）为个人 Owner 提供一套浏览器工作台，覆盖桌面与移动端（360px–430px 竖屏）、本机、局域网与 Tailscale 访问。前端源码位于 `web/`（Bun + Vite + React 19 + TypeScript + Tailwind CSS v4），生产构建产物 `web/dist/` 通过 `rust-embed` 直接嵌入单二进制，开发期保持前后端分离与 Vite 热更新。

## 架构边界

- **Daemon 零侵入**：Praxis Daemon 保持 `0600` 本地 Unix socket，不内置 HTTP/WS 服务。`praxis web` 作为独立进程通过本机 `daemon.sock`（自动拉起）或 `--remote HOST`（经 `ssh -T -- HOST praxis daemon proxy`）连接 Daemon，也可配进 `[[bridge]]` 随服务代管。`praxis-remote web` 复用完全相同的网关与前端代码，登录后顶栏展示 `SSH · <host>` 标识；当 SSH 代理在首帧 JSON-RPC 之前异常退出时，网关捕获最多 4 KiB `stderr` 记入日志并向浏览器返回错误帧。
- **1:1 WebSocket JSON-RPC 2.0 透传（`/ws`）**：每条已认证浏览器 WS 连接对应一条独立上游 Daemon 流，直接复用全部 RPC 方法与订阅（含 `events/watch`、`session/subscribe`、`session/btwSubscribe`、`workspace/gitStatus`、`terminal/subscribe` 与 Owner 专属的 `workspace/gitAction`）。浏览器断线或心跳超时（20s Ping / 60s 超时）后，网关立即关闭上游流，由 Daemon 自动回收全部订阅。
- **嵌入式静态资源与压缩**：对可压缩嵌入资源（`index.html`、`assets/*.{js,css,svg,json}`、`.webmanifest` 等 >= 512 B）按路径缓存 `gzip` 压缩结果，带 `Content-Encoding: gzip` 与 `Vary: Accept-Encoding`；缺失的静态文件路径（如 `/favicon.ico`）返回 `404` 而非回退 `index.html`。
- **二进制媒体与大文件走 HTTP 流**：
  - `GET /api/blobs/{session_id}/{sha256}`：直接解码 `session/blob` 并附 `Cache-Control: private, max-age=31536000, immutable`；
  - `POST /api/artifacts/token` + `GET /api/artifacts/download/{token}`：60s 单次消费下载令牌，循环拉取 64 KiB `artifacts/read` 分块流式下发，避免在 URL 中泄露凭据；
  - `GET /api/files/raw?workspace=...&path=...`：复用 `workspace/fileRead`、`ETag` / `304 Not Modified` 与 `Content-Security-Policy: sandbox` 隔离渲染工作区图片与原始文件。

## 安全、认证与代理信任（本机 / 局域网 / Tailscale）

- **Owner 身份与防伪造**：网关在转发任何 JSON-RPC 前剥离 `params.origin`，强制以 Owner 身份运行；默认拦截 `daemon/stop`，需显式传 `--allow-daemon-stop` 才开放。
- **默认非回环强制认证**：监听非 `127.0.0.1` / `::1` 地址时默认拒绝 `--no-auth`。未传 `--token` / `PRAXIS_WEB_TOKEN` 时自动生成高熵口令，并签发 5 分钟有效的一次性配对链接与终端二维码（非回环时打印，可用 `--no-qr` 关闭）。
- **细粒度代理与客户端白名单（支持 IP、CIDR 与域名）**：
  - `--trust-proxy`（bool，不带参数）与 `--trust-proxies`（逗号分隔/可重复，支持 IPv4、IPv6、CIDR、IPv4 映射 IPv6 及启动时 DNS 解析的域名）区分「信任任意代理」与「只信任指定代理来源」。只有直连 TCP `peer` 命中可信代理时，网关才采信 `X-Forwarded-Proto`、`X-Forwarded-Host` 与 `X-Forwarded-For`；非可信来源无法通过伪造 `X-Forwarded-For` 绕过认证或限流。
  - `--trust-clients`（别名 `--trust-client`，逗号分隔/可重复，支持 IP、CIDR、域名或 `any`）允许指定局域网网段或单个设备免登录直接访问，网段外仍需 token/cookie；若同时经由可信代理接入，按 `X-Forwarded-For` 中最右侧非可信代理 IP 判定真实客户端。
  - `--unsafe-no-auth` 允许在明确知情的情况下主动放弃认证，即使绑定 `0.0.0.0` 也不拦截，并在启动横幅打印醒目告警。
- **防 CSWSH、CSRF 与诊断日志**：
  - 所有 `/ws` 升级与非 GET `/api/*` 写接口均严格校验 `Origin` 匹配当前 `Host`（可信代理下匹配 `X-Forwarded-Host` 与 `X-Forwarded-Proto`）或 `--allowed-origin` / `--dev-origin` 白名单；
  - 会话 Cookie 使用按端口命名的 `praxis_web_<port>`（`HttpOnly; SameSite=Lax; Path=/`，HMAC-SHA256 签名），在可信代理报告 `X-Forwarded-Proto: https` 时自动附加 `Secure`；
  - 403 跨源/协议拒绝（含 `origin`、`host`、`peer`、`x-forwarded-*` 与漏加 `--trust-proxy` 提示）、401 未认证 WS 升级与 502 媒体上游错误均写入 `tracing::warn!`，可通过 `praxis logs` 直接排查。

### CLI 选项与环境变量一览

以下选项与环境变量在 `praxis web` 与 `praxis-remote web` 上完全一致：

| CLI 选项 | 对应环境变量 | 说明 |
| --- | --- | --- |
| `--bind <ADDR>` | — | 监听地址与端口，默认 `127.0.0.1:3847`（局域网/Tailscale 用 `0.0.0.0:3847`） |
| `--token <TOKEN>` | `PRAXIS_WEB_TOKEN` | 访问口令；省略且未关闭认证时自动生成随机高熵口令 |
| `--no-auth` | `PRAXIS_WEB_NO_AUTH=1` | 关闭认证，仅允许绑定回环地址（`127.0.0.1` / `::1`） |
| `--unsafe-no-auth` | `PRAXIS_WEB_UNSAFE_NO_AUTH=1` | 主动放弃认证，允许在非回环地址免登录访问（不安全，仅用于完全受控内网） |
| `--trust-proxy` | `PRAXIS_WEB_TRUST_PROXY=1` | 布尔开关，信任任意来源的 `X-Forwarded-*` 代理头 |
| `--trust-proxies <LIST>` | `PRAXIS_WEB_TRUST_PROXIES` | 可信反向代理列表（逗号分隔或多次传入，支持 IP、CIDR 与域名，如 `127.0.0.1,192.168.14.0/24,proxy.example.com`） |
| `--trust-clients <LIST>`（别名 `--trust-client`） | `PRAXIS_WEB_TRUST_CLIENTS` / `PRAXIS_WEB_TRUST_CLIENT` | 免登录客户端白名单（逗号分隔或多次传入，支持 IP、CIDR、域名或 `any`，如 `192.168.14.0/24,192.168.14.5`） |
| `--allowed-origin <ORIGIN>` | — | 额外允许的浏览器 `Origin`（可重复） |
| `--dev-origin <ORIGIN>` | — | 前端开发服务器 `Origin`（如 `http://localhost:5173`） |
| `--allow-daemon-stop` | — | 允许浏览器调用 `daemon/stop`（默认禁止） |
| `--open` | — | 启动后在默认浏览器打开配对链接 |
| `--no-qr` | — | 启动时不打印终端配对二维码 |

## 移动端与弱网支持

- **视口、Safe Area 与 PWA**：使用 `100dvh`、`interactive-widget=resizes-content`、`env(safe-area-inset-*)`、`overscroll-behavior: none` 及 `manifest.webmanifest` / `icon.svg` / 动态 `theme-color`；粗指针或 `< 768px` 下表单控件统一 `16px` 防止 iOS 自动放大；非 HTTPS 局域网环境下的剪贴板操作自动降级至 `execCommand("copy")`。
- **前后台切回与断线恢复**：监听 `visibilitychange`、`online` 与 `pageshow`，切回前台时对半开 WebSocket 发起 4 秒 `daemon/status` 探活，失联立即重连并按 `lastSeq` / `lastGlobalCursor` 补齐事件与刷新 Git/会话状态；PTY 终端短暂重连保留当前标签与滚屏历史。
- **Termius 风格终端快捷键栏**：移动端（及桌面可切换）在终端底部提供不抢焦、不收起软键盘的快捷键栏，包含 `Esc`、`Tab`、三态粘滞 `Ctrl` / `Alt`（单击粘滞拦截后续软键盘输入、双击锁定）、长按连发方向键 `↑ ↓ ← →`、`^C ^D ^Z ^L ^R`、可展开的 Shell 常用符号与 `Home/End/PgUp/PgDn/Del` 行、`F1–F12` 与行编辑行、非 HTTPS 粘贴兜底以及 `visualViewport` 软键盘高度联动。

## 使用方式

```sh
# 1. 构建前端并嵌入主二进制（或瘦客户端 praxis-remote）
bun install --cwd web
bun run --cwd web gen:types
bun run --cwd web build
cargo build --release
# 仅构建 praxis-remote（含 Web UI）：
# cargo build --release --locked --no-default-features --features web

# 2. 本机使用（打印一次性配对链接，--open 自动打开）
praxis web --open

# 3. 局域网 / Tailscale 手机访问（自动打印高熵口令与扫码二维码）
praxis web --bind 0.0.0.0:3847

# 4. 局域网指定网段免登录访问（网段外仍需口令）
praxis web --bind 0.0.0.0:3847 --trust-clients "192.168.14.0/24"

# 5. 配合指定反代 IP / CIDR / 域名（如 Tailscale Serve / Caddy / Nginx）
praxis web --bind 127.0.0.1:3847 \
  --trust-proxies "127.0.0.1,192.168.14.0/24,proxy.example.com" \
  --token "$PRAXIS_WEB_TOKEN"

# 6. 纯环境变量配置 + 主动放弃非回环认证（仅限受控内网）
PRAXIS_WEB_UNSAFE_NO_AUTH=1 praxis web --bind 0.0.0.0:3847

# 7. praxis-remote 连接远端 Daemon 并提供局域网 Web 工作台
PRAXIS_WEB_TRUST_CLIENTS="192.168.14.0/24" \
  praxis-remote --remote devbox web --bind 0.0.0.0:3847

# 8. 前后端分离热更新开发
praxis web --bind 127.0.0.1:3847 --dev-origin http://localhost:5173 --no-auth
bun run --cwd web dev
```
