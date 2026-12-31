# Web · 嵌入式前后端分离工作台（`praxis web` / `praxis-remote web`）

[设计哲学](SPEC.md) · [Daemon](daemon.md) · [RPC](rpc.md) · [TUI](tui.md) · [Bridge](bridge.md)

`praxis web` 与瘦客户端 `praxis-remote web`（关闭 `local` feature、启用 `web` feature 构建）为个人 Owner 提供一套浏览器工作台，覆盖桌面与移动端（360px–430px 竖屏）、本机、局域网与 Tailscale 访问。前端源码位于 `web/`（Bun + Vite + React 19 + TypeScript + Tailwind CSS v4），生产构建产物 `web/dist/` 通过 `rust-embed` 直接嵌入单二进制，开发期保持前后端分离与 Vite 热更新。

## 架构边界

- **Daemon 零侵入**：Praxis Daemon 保持 `0600` 本地 Unix socket，不内置 HTTP/WS 服务。`praxis web` 作为独立进程通过本机 `daemon.sock`（自动拉起）或 `--remote HOST`（经 `ssh -T -- HOST praxis daemon proxy`）连接 Daemon，也可配进 `[[bridge]]` 随服务代管。`praxis-remote --remote <host> web` 作为瘦客户端在本机启动 Web 网关并连接远端 Daemon，复用完全相同的网关与前端代码，登录后状态栏显示 `SSH · <host>`；当 SSH 代理在首帧 JSON-RPC 之前异常退出时，网关捕获最多 4 KiB `stderr` 记入日志并向浏览器返回错误帧。
- **1:1 WebSocket JSON-RPC 2.0 透传（`/ws`）**：每条已认证浏览器 WS 连接对应一条独立上游 Daemon 流，直接复用全部 RPC 方法与订阅（含 `events/watch`、`session/subscribe`、`session/btwSubscribe`、`workspace/gitStatus`、`terminal/subscribe` 与 Owner 专属的 `workspace/gitAction`）。单帧与单消息上限均为 `16 MiB`；网关仅接受单条 JSON-RPC 对象文本帧，拒绝 JSON-RPC 批量数组/非对象帧（`-32600` / `-32700`）及二进制 WS 帧（`-32600`）。转发 `initialize` 请求时，网关将 `params.client.name` 重写为 `"praxis-web"` 并注入 `params.surface`（本机模式附带 `local_url`，`--remote` 模式省略 `url`）。浏览器断线或心跳超时（20s Ping / 60s 超时）后，网关立即关闭上游流，由 Daemon 自动回收全部订阅。
- **嵌入式静态资源与压缩**：对可压缩嵌入资源（`index.html`、`assets/*.{js,css,svg,json}`、`.webmanifest` 等 >= 512 B）按路径缓存 `gzip` 压缩结果，带 `Content-Encoding: gzip` 与 `Vary: Accept-Encoding`；缺失的静态文件路径（如 `/favicon.ico`）返回 `404` 而非回退 `index.html`。
- **HTTP 控制、媒体与文件接口（16 MiB 请求体上限）**：
  - `GET /healthz`：健康检查，返回 `200 OK`；
  - `GET /api/auth/status`、`POST /api/auth/pair`、`POST /api/auth/pair-code`、`POST /api/auth/login`、`POST /api/auth/logout`：查询认证与远端状态、用有效期内可重复使用的 Web 登录码换取会话 Cookie、为已登录 Owner 签发新的 Web 登录链接与二维码、口令登录及登出；
  - `GET /api/blobs/{session_id}/{sha256}`：直接解码 `session/blob` 并附 `Cache-Control: private, max-age=31536000, immutable`；
  - `POST /api/artifacts/token` + `GET /api/artifacts/download/{token}?inline=true`：60s 单次消费下载令牌，循环拉取 64 KiB `artifacts/read` 分块流式下发，避免在 URL 中泄露凭据；传 `inline=true` 时返回 `Content-Disposition: inline` 以便浏览器内嵌预览，默认返回 `attachment`；
  - `GET /api/files/raw?workspace=...&path=...`：复用 `workspace/fileRead`、`ETag` / `304 Not Modified` 与 `Content-Security-Policy: sandbox` 隔离渲染工作区图片与原始文件。

## 配置与工具箱

`/config` 通过 `config/defaults` 读取全局配置，`config/setDefault` 每次提交一项改动。图片目录在打开选择器时调用 `models/images`。`/toolbox` 中的端口、脚本、终端与 Arena 预设按工作区保存在当前客户端的连接存储里。端口微应用记录目标和路径，打开时查 `ports/list`，由用户决定是否恢复已关闭的转发。详见[工具箱与收藏](../workbench.md#工具箱与收藏)。

`/fingerprint` 通过 `models/fingerprint` 订阅进度与库内候选。关闭面板时取消订阅，断线后不自动重发检测题。ACP 检测使用独立临时会话，原会话和工具调用历史不参与检测。

## 安全、认证与代理信任（本机 / 局域网 / Tailscale）

- **Owner 身份与防伪造**：网关通过 `praxis_policy::owner::browser_frame` 在转发任何 JSON-RPC 前剥离 `origin`、`owner_device`、`agent_session`、`bridge_channel`、`principal`、`delegation` 与 `caller` 字段，并在 `initialize` 阶段按已认证设备注入可信 `owner_device`，强制以 Owner 身份运行；默认拦截 `daemon/stop`，需显式传 `--allow-daemon-stop` 才开放。
- **默认非回环强制认证**：监听非 `127.0.0.1` / `::1` 地址时默认拒绝 `--no-auth`。未传 `--token` / `PRAXIS_WEB_TOKEN` 时自动生成高熵口令。启用认证时，Web 登录码有效期为 30 分钟，同一码可在到期前多次登录。非回环监听时还会打印二维码，`--no-qr` 仅关闭二维码显示。登录码和 [Relay 一次性邀请](../relay.md#直连登录与-relay-配对怎么选)的有效期、确认方式和撤销机制不同。
- **细粒度代理与客户端白名单（支持 IP、CIDR 与域名）**：
  - `--trust-proxy`（bool，不带参数）与 `--trust-proxies`（逗号分隔/可重复，支持 IPv4、IPv6、CIDR、IPv4 映射 IPv6 及启动时 DNS 解析的域名）区分「信任任意代理」与「只信任指定代理来源」。只有直连 TCP `peer` 命中可信代理时，网关才采信 `X-Forwarded-Proto`、`X-Forwarded-Host` 与 `X-Forwarded-For`；非可信来源无法通过伪造 `X-Forwarded-For` 绕过认证或限流。
  - `--trust-clients`（别名 `--trust-client`，逗号分隔/可重复，支持 IP、CIDR、域名或 `any`）允许指定局域网网段或单个设备免登录直接访问，网段外仍需 token/cookie；若同时经由可信代理接入，按 `X-Forwarded-For` 中最右侧非可信代理 IP 判定真实客户端。
  - `--unsafe-no-auth` 允许在明确知情的情况下主动放弃认证，即使绑定 `0.0.0.0` 也不拦截，并在启动横幅打印醒目告警。
- **防 CSWSH、CSRF、限流与诊断日志**：
  - 所有 `/ws` 升级与非 GET `/api/*` 写接口均严格校验 `Origin` 匹配当前 `Host`（可信代理下匹配 `X-Forwarded-Host` 与 `X-Forwarded-Proto`）或 `--allowed-origin` / `--dev-origin` 白名单；
  - 认证同时支持按端口命名的会话 Cookie `praxis_web_<port>`（`HttpOnly; SameSite=Lax; Path=/`，HMAC-SHA256 签名，可信代理报告 `X-Forwarded-Proto: https` 时自动附加 `Secure`）与 `Authorization: Bearer <token>` 请求头；
  - `POST /api/auth/login` 与 `POST /api/auth/pair` 按有效客户端 IP 实施失败限流，60 秒内累计失败 20 次后返回 `429 Too Many Requests`，登录成功后清空计数；
  - 403 跨源/协议拒绝（含 `origin`、`host`、`peer`、`x-forwarded-*` 与漏加 `--trust-proxy` 提示）、401 未认证请求、429 限流与 502 媒体上游错误均写入 `tracing::warn!`，可通过 `praxis logs` 直接排查。

### CLI 选项与环境变量一览

以下选项与环境变量在 `praxis web` 与 `praxis-remote web` 上完全一致：

| CLI 选项 | 对应环境变量 | 说明 |
| --- | --- | --- |
| `--bind <ADDR>` | — | 监听地址与端口，默认 `127.0.0.1:3847`，内置 Tailscale 复用实际端口 |
| `--tailscale` | `PRAXIS_WEB_TAILSCALE=1` | 以独立设备身份[提供私网 Web](../relay.md#用系统-tailscale-直接访问-praxis-web)，`--ready-json` 增加 `tailscale_url` 和 `tailscale_no_auth` |
| `--tailscale-no-auth` | — | 仅对内置 Tailscale 监听端口免登录，所有能访问它的设备都获得 Owner 权限 |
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

## 工作台能力

完整日常交互说明见[工作台、Web、移动端与桌面端](../workbench.md)与[配对、Relay 与多主机部署](../relay.md)。以下记录前端核心模块与关键边界：

- **统一导航与配对（`WorkbenchNav` / `PairDevices` / `HostDesk`）**：顶栏统一承载主机切换、**Chat** / **Bots** 切换、**统一待办**弹窗与 **配对与设备**对话框（调用 `relay/manage` 生成 Relay 邀请、轮询核对指纹与撤销设备，或在直连网关下调用 `POST /api/auth/pair-code`）。Hosted Web 的 `HostDesk` 为每台打开的 Relay 主机维护独立隔离文档与连接状态，支持多主机标签与宽屏并排视图。
- **输入框、权限直切与收件箱（`Composer` / `BotDraft` / `ContextRing`）**：原生会话输入框直接集成四档权限预设（`read-only` / `low` / `auto` / `full-access`）与网络/GPU 开关；运行中操作按钮渲染在横向滚动工具栏之外；待交付收件箱支持折叠并在手机默认收起，保留排队编辑防覆盖、分层 `Esc` 关闭浮层以及与待交付队列分开展示的保留子代理回报。消息操作支持「交给 Bot」（`BotDraft`）将选区或正文追加至同主机目标 Bot 草稿并保留来源跳转链接。上下文环（`ContextRing` + `contextMeter`）区分上游实测输入、本地估算与未报告（ACP），各回合用量按会话独立核算。
- **设置与系统状态弹窗（`Modals`）**：整合 `Daemon`、`Doctor`、`MCP`、`Skills`、`配置`、`Provider & 账户` 与 `日志` 页签。其中 `Provider & 账户` 页签通过 `config/show` 展示当前会话或全局默认模型与 `model.fallback` / `failover_models` 容灾链，通过 `auth/status`、`auth/use` 与 `auth/logout` 管理各 Provider 命名账户，并依据 `auth/status.quotas` 绘制配额窗口进度条、重置时间及冷却倒计时（`cooled_until` / `reason`）。
- **标签顺序与视图身份**。每个连接用 `tabOrder` 保存 Chat 视图和独立终端的混合顺序，`tabMru` 单独记录访问顺序。复制视图按完整视图键移动，发给 Daemon 的仍是原会话 ID。`TabBar` 和按序切换快捷键共用 `computeVisibleTabs`。排序只改写当前筛选范围内、同一置顶分组的标签位置。
- **标签拖动与文件上传**。`TabInteractions` 用指针捕获跟踪拖动，在标签栏内松开时提交顺序。外部文件仍走浏览器的文件拖放事件。文件标签按连接和工作区保存路径顺序，编辑内容沿用文件工作台缓存。移动时复用 Monaco 模型，批量关闭跳过未保存的文件。
- **会话级 PTY 终端与 OSC 133（`TerminalPanel`）**：通过 `terminal/create`（传入 `workspace` 与当前 `session_id`）、`terminal/list`、`terminal/write`、`terminal/resize`、`terminal/close` 与 `terminal/subscribe` 驱动 xterm.js，实时同步 6 套和色主题与字号。终端解析 Shell 集成 OSC 133（`A`/`B`/`C`/`D`）序列记录最近命令、退出码与耗时，点击「引用选中到对话 / 引用最近输出」（`quoteOutputToChat`）可将选中文本或最近最多 30 行输出连同命令元信息包装为 ```` ```terminal ```` 代码块插入当前会话草稿。
- **Worktree 管理与阻塞状态（`Sidebar` / `OverviewPanel`）**：`Sidebar` 新建会话菜单支持勾选创建 Git Worktree 并指定可选分支名（`session/create` 传 `worktree: true` 与 `branch`）；`OverviewPanel` 显示 `ahead` 提交数与未提交改动徽章、复制分支名，检测到 GitHub 远端且 `ahead > 0` 时提供「在 GitHub 开 PR」链接，否则降级为「在终端中合并」打开 PTY 提示执行 `git merge`，并支持普通删除与二次确认强制删除（`session/worktreeRemove`）。当会话存在 `goal_blocked` / `session.blocked` 状态时，侧栏状态圆点与概览面板顶部告警卡展示阻塞 `category` 与 `reason`，并在人类发送消息或设置/完成/清除目标后自动解除。
- **图片上传与工作台面板总览**：`Composer` 支持 `image/png`、`image/jpeg`、`image/gif`、`image/webp` 文件选择、剪贴板粘贴与拖拽上传，并在输入 `$` 时弹出基于 `skills/list` 的 Skill 自动补全（展示 scope 徽章与描述）；`/distill [global] <目标>` 支持 `global` / `--global` 写入全局技能目录；对外部 ACP 会话展示动态权限与额外 `acp_config_options` 选择器及 Codex/AGY 子代理调用卡片。右侧与全屏工作台涵盖：`BoardView`（全项目多会话树与分格对比）、`ForumView`（跨会话全局论坛）、`FileWorkbenchPanel` / `CsvTableWorkbench` / `JsonTreeViewer`（多标签文件树、按需加载的 Monaco Editor 源码编辑、CSV/TSV 表格工作台、JSON 树与 Markdown/图片富预览）、`DiffPanel`（Git 与回合快照 diff 及 `workspace/gitAction` 暂存/提交/分支/拉取/推送/Stash/丢弃）、`JobsArtifactsPanel`（持久作业实时日志与停止、产物预览下载与定时任务）、`WebHandoffPanel`（网络搜索/抓取与跨 Agent Handoff）、`BtwDrawer`（旁路多轮快问抽屉）、ACP 会话创建弹窗，以及 `Cmd/Ctrl+K` 命令面板（`cmdk`）、FTS5 全局搜索（`TimelineSearchBar` 与搜索弹窗）、大纲（`/outline`）与回溯（`/rewind`）弹窗。
- **会话归档（`Sidebar` / `App` / `slashCommands`）**：`sessions/list` 拉取含归档会话后在侧栏默认隐藏，侧栏新增「归档」筛选标签与计数、会话行支持一键归档与取消归档；支持 `/archive` 与 `/unarchive` 斜杠命令及命令面板入口；选中已归档会话时顶部显示提示横幅并可一键取消归档。
- **全局多 Agent 论坛（`ForumView`）**：在桌面侧栏或窄屏底部点击带未读数的 `论坛`，也可用 `/forum` 或命令面板进入；桌面端采用双栏列表/详情、移动端采用主从切换视图，支持按板块、状态（`open` / `resolved` / `archived`）、标签、工作区与关键词筛选，支持 Markdown 渲染与预览、发新帖与基于 `parent_reply_id` 的楼层引用回复、置顶与状态流转，点击 Agent 作者徽章可直接跳转到对应会话。
- **通知中心与提示音（`NotificationCenter` / `utils/sound.ts`）**：顶栏通知中心聚合全会话的待审批、回复完成、执行失败及论坛新动态通知（点击条目直达目标会话/审批面板/帖子），内置基于 Web Audio API 合成的 5 种提示音（`done`、`decision`、`error`、`forum`、`info`），支持独立开关、5%–100% 音量滑块与试听，在非 HTTPS 局域网环境下同样可用（安全上下文下可联动开启浏览器桌面通知）。
- **统一排版字号比例（`ThemeMenu` / `tokens.css`）**：`ThemeMenu` 的字号档位（`小` / `中` / `大`）统一绑定 `16px` 根字号比例（`--ui-root-size` 依次为 `14.5px` / `16px` / `17.5px`）与 Chat 正文 `--prose-size`（`14px` / `15px` / `16.5px`）。

## 移动端与弱网支持

- **响应式布局、全屏编辑与 PWA**：使用 `100dvh`、`interactive-widget=resizes-content`、`env(safe-area-inset-*)`、`overscroll-behavior: none` 及 `manifest.webmanifest` / `icon.svg` / 动态 `theme-color`；移动端将主视图放在底部，点会话标题打开标签和工具面板，输入区支持全屏多行编辑弹窗（`Cmd/Ctrl+Shift+E`），粗指针或 `< 768px` 下表单控件统一 `16px` 防止 iOS 自动放大；非 HTTPS 局域网环境下的剪贴板操作自动降级至 `execCommand("copy")`。
- **前后台切回与断线恢复**：监听 `visibilitychange`、`online` 与 `pageshow`，切回前台时对半开 WebSocket 发起 4 秒 `daemon/status` 探活，失联立即重连并按 `lastSeq` / `lastGlobalCursor` 补齐事件与刷新 Git/会话状态；PTY 终端短暂重连保留当前标签与滚屏历史。
- **Termius 风格终端快捷键栏**：移动端（及桌面可切换）在终端底部提供不抢焦、不收起软键盘的快捷键栏，包含 `Esc`、`Tab`、三态粘滞 `Ctrl` / `Alt`（单击粘滞拦截后续软键盘输入、双击锁定）、长按连发方向键 `↑ ↓ ← →`、`^C ^D ^Z ^L ^R`、可展开的 Shell 常用符号与 `Home/End/PgUp/PgDn/Del` 行、`F1–F12` 与行编辑行、非 HTTPS 粘贴兜底以及 `visualViewport` 软键盘高度联动。

## 使用方式

```sh
# 1. 构建前端并嵌入主二进制（或瘦客户端 praxis-remote）
(cd web && bun install --frozen-lockfile && bun run build)
cargo build --release --locked
# 仅构建 praxis-remote（含 Web UI）：
# cargo build --release --locked --no-default-features --features web

# 2. 本机使用（打印限时登录链接，--open 自动打开）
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
