# RPC · Daemon 的客户端协议

[设计哲学](SPEC.md) · [Daemon](daemon.md) · [Bridge](bridge.md) · [Agents](agents.md) · [TUI](tui.md) · [CLI](cli.md)

TUI、CLI、ACP、飞书 bridge 以及经 SSH 连接的远程终端，都通过同一套长连接 JSON-RPC 2.0 协议使用 Daemon。外部语言无需照着文档手抄结构，本机客户端与远程通道也不需要维护两套解析代码。

如果每条连接只执行一次操作并按顺序等待回复，诸如 `session/revert` 等待人工确认这类慢请求就会堵死同一条连接上的 `turn/cancel` 和 `decision/answer`，纯字符串错误也无法区分参数错、权限拒绝与会话忙碌。使用带请求 `id` 的 JSON-RPC 2.0、独立业务错误码以及通过 `praxis daemon schema` 导出的 JSON Schema，可以同时解决多路复用、流式推送与外部语言类型生成问题，也与 ACP、LSP 的协议模型保持一致。

## 传输

消息采用换行分隔的 JSON-RPC 2.0（每行一条 JSON，以 `\n` 结尾）。本机客户端连接状态目录下的 `daemon.sock`（权限 `0600`）；`praxis daemon proxy` 连接本机 `daemon.sock`（Daemon 未运行时先拉起它），在标准输入输出与 socket 之间双向转发，自身日志只写标准错误，任意一端关闭即清理退出，不留孤儿进程。

长连接支持同时并发多个请求与多个订阅，响应按 `id` 匹配，不保证返回顺序。客户端需要为 `session/revert` 这类等待人工确认或超时的请求放宽或取消客户端侧超时。

Daemon 通过 `jsonrpsee` 的 `RpcModule` 注册方法与订阅，在 Tokio 上运行，并将写会话、SQLite 查询和子进程操作交由 `spawn_blocking` 处理。每条连接由独立的读写任务并发派发请求，避免慢请求阻塞同一连接上的 `decision/answer` 或 `turn/cancel`，并经连接级单一写通道顺序写出响应与通知。由于 `jsonrpsee` 的 `Methods::raw_json_request` 不携带连接标识，连接层自行维护每条连接的已初始化标记与活跃订阅取消表（单连接订阅上限 64），在取消订阅或断线时中止转发任务并释放接收端，触发 `SubscriptionSink` 清理。

## 握手

连接后的第一个请求必须是 `initialize`：

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"client":{"name":"praxis-tui","version":"0.8.1"},"build":"<构建标识>"}}
```

`build` 对 Rust 客户端必填、对外部客户端可选（省略时 `build_match` 为 `true`）。构建标识由编译期源码信息确定，不依赖本地可执行文件的 inode 或修改时间，因此跨机器通过 SSH 连接同一源码构建时可以准确匹配。

返回结果为 `{"protocol":2,"version":"0.8.1","build":"<构建标识>","build_match":true,"pid":1234}`（`PROTOCOL_VERSION = 2`，当前 Schema 导出 173 个方法与 11 个订阅）。`protocol` 不一致时客户端报错断开；`build_match` 为 `false` 时，本机客户端在空闲时按规则重启旧后台，远程客户端仅提示版本不一致并继续工作。在 `initialize` 之前调用任何其他方法返回 `-32600`（Invalid Request）。

## 方法

方法和订阅在 `crates/praxis-daemon/src/rpc/server.rs` 注册，入口先依据传输层认证上下文解析 `praxis_policy::identity::Principal`（`Owner { device }`、`Bridge(Origin)` 或 `Agent { session, mcp }`）并执行 `Principal::permits_rpc` 白名单/黑名单校验，再进入方法处理器。运行 `praxis daemon schema` 查看当前构建导出的完整接口。方法名按领域分组，参数与结果沿用 [Daemon](daemon.md)、[Bridge](bridge.md)、[Agents](agents.md) 和 [Orchestration](orchestration.md) 中的命名。

对话、工作区、配置、事件查询与会话管理方法接受可选的 `origin` 并按 [Bridge 信任模型](bridge.md#信任模型) 校验（`check_origin` / `authorize_session`）：

- `Principal::Bridge` 在入口直接拦截`bot/delivery`、`agent/*`、`relay/manage` 及宿主内部协作方法（`session/inbox`、`session/enqueue`、`session/peers`、`session/peerStatus`、`session/send`、`session/peerCancel`、`session/peerControl`、`session/events`、`session/arm_auto`、`session/ask`、`session/questionReply`、`session/watch`、`session/cancelDelivery`）。
- 一律调用 `reject_remote` 拒绝远程 `origin` 的方法：`daemon/stop`、`daemon/logs`、`config/defaults`、`config/setDefault`、`models/images`、`auth/use`、`auth/logout`、`workspace/trust`（传入 `set` 时）、`workspace/create`、`workspace/fileWrite`、`workspace/gitAction`、`session/markRead`、`session/askUser`、`session/revertPreview`、`session/revertFork`、`session/redoPreview`、`session/redo`、`session/export`、`session/importPreview`、`session/import`、`external/list`、`external/read`、`external/import`、`memory/settings`、`memory/setSettings`、`ports/*`、`notify/send`、`decision/answer` 携带 `remember=true`，以及全部 `terminal/*`（`terminal/create`、`terminal/list`、`terminal/write`、`terminal/resize`、`terminal/close`、`terminal/subscribe`）。此外 `jobs/start` 对任何远程 `origin` 直接返回 `denied`，`workspace/complete` 对远程 `origin` 禁止绝对路径，`session/peerHistory` 对远程 `origin` 仅允许 `calls=true` 且不含 `full`、`diff`、`view` 的预览查询。
- 拒绝远程 `origin` 同时传入 `caller`（`reject_remote_caller`）的方法：`schedule/add`、`schedule/update`、`schedule/list`、`schedule/runs`、`schedule/remove`、`jobs/list`、`jobs/get`、`jobs/read`、`jobs/stop`、`artifacts/list`、`artifacts/get`、`artifacts/read`、`session/webSearches`、`ui/panels`。
- `daemon/status` 需要 `read` 权限；`daemon/status` 带 `origin` 时会话、计数与用量只覆盖已放行项目。
- `session/revert`、`session/discard` 与 `session/archive` 需要 `control` 权限；`session/create` 请求 `backend="acp"` 或 `profile` 时需要 `control` 权限，普通原生会话需要 `message` 权限；`session/fork` 需要 `message` 权限（指定 `turn_id` 时还需 `read`）；`session/handoff` 需要 `message` 与 `read` 权限；`session/handoffRead` 需要 `read` 权限；`auth/status` 需要 `read` 权限；`forum/list` 与 `forum/get` 需要 `read` 权限并按已放行工作区过滤，`forum/post` 与 `forum/reply` 需要 `message` 权限（对远程 `origin` 强制归属为 `author_kind = "user"`、`author_session_id = null`、`author_name = "<channel>:<user>"` 并校验关联工作区），`forum/update` 与 `forum/delete` 需要 `control` 权限。
- 带 `origin` 的请求一律使用 Daemon 启动时的配置，传入 `config`、`base_url`、`env` 或 `state_dir_cli` 返回 `denied`；`models/list`、`config/show`、`skills/list`、`skills/read`、`mcp/list`、`doctor/run`、`agents/profiles` 带 `origin` 时必须传入已放行的 `workspace`（省略返回 `invalid`，未放行返回 `denied`）。远程请求的拒绝信息不含路径，路径不存在与未放行返回同一个 `denied`。
- `turn/start`、`inbox/queue`、`inbox/inject`、`inbox/steer`、`inbox/redirect` 接受可选的 `client_msg_id`；需要加载配置的方法接受可选的 `config?`。
- 启用 `deny_unknown_fields` 的参数结构包括：`inbox/move`、`session/enqueue`、`session/handoff`、`session/handoffRead`、`session/askUser`、`agent/spawn`、`agents/profiles`、`agent/list`、`agent/status`、`agent/send`、`agent/cancel`、`agent/wait`、`agent/events`、`session/peers`、`session/peerStatus`、`session/peerHistory`、`session/callOutput`、`session/send`、`session/ask`、`session/questionReply`、`session/events`、`session/cancelDelivery`、`session/peerCancel`、`session/peerControl`、`session/watch`、`workspace/gitStatus`、`workspace/gitAction`（展平枚举 `GitAction`）、`skills/read`、`terminal/*`（`create`、`list`、`write`、`resize`、`close`、`subscribe`）、`web/search`、`web/fetch`、`web/scrape`、`web/map`、`web/crawl`。其中除 `inbox/move`、`session/handoff`、`session/handoffRead`、`session/peerHistory`、`session/callOutput`、`workspace/gitStatus`、`workspace/gitAction`、`agents/profiles`、`skills/read`、`session/askUser`、`terminal/*` 与 `web/*` 在 schema 中声明可选 `origin`（`workspace/gitAction`、`session/askUser` 与 `terminal/*` 仍由处理器 `reject_remote` 拒绝远程来源）外，其余均不接受 `origin`，传入多余字段会报 `-32602` 参数错误，不会静默退化为本机调用。

会话、快照、产物、回调、通知、问题与待决定事项编号均使用小写连字符 UUID（UUID v4）。

| 方法 | 参数 | 结果 |
| --- | --- | --- |
| `initialize` | `client: {name, version}`、`build?`、`surface?: {kind, url?}` | `{protocol, version, build, build_match, pid}` |
| `turn/start` | `workspace`、`turn`、`session_id?`、`model?`、`effort?`、`base_url?`、`config?`、`origin?`、`client_msg_id?`、`images?` | `{session_id, turn_id, created, model, effort, name, duplicate?}`，受理后立即返回。`name` 是会话绰号，没有则为 null；`Message` 需 `message`，其他 `TurnOp`（含 `Distill { goal, global }`）需 `control` |
| `turn/cancel` | `session_id`、`turn_id?`、`origin?` | `{turn_id}`，需 `message` |
| `inbox/queue` | `session_id`、`text`、`replaces?`、`preserve_paused?`、`replace_images?`、`images?`、`workspace?`、`model?`、`base_url?`、`config?`、`origin?`、`client_msg_id?` | `{seq, turn_id?, replaces?, duplicate?}`，需 `message` |
| `inbox/inject` | 同 `inbox/queue`（`InboxQueueParams`） | `{seq, turn_id?, replaces?, duplicate?}`，需 `message`。若当前回合可插话（`steerable` 且无待决审批）直接注入当前回合并返回 `turn_id`，否则入队注入缓冲 |
| `inbox/steer` | `session_id`、`text`、`turn_id?`、`replaces?`、`replace_images?`、`images?`、`origin?`、`client_msg_id?` | `{seq, turn_id, retained, replaces?, duplicate?}`，需 `message` |
| `inbox/redirect` | `session_id`、`text`、`turn_id?`、`replaces?`、`replace_images?`、`images?`、`origin?`、`client_msg_id?` | `{seq, turn_id, replaces?, duplicate?}`，需 `message` |
| `inbox/move` | `session_id`、`seq`、`before?`、`workspace?`、`origin?` | `SessionPendingResult`（`{session_id, paused, pending}`），需 `message`；`deny_unknown_fields` |
| `inbox/pause`、`inbox/resume` | `session_id`、`workspace?`、`config?`、`origin?` | `SessionPendingResult`，需 `message`。复用 `SessionIdParams`，这两个操作不读取 `config`。 |
| `inbox/dismiss` | `session_id`、`seq`、`workspace?`、`origin?` | `{seq}`，需 `message`；待交付项若来自跨会话或定时任务（`from` 非空）返回 `denied` |
| `inbox/delivery` | `session_id`、`seq`、`workspace?`、`origin?` | `AgentSendResult`（`{session_id, seq, duplicate, state, turn_id, replaced_by}`），需 `read`；`state` 取 `delivered`、`replaced`、`cancelled`、`delivering`、`paused`、`queued`、`retained` |
| `session/inbox` | `session_id`、`target`、`operation`（`list` \| `edit` \| `move` \| `remove`） | `SessionPendingResult`，供发送方查看或管理自己发给目标会话的待交付消息（无 `origin`） |
| `session/cancelDelivery` | `session_id`、`target`、`seq` | `AgentSendResult`，仅原发送方（`from == session_id`）可撤回；`deny_unknown_fields`，无 `origin` |
| `control/apply` | `session_id`、`control`（`ControlOp`，含模型/强度、目标、自主模式、上下文控制、`reload`、`set_todo`、`set_mode`、`set_acp_config`）、`workspace?`、`base_url?`、`config?`、`origin?` | `{report}`，需 `control` |
| `decision/get` | `session_id`、`decision_id`、`origin?` | `{resolution}`，查询指定待决定事项是否已结案及结论，需 `decide` |
| `decision/answer` | `session_id`、`decision_id`、`accepted`、`remember?`（仅 Owner 可用，远程 `origin` 拒绝；同意 `escalate` 时记住本会话的解释器和完整命令）、`answers?`（每题 `{choices: [string], text?: string, values?: object}`）、`origin?` | `{resolved}`，需 `decide`。计划审批中指定权限预设还需 `control`，沿用会话权限无需额外授权。先检查 `is_pending`，非待决直接返回 `already_resolved`；对 `accepted=true` 且含 `type:"form"` 的提问在消费待决项前预校验 `answers`（长度、必填、`text`/`number`/`select` 类型与合法选项），不合法返回 `invalid` 且保持待决状态 |
| `relay/manage` | `op`（`list` \| `pair` \| `poll` \| `confirm` \| `cancel` \| `revoke`）及相关字段 | 仅限 Owner：列出 Relay 站点与已配对设备、为发起连接签发一次性配对邀请并核对指纹，或跨全部站点撤销设备 |
| `bot/delivery` | 管理操作 `identity`、`grant`、`grants`、`revoke`、`bind` 或[投递与查询](python.md#跨主机投递与查询)中的 `op` 及相关字段 | 仅限 Owner：跨主机 Bot 投递密钥查询、目标授权与级联撤销、绑定、任务投递与状态查询 |
| `session/review` | `session_id`、`turn_id`、`version`、`note`、`origin?` | 需 `message`。向指定版本的差异追加非空意见，快照失效后需先重新查看差异 |
| `tasks/list` | `id?`、`assignee?`、`parent_id?`、`status?`、`origin?` | 返回本机共享的 `tasks`，过滤条件取交集。`self` 表示调用者。工作区 Bot 及其子代理只看创建者或负责人属于该精确工作区的任务。远程需要 `read` |
| `tasks/change` | `action`、`id?`、`title?`、`notes?`、`assignee?`、`parent_id?`、`start_date?`、`due_date?`、`status?`、`version?`、`client_msg_id?`、`origin?` | `create`、`claim`、`assign` 或 `update`，返回最新 `SharedTask`。日期按 `YYYY-MM-DD`，空字符串清除。认领和版本检查在同一写事务内完成。远程需要 `control` |
| `bot/templates` | `origin?` | 返回与 Web 共用的 26 个内置模板，远程需要 `read` |
| `bot/create` | `name`、`instructions?`、`workspace?`、`origin?`、`client_msg_id?` | 省略目录创建全局 Bot，传入 `workspace/list` 中的目录创建工作区 Bot。返回 `SessionCreateResult`，含 `session_id` 和实际运行目录 `workspace`。名称须唯一、非空且为单行。省略职责时默认为空字符串。远程创建需 `control` 和已授权目录 |
| `bot/update` | `session_id`、`name`、`instructions`、`origin?` | 返回 `{}`。同时替换名称与职责，保留范围与目录。目标不存在或为普通 Chat 时返回 `not_found`。远程修改需 `control` 和目标目录授权 |
| `session/create` | `workspace`、`model?`、`effort?`、`base_url?`、`config?`、`backend?`、`profile?`、`worktree?`、`branch?`、`origin?` | `{session_id, model, effort, name, backend?, backend_profile?, workspace?, branch?}`，原生会话需 `message`，请求 `backend="acp"` 或 `profile` 需 `control`。`name` 是创建时分配的绰号，没有则为 null |
| `session/revert` | `session_id`、`workspace?`、`config?`、`origin?` | 写入 `decision_opened` 后挂起等待回答或超时，完成后返回 `{text}`，需 `control` |
| `session/revertPreview`、`session/revertFork` | `session_id`、`turn_id`、`workspace?`、`origin?` | `reject_remote`；按指定回合预览文件撤销差异（`session/revertPreview`）或撤销并从该点分叉新会话（`session/revertFork`） |
| `session/redoPreview`、`session/redo` | `session_id`、`workspace?`、`origin?` | `reject_remote`；预览或重做此前撤销的工作区文件状态（`workspace_redo`） |
| `session/fork` | `session_id`、`turn_id?`、`boundary?`（`before` \| `after`）、`prompt?`、`name?`、`by_model?`、`btw_turns?`（`[{question, answer}]`）、`workspace?`、`config?`、`origin?` | `{turn_id, boundary, through_seq, draft, session_id}`，需 `message`（传 `turn_id` 时还需 `read`）。`boundary` 须配 `turn_id`、`turn_id` 与 `btw_turns` 互斥、`boundary="before"` 与 `prompt` 互斥；`draft`（`{content, images}`）仅在 `boundary="before"` 时返回 |
| `session/handoff` | `session_id`、`through_seq?`、`before?`（0..=100，默认 20）、`after?`（0..=100，默认 20）、`files?`、`format?`（`prompt` \| `bundle`）、`note?`、`origin?` | `HandoffResult`（`handoff_id`、`session_id`、`workspace`、`workspace_label`、`through_seq`、`before`、`after`、`format`、`history_command`、`prompt`、`artifacts: [ArtifactInfo]`、`created_at`）。需 `message` 与 `read` 权限，`deny_unknown_fields`；`files` 复用 `resolve_workspace_file` 边界校验与 `MAX_FILE_RPC_BYTES` 限制（open 前 stat 防 FIFO 阻塞），`format=prompt` 拒绝 `files`，`bundle` 时将文件快照归档为不可变产物；生成的 `prompt` 以纯 shell CLI 指针为主（无需 Python） |
| `session/handoffRead` | `handoff_id`、`session_id?`、`origin?` | `HandoffResult`（只读）。需 `read` 权限，`deny_unknown_fields`；传入 `session_id` 且与快照归属不符时返回 `not_found` |
| `session/enqueue` | `session_id`、`op`（`TurnOp`） | `{}`。在活动回合后排队 `TurnOp`；`deny_unknown_fields`，无 `origin` |
| `session/arm_auto` | `session_id`、`workspace?`、`config?`、`origin?` | `{}`。启用自动回合截止时间（处理器未校验 `origin`） |
| `session/btw` | `session_id`、`question`、`history?`（`[{question, answer}]`）、`request_id?`、`workspace?`、`config?`、`origin?` | `{text}`。一次性旁路多轮对话：只读打开会话不占写锁，不写入历史，只写一条 `purpose` 为 `btw` 的 `model_usage`；按 `(session_id, request_id)` 隔离取消（同键重发会取消旧请求）；需要 `read` 与 `message` 权限 |
| `session/rewrite` | `session_id`、`model`、`instructions`、`text`、`request_id`、`context?`、`workspace?`、`config?`、`origin?` | 返回 `{text, sources}`，其中 `sources` 为参考消息和读取记录的字符串列表。省略 `context` 或传 `draft` 时只改原文。`session` 附带目标、待办和最近消息。`workspace` 还允许按需检索本会话、查找文件和读取工作区文本。只记录 `rewrite` 用量，不修改会话模型。需要 `read` 和 `message` 权限。用 `session/btwCancel` 传入相同的会话和请求 ID 取消。 |
| `session/btwCancel` | `session_id`、`request_id?`、`workspace?`、`config?`、`origin?` | `{}`，按 `(session_id, request_id)`（省略 `request_id` 时取消该会话全部）取消进行中的 `session/btw`、`session/btwSubscribe` 或 `session/rewrite`，需 `read` 与 `message` |
| `sessions/list` | `workspace?`、`all?`、`include_archived?`、`config?`、`origin?` | `{sessions: [...]}`，含 `own_cost_usd`、`first_unread_seq`、`unread_count`、`session_id`、`workspace`、`project`、`last_seq`、`last_activity_at?`、`state`、`turn_id`、`pending`、`parent`、`name`、`manual_name`、`group`、`title`、`failed`、`children`、`waiting`、`depth`、`unattended`、`limited`、`blocked?: {reason, category?}`、`backend?`、`backend_profile?`、`archived_at?`、`bot_scope?`、`bot_instructions?`。`manual_name` 为真时，显示标题优先使用 `name`，动态 `title` 仍会更新。`last_activity_at` 是最近一次非空助手回复的 Unix 时间戳（秒），排除压缩回合。没有回复时使用最近一条用户消息的时间，无可用时间时省略。`last_seq` 只在会话内递增。`bot_instructions` 存在且非 `null` 时属于 Bot，空字符串也算。`bot_scope` 为 `global` 或 `workspace`，普通 Chat 省略该字段。工作区 Bot 列表需按 `workspace` 精确匹配。`include_archived` 默认为 `false`（隐藏已归档会话）；`all` 不为真且无 `origin` 时 `workspace` 必填；传入的 `workspace` 先解析成 `project` 再过滤，远程无 `workspace` 时按已放行项目过滤，且远程请求的 `first_unread_seq` 固定为 `null`、`unread_count` 固定为 `0` |
| `session/markRead` | `session_id`、`through_seq`、`origin?` | `{first_unread_seq, unread_count}`；`reject_remote`。单调推进 `sessions.read_through`（钳制在 `MAX(seq)` 内），统计未读非压缩终态回合 |
| `session/show`、`session/usage`、`session/context`、`session/reply`、`session/pending` | `session_id`、`workspace?`、`config?`、`origin?` | 需 `read`；`session/show` 带 `origin` 时按是否具备 `control` 区分视图，并含 `context_window`；`session/pending` 返回 `{session_id, paused, pending}`，收件箱条目含 `order_seq`、`retained`、`sender_managed`、`from?`、`from_name?`、`can_route` 和可选 `images` 引用 |
| `session/diff` | `session_id`、`from_turn`、`to_turn?`、`path?`、`workspace?`、`config?`、`origin?` | 回合区间 diff 对象，需 `read` |
| `session/recap`、`session/compactions` | `session_id`、`workspace?`、`config?`、`origin?` | JSON 对象数组，需 `read` |
| `session/worktree` | `session_id`、`workspace?`、`config?`、`origin?` | worktree 详情对象，需 `read` |
| `session/search` | `query?`（有过滤条件时可省略）、`scope?`（`{session_id?, session_ids?, project?, workspace?, include_bots?, group?}`，`session_ids` 在分页前限定多个完整会话 ID，空数组无命中，`workspace` 精确匹配，`include_bots` 默认 `true`）、`kinds?`、`before?`（全局 `cursor`）、`limit?`（1..=100）、`exclude?`、`since?`、`until?`、`sort?`（`recent` \| `relevance`）、`origin?` | `{items: [{project, session_id, name, turn_id, seq, cursor, at, kind, snippet, match_ranges, score?}], next_before}`，需 `read`；`kinds` 可选 `title`、`question`、`answer`、`report`、`error`、`tool`、`output`；远程无已放行项目返回 `denied`；不触发 `read_result` |
| `session/blob` | `session_id`、`sha256`、`origin?` | `{mime, data}`：该会话 `user_message` 或待交付收件箱引用的图片，`data` 为 base64；没有返回 `not_found`；需 `read` |
| `session/uploadWrite`、`session/uploadStatus` | `session_id`、`upload_id`、`name`、`offset?`、`data?`、`origin?` | 分片断点续传写入（`session/uploadWrite`，单分片受 `MAX_UPLOAD_CHUNK_BYTES` 约束）与已上传字节查询（`session/uploadStatus`），需 `message` |
| `session/historyPage` | `session_id`、`outline?`、`timeline?`、`before?`、`limit`（`> 0`）、`turn_id?`、`origin?` | 从最新向前取 `seq < before` 的一页，按时间正序返回 `{events, has_more}`，需 `read`。默认只含用户消息、执行结果和回合终态。普通分页传 `timeline=true` 时还会返回回合开始、执行开始、工作区变更、有 `first_token_ms` 的 `purpose=turn` 用量事件及 ACP 时间线事件。指定 `turn_id` 时只含该轮模型输出和终态；`outline` 为真时只返回已完成回复并跳过压缩回合 |
| `session/historyAround` | `session_id`、`seq`（`>= 1`）、`before?`（0..=100，默认 20）、`after?`（0..=100，默认 20）、`origin?` | `{session_id, center_seq, events, links, before_truncated, after_truncated}`，需 `read`。`links` 含中心事件在同一会话中的关联记录 `{relation, seq, kind}`，按序号回读。每次最多返回 32 条反向引用和 32 条执行关联，滚动窗口截断标记只适用于 `events` |
| `session/history` | `session_id`、`after`（`>= 0`）、`limit?`（`>= 0`）、`origin?` | `{events: [...]}`，每项含 `seq`、`cursor`、`at`、`turn_id`、`kind`、`payload`，需 `read` |
| `session/callOutput` | `session_id`、`seq`、`offset?`、`contains?`、`limit?`（默认 50）、`tail?`、`origin?` | `{lines, nextOffset, eof}`，分页读取 `execution_finished` 归档输出；需 `read`，`deny_unknown_fields` |
| `session/export` | `session_id`、`output`、`include_artifacts?`、`through_turn?`、`workspace?`、`origin?` | `SessionExportResult`（见下文[会话导出与导入](#会话导出与导入)）；`reject_remote` |
| `session/importPreview` | `source`、`workspace`、`origin?` | `SessionImportPreviewResult`（无副作用预演）；`reject_remote` |
| `session/import` | `source`、`workspace`、`origin?` | `SessionImportResult`；`reject_remote` |
| `session/resolve` | `reference`、`origin?` | `{session_id}`，需 `read` |
| `session/name` | `session_id`、`name`、`origin?` | `{name}`，需 `control` |
| `session/archive` | `session_id`、`archived`、`origin?` | `{archived, archived_at?}`：归档（`archived=true`）或取消归档（`archived=false`）会话，需 `control` |
| `session/discard` | `session_id`、`workspace?`、`config?`、`origin?` | `{discarded}`：会话从没收到过用户消息且没在运行时删除它及其记录，否则不做任何事；需 `control` |
| `session/watches` | `session_id`、`origin?` | `{watches: [{id, target, on_kinds, wake, once, source_id?, prompt?, scoped, inject}]}`，需 `read` |
| `session/watch` | `session_id`、`target`、`on`、`wake?`、`once?`、`source_id?`、`prompt?`、`inject?` | `{watch_id}`，供宿主登记回调（见下文[观察回调与持久作业](#观察回调与持久作业)）；`deny_unknown_fields`，无 `origin` |
| `session/unwatch` | `session_id`、`watch?`、`target?`、`origin?` | `{}`。传 `watch` 删除单条回调（旧版或 W2）；仅传 `target` 只清除旧版 `scoped=0` 回调；带 `origin` 时需 `control` |
| `schedule/add` | `session_id`、`prompt`、`kind`（`at` \| `every` \| `cron`）、`spec`、`caller?`、`origin?` | `{id, session_id, prompt, kind, spec, next_at, created_by, created_at}`；远程需 `control` 且禁传 `caller` |
| `schedule/update` | `id`、`version`、更新字段、`origin?` | 按乐观锁版本原子更新定时任务，版本不匹配返回冲突 |
| `schedule/list` | `session_id?`、`caller?`、`origin?` | `{schedules: [...]}`；远程需 `read` 且禁传 `caller`（省略 `session_id` 时仅返回已放行项目） |
| `schedule/runs` | `schedule_id?`、`session_id?`、`caller?`、`before?`、`limit?`、`origin?` | `{items: [{id, schedule_id, session_id, prompt, scheduled_at, queued_at, seq, delivered_at, turn_id, status, result, elapsed_seconds, tokens, cost_usd}], next_before}`；远程查询需 `read` 且必须指定获准的 `session_id`。区分入队时间（`queued_at`）、实际交付（`delivered_at`/`turn_id`）与回合结果（`status` 取 `queued`/`retained`/`running`/`finished`/`failed`/`cancelled`） |
| `schedule/remove` | `id`、`caller?`、`origin?` | `{}`；远程需对应任务所属项目的 `control` 权限且禁传 `caller` |
| `schedule/cancelWait` | `session_id`、`caller?`、`origin?` | 取消指定会话待触发的系统等待/限流恢复唤醒（`quota-park`），远程需 `control` 且禁传 `caller` |
| `jobs/start` | `session_id`、`turn_id`、`command`、`name?`、`wake?`、`caller?`、`origin?` | `JobInfo`（见下文[观察回调与持久作业](#观察回调与持久作业)）；拒绝远程 `origin`；非空 `caller` 必须等于目标会话 |
| `jobs/list` | `session_id?`、`state?`、`caller?`、`origin?` | `{jobs: [JobInfo]}`；远程需 `read` 且禁传 `caller`，省略 `session_id` 时按已放行项目过滤 |
| `jobs/get` | `job_id`（ID 或 `session_id` 作用域内唯一名称）、`session_id?`、`caller?`、`origin?` | `JobInfo`；远程需 `read` 且禁传 `caller`，按作业所属会话校验 |
| `jobs/read` | `job_id`、`offset?`（默认 `0`）、`limit?`（默认 8 KiB、上限 64 KiB）、`tail_bytes?`、`caller?`、`origin?` | `{text, nextOffset, eof, state, exitCode, running, capped}`；远程需 `read` 且禁传 `caller`。`tail_bytes` 与非零 `offset` 互斥，必须为正数；`exitCode` 可为 `null`；`tail_bytes` 越过 UTF-8 多字节字符开头时跳过前导续字节 |
| `jobs/stop` | `job_id`、`stopped_by?`、`caller?`、`origin?` | `JobInfo`；远程需 `control` 且禁传 `caller`。置 `state="stopped"`、`stopped_by` 与 `wake_status="skipped"`，发射 `job_exited`，并抑制所有者 `wake=true` W2 唤醒 |
| `artifacts/list` | `session_id`、`turn_id?`、`caller?`、`origin?` | `{artifacts: [ArtifactInfo]}`（仅元数据：`id`、`session_id`、`turn_id?`、`name?`、`mime?`、`size`、`sha256?`、`created_at?`）；远程需 `read` 且禁传 `caller` |
| `artifacts/get` | `ref`、`session_id?`、`caller?`、`origin?` | `ArtifactInfo`（仅元数据）；远程需 `read` 且禁传 `caller`，跨会话 ID 歧义时远程返回 `invalid` 且不泄漏候选会话 ID |
| `artifacts/read` | `ref`、`session_id?`、`offset?`、`limit?`（默认与上限 64 KiB）、`caller?`、`origin?` | `{id, session_id, name?, mime?, size, sha256?, data, nextOffset, eof, capped}`，`data` 为 base64 原始字节；远程需 `read` 且禁传 `caller` |
| `session/webSearches` | `session_id`、`before?`、`limit?`（默认 20、上限 100）、`caller?`、`origin?` | `{items: [{seq, at, ok, event: WebSearchEvent}], has_more, next_before?}`（按 `seq` 降序分页读取 `web_search_result`/`web_search_failed`）；远程需 `read` 且禁传 `caller` |
| `web/search` | `workspace`、`query`、`limit?`（默认 5、上限 20）、`backend?`、`session_id?`、`origin?` | `WebSearchRpcResult`（`{ok, backend, query, call_id, results, citations, provider_executed, error?, session_id?}`）；`deny_unknown_fields`，远程需 `read` 且校验已放行 `workspace`（带 `session_id` 时同步 `authorize_session`），遵循 `[web].mode` 与不静默回退 |
| `web/fetch` | `workspace`、`url`、`raw?`、`session_id?`、`origin?` | `WebFetchResult`（`{ok, url, status?, content_type?, text?, output_id?, truncated, error?}`）；`deny_unknown_fields`，远程需 `read`；带 `session_id` 时归档完整正文并返 `output_id`（可经 `artifacts/read` 分页读取），HTTP ≥ 400 或不可读返回 `ok=false` 与 `error` |
| `web/scrape` | `workspace`、`url`、`formats?`、`only_main_content?`、`include_tags?`、`exclude_tags?`、`max_length?`、`backend?`、`session_id?`、`origin?` | `WebScrapeResult`；`deny_unknown_fields`，远程需 `read`，复用宿主本地与 CRW/Firecrawl MCP 抓取逻辑，带 `session_id` 时归档并返回 `output_id` |
| `web/map` | `workspace`、`url`、`search?`、`limit?`（默认 100、上限 500）、`include_paths?`、`exclude_paths?`、`backend?`、`session_id?`、`origin?` | `WebMapResult`；`deny_unknown_fields`，远程需 `read`，返回规范化同源链接列表 |
| `web/crawl` | `workspace`、`url?`、`job_id?`、`limit?`、`max_depth?`、`include_paths?`、`exclude_paths?`、`backend?`、`session_id?`、`origin?` | `WebCrawlResult`；`deny_unknown_fields`，传 `job_id` 查询状态需 `read`、传 `url` 启动新爬取需 `message`（二者互斥且必传其一），MCP 透传不静默回退，带 `session_id` 时归档完整结果并返 `output_id` |
| `ui/panels` | `session_id`、`caller?`、`origin?` | `{panels: [{id, session_id, turn_id, key?, title, body, actions: [{name, label, kind?}], revision, updated_at}]}`（按首次出现顺序返回每块面板 `id` 的最新持久化状态）；远程需 `read` 且禁传 `caller` |
| `session/worktreeRemove` | `session_id`、`force?`、`origin?` | `{}`，需 `control`。有活动回合或撤销，或有 `starting`/`running` 持久作业占用该 worktree（`cwd` 在其根目录下）时返回 `busy`；有未提交改动或未合并提交时须 `force=true` 否则返回 `invalid`；删除后保留分支、会话保持只读可查 |
| `session/peers` | `session_id` | `{sessions: [...]}`，包含 `is_bot` 和 `bot_scope`。调用者为工作区 Bot 时仅返回同一工作目录的会话。`deny_unknown_fields`，无 `origin` |
| `session/peerStatus` | `session_id`、`target` | `{session}`，运行时含 `session.progress`；`deny_unknown_fields`，无 `origin` |
| `session/peerHistory` | `session_id`、`target`、`after?`、`before?`、`limit`、`calls`、`view?`、`failed?`、`diff?`、`turn_id?`、`full?`、`origin?` | 按 seq 升序的事件数组，最多 100 条；`calls=true` 仅列已完成工具调用，`failed` 按成败过滤，`diff` 返回回合区间 diff，`view` 支持 `worktree` 等归档视图。远程 `origin` 仅允许 `calls=true && !full && diff/view` 为空并需对双方有 `read` 权限；`deny_unknown_fields` |
| `session/send` | `session_id`、`target`、`text`、`how`、`notify?`、`turn_id?` | `AgentSendResult`（`{session_id, seq, duplicate, state, turn_id, replaced_by}`）；`deny_unknown_fields`，无 `origin` |
| `session/questionReply` | `session_id`、`question_id`、`text` | `{}`。调用方须为被提问会话，二次回答返回 `already_resolved`；`deny_unknown_fields`，无 `origin` |
| `session/askUser` | `session_id`、`questions`、`workspace?`、`origin?` | `{accepted, answers?}`，通过前端界面向本机用户呈现结构化提问并等待答复（连接断开按拒绝取消）；`reject_remote`、`deny_unknown_fields` |
| `session/peerCancel` | `session_id`、`target`、`turn_id?` | `{}`；`deny_unknown_fields`，无 `origin` |
| `session/peerControl` | `session_id`、`target`、`control` | `{report}`；`deny_unknown_fields`，无 `origin` |
| `agent/spawn` | `session_id`、`turn_id`、`prompt`、`name?`、`model?`、`effort?`、`detach?`、`notify?`、`worktree?`、`group?` | `{session_id}`。`worktree` 为真时在 `state/worktrees/<子会话 ID>` 建分支 `praxis/<名字/绰号/ID 前 8 位>`，非 git 仓库返回 `invalid`；`group` 已存在时调用方须是其创建者或成员，否则返回 `denied`；`deny_unknown_fields`，无 `origin` |
| `agent/list` | `session_id` | `{agents: [...]}`；`deny_unknown_fields`，无 `origin` |
| `agent/status` | `session_id`、`target` | `{agent}`；`deny_unknown_fields`，无 `origin` |
| `agent/reuse` | `session_id`、`target`、`prompt`、`turn_id?`、`notify?` | 复用已存在的空闲子会话继续执行新任务，返回 `{session_id}`；无 `origin` |
| `agent/send` | `session_id`、`target`、`text`、`how`、`notify?`、`turn_id?` | `AgentSendResult`；`deny_unknown_fields`，无 `origin` |
| `agent/cancel` | `session_id`、`target`、`turn_id?` | `{}`；`deny_unknown_fields`，无 `origin` |
| `group/list` | `origin?` | `{groups: [{name, creator, members}]}`，需 `read`；远程只列出全部成员 `project` 均已放行的组（空组可见，成员工作区已删除的组不列出） |
| `group/get` | `name`、`session_id?`、`origin?` | `{name, creator}`。组不存在时以调用方为创建者新建（CLI 传空字符串）；远程须非空 `session_id`、调用方及已存在组全员均具备 `control` |
| `group/add` | `name`、`session`、`session_id?`、`origin?` | `{}`。组必须已存在；远程须非空 `session_id`，且调用方、目标会话与全员均具备 `control` |
| `group/members` | `name`、`session_id?`、`origin?` | `{members: [...]}`；远程须非空 `session_id`，且调用方与全员均具备 `read` |
| `group/send` | `name`、`to`、`text`、`how`、`notify?`、`session_id?`、`origin?` | `{sent: [{session_id, seq, duplicate?}]}`。`to` 取 `@all`、`@idle`、`@running` 或 `@<组名>`，跳过发送方自己；远程须非空 `session_id` 且全员具备 `control`，投递事件记录 `origin` |
| `group/cancel` | `name`、`session_id?`、`origin?` | `{cancelled}`。取消除调用方外所有成员的活动回合；远程须非空 `session_id` 且全员具备 `control` |
| `models/list` | `refresh?`、`workspace?`、`config?`、`origin?` | `{current, models, report}`，与 `praxis models --json` 兼容 |
| `workspace/list` | `origin?` | `{workspaces: [...]}`，本机受信任且目录仍存在的项目根路径；远程需 `read` |
| `workspace/trustDefault` | `set?`（`bool`），省略时读取 | `{trust_all}`。Owner 操作当前主机，单项决定优先 |
| `workspace/trust` | `workspace`、`set?`（`bool`）、`origin?` | `{trust, root}`（`trust` 取 `"trusted"`、`"untrusted"`、`"unset"` 或 `"changed"`），传 `set` 时 `reject_remote` |
| `workspace/create` | `path`、`origin?` | `reject_remote`；校验绝对路径并创建或登记新工作区目录 |
| `workspace/git` | `workspace`、`scope?`、`revision?`、`path?`、`origin?` | `{branch, commit, subject, added, removed}`，需 `read` |
| `workspace/gitStatus` | `workspace`、`origin?` | `{is_repo, branch, upstream, ahead, behind, head, subject, staged, unstaged, untracked, branches, commits, stashes}`，需 `read`；`deny_unknown_fields` |
| `workspace/gitAction` | `workspace`、`action`（`stage` \| `unstage` \| `commit` \| `pull` \| `push` \| `checkout` \| `discard` \| `stash` 等参数）、`origin?` | `{ok, stdout, stderr, summary}`；`reject_remote`，需工作区已受信任，`GitAction` 启用 `deny_unknown_fields` |
| `workspace/prStatus` | `workspace`、`branch?`、`origin?` | 查询当前工作区分支关联的 Pull Request 与检查状态，需 `read` |
| `workspace/prAction` | `workspace`、`action`（`failed_logs` \| `create` \| `merge`）、相关参数、`origin?` | `failed_logs` 需 `read`，`create` 与 `merge` 需 `control` |
| `workspace/diff` | `workspace`、`scope?`（`head` \| `staged` \| `unstaged` \| `untracked` \| `commit`）、`revision?`、`path?`、`origin?` | `{branch, base, target, files, remaining_bytes, diff, status}`（`status` 取 `"changes"`、`"clean"`、`"empty_repository"`、`"not_repository"`），需 `read` |
| `workspace/complete` | `workspace`、`prefix`、`recursive?`、`origin?` | `{entries: [...]}`，需 `read`；带 `origin` 时禁止绝对路径，目录不存在或解析到工作区外时都返回空列表 |
| `workspace/documentPreview` | `workspace`、`path`、`page`、`sheet?`、`column?`、`origin?` | 复用工作区文件读取授权与路径解析。`page` 从 1 起，Excel 的 `column` 从 0 起。返回 `pages` 和 PDF 的 `png` 或 Office 的 `content`。原件上限 128 MiB，响应上限 6 MiB |
| `workspace/fileRead` | `workspace`、`path`、`if_revision?`、`origin?` | `{path, revision, bytes_base64}` 或 `{path, revision, unchanged: true}`（`revision` 为原始字节 SHA-256 十六进制），需 `read`；仅接受工作区内规范解析后的普通文件，拒绝 `..`、绝对路径与越界符号链接，单次上限 `MAX_FILE_RPC_BYTES`（6 MiB，超限返回 `limit`） |
| `workspace/fileReadChunk` | `workspace`、`path`、`offset?`、`limit?`、`origin?` | 分片读取大文件原始字节（`limit` 须为正数，受 `MAX_FILE_READ_CHUNK_BYTES` 约束），需 `read` |
| `workspace/fileWrite` | `workspace`、`path`、`expected_revision?`（`null` 仅用于另存新文件）、`bytes_base64`、`origin?` | `{path, revision}`；首版带 `origin` 的写请求一律返回 `denied`。按目标路径进程内串行校验：更新模式核对磁盘版本并保留权限，不符返回 `conflict`；另存模式核对规范父目录仍在工作区内且拒绝覆盖已有文件（返回 `conflict`）。经同目录临时文件 `sync_all` 后原子替换，上限 `MAX_FILE_RPC_BYTES`（6 MiB） |
| `config/defaults` | `{}` | 读取当前 Daemon 的全局配置文件，返回 `model`、`effort`、`fallback`、`image`、各模型显式 `fast` 和 `timeouts`（毫秒） |
| `config/setDefault` | `change` | 每次更新一个字段，如 `{"change":{"image":"magpie/group/id"}}`。`model`、`image`、`effort` 传 `null` 清除。`fast` 传 `{model,enabled}`，`enabled` 为 `null` 时跟随供应商。`fallback` 为有序数组，`timeouts` 为超时字段与毫秒数的映射。返回更新后的全局配置 |
| `models/images` | `{}` | 按需合并本地和 Magpie 图片目录，返回完整 ID 数组，不调用生图接口 |
| `config/show` | `workspace?`、`config?`、`sources?`、`state_dir_cli?`、`env?`、`origin?` | `{fields, report}`，兼容 `praxis config show --json` |
| `skills/list` | `workspace?`、`config?`、`origin?` | 与 `praxis skills --json` 相同 |
| `skills/read` | `name`、`workspace?`、`config?`、`origin?` | `{name, description, source, content}`，受 `check_config_query` 约束（远程需传已放行 `workspace`），`deny_unknown_fields` |
| `mcp/list` | `workspace?`、`config?`、`origin?` | 与 `praxis mcp --json` 相同 |
| `mcp/tools` | `workspace`、`server`、`origin?` | 列出指定已启用 MCP 服务的工具定义，需 `read` |
| `doctor/run` | `workspace?`、`config?`、`session_id?`、`origin?` | 与 `praxis doctor --json` 相同 |
| `auth/status` | `config?`、`origin?` | `{providers: [{id, label, logged_in, account_id, accounts: [{name, active, account_id}]}], quotas: [QuotaSnapshot]}`，需 `read` |
| `auth/use`、`auth/logout` | `provider`、`account?`、`origin?` | `reject_remote`；切换指定 provider 的当前启用账户（`auth/use`）或移除已保存凭据（`auth/logout`） |
| `daemon/status` | `origin?`（远程需 `read`） | `{pid, version, build, build_match, started_at, uptime_ms, busy_ms, last_activity_at, process, counts, usage, sessions, bridges, logs}`；带 `origin` 时会话、计数与用量只覆盖已放行项目 |
| `daemon/logs` | `lines?`（默认 100、上限 10000）、`level?`、`bridge?`、`stderr?`、`grep?`、`exclude?`、`target?`、`since?`、`until?`、`origin?` | `{path, exists, lines}`；仅限本机调用（`reject_remote`） |
| `daemon/stop` | `origin?`（`reject_remote`） | `{}`，有活动工作时返回 `busy` |
| `terminal/create` | `workspace?`、`session_id?`、`cols?`、`rows?`、`title?`、`origin?` | `TerminalInfo`（`{terminal_id, session_id?, workspace, title, shell, cols, rows, alive, exit_code?}`）；`reject_remote`、`deny_unknown_fields`，需工作区已受信任 |
| `terminal/list` | `workspace?`、`origin?` | `{terminals: [TerminalInfo]}`；`reject_remote`、`deny_unknown_fields` |
| `terminal/write` | `terminal_id`、`data_base64`、`origin?` | `{}`；`reject_remote`、`deny_unknown_fields` |
| `terminal/resize` | `terminal_id`、`cols`、`rows`、`origin?` | `{}`；`reject_remote`、`deny_unknown_fields` |
| `terminal/close` | `terminal_id`、`origin?` | `{}`；`reject_remote`、`deny_unknown_fields` |
| `forum/list` | `category?`、`status?`、`tag?`、`workspace?`、`search?`、`limit?`、`offset?`、`origin?` | `{posts: [ForumPostSummary], total, categories}`，需 `read`；`status` 默认过滤掉 `archived`（传 `"all"` 含全部）；远程按已放行工作区过滤并校验传入 `workspace` |
| `forum/get` | `post_id`、`origin?` | `{post: ForumPostDetail, replies: [ForumReply]}`（支持唯一短前缀 ID），需 `read`；远程校验所属工作区已放行 |
| `forum/post` | `title`、`body`、`category?`、`tags?`、`workspace?`、`author_kind?`、`author_session_id?`、`author_name?`、`origin?` | `{post: ForumPostDetail}`，需 `message`；远程强制 `author_kind="user"`、`author_session_id=null`、`author_name="<channel>:<user>"` 并校验关联工作区 |
| `forum/reply` | `post_id`、`body`、`parent_reply_id?`、`author_kind?`、`author_session_id?`、`author_name?`、`origin?` | `{reply: ForumReply}`，需 `message`；远程校验原帖工作区并强制归属 `origin` 用户 |
| `forum/update` | `post_id`、`title?`、`body?`、`category?`、`tags?`、`pinned?`、`status?`、`origin?` | `{post: ForumPostDetail}`，需 `control` |
| `forum/delete` | `post_id`、`origin?` | `{deleted: bool}`，需 `control` |
| `forum/favorite` | `workspace`、`post_id`、`favorite`、`origin?` | 收藏或取消收藏论坛帖子，需对应工作区的 `message` 权限 |
| `memory/list`、`memory/get`、`memory/search`、`memory/create`、`memory/update`、`memory/delete`、`memory/digest`、`memory/settings`、`memory/setSettings` | 记忆范围、ID、查询、内容、模式（`auto`/`pinned`/`off`）与上限设置 | 远程读取与预览需 `read`，写入需 `control`，召回设置仅本地可用。管理 Route A Markdown 持久记忆、单条读取、FTS5 检索、召回设置变更与阶段提炼 |
| `ports/forward`、`ports/list`、`ports/get`、`ports/close`、`ports/tunnelWrite`、`ports/tunnelClose` | 端口、标签、转发 ID、连接 ID 与隧道帧 | `reject_remote`；管理本机回环端口登记、单条查询、Web 反向代理隧道写入与关闭 |
| `external/list`、`external/read`、`external/import` | `source`（`codex` \| `agy`）、会话 ID 与分页参数（`before?`、`limit?`） | `reject_remote`；列出、分页阅读或导入外部 Codex / Antigravity 会话（CLI `external open`/`resume` 分别调用 `external/read` 与 `external/import`） |
| `notify/send` | `url`（`http://` \| `https://`）、通知负载、`origin?` | `reject_remote`；向配置的 Webhook 地址发送外部推送通知（用于 Web 侧一键推送） |

`agent/spawn` 和各类 send 省略 `notify` 时自动提醒。成功的 `agent/wait` 和返回 `turn_finished` 的 `session/peerHistory` 会消费对应调用方的未交付自动提醒。显式 `true` 始终回传全文，`false` 关闭通知。

只读查询由 Daemon 在 `spawn_blocking` 中通过只读 SQLite WAL 连接（带 `busy_timeout`）执行，不等待会话写锁，因此会话忙碌时仍立即返回。除 `praxis exec --foreground`、本机 `daemon status` 与无 Daemon 运行时的本机 `doctor` 外，客户端不直接打开状态库文件，本机与远程经过同一条协议路径。

### Fast 与生图事件

`control/apply` 的 `control` 接受 `{"set_fast":true}`、`{"set_fast":false}` 或 `{"set_fast":null}`。依次表示开启、显式关闭、恢复继承。需要 `control` 权限，忙碌时与 `set_effort` 一样返回 `busy`。原生 `session/show.fast` 表示请求档位，`fast_override` 为布尔值或 `null`。模型设置变更后，订阅端收到 `model_settings_changed`，可刷新当前主机的 `session/show`。外部 ACP 的可选值以 `acp_config_options` 为准。

生图由回合内宿主操作 `images.generate` 发起。`artifact_added` 的 `generated_image=true` 表示可直接预览的生成结果，使用本会话的 `artifacts/read` 分片读取。`session/historyPage` 开启 `timeline` 后返回这些事件及带附件引用的原生 `model_output`。`model_usage.purpose=image` 单列生图用量，未知价格为 `null`，不更新聊天上下文和首 Token 延迟。

## 观察回调与持久作业

`session/watch` 区分两类持久化回调（保存在 `watches` 表）：

- 旧版会话对回调（`scoped = 0`）：未传 `source_id`、`prompt`，且 `on` 仅含 `turn_finished`、`turn_failed`、`decision_opened`。在同一 `(holder, target)` 上替换旧的 `scoped = 0` 记录。
- W2 独立作用域回调（`scoped = 1`）：传入非空 `source_id` 或 `prompt`，或 `on` 包含 `job_exited`、`agent_report`、`result_published`。每条独立存在、互不覆盖；`source_id` 按事件类型匹配（`job_exited`/`result_published` 匹配 `payload.id`，`agent_report` 匹配 `payload.turn_id` 或 `event.turn`，`decision_opened` 匹配 `payload.decision_id`，`turn_finished`/`turn_failed` 匹配 `event.turn`）。
- `wake = false` 的 W2 回调只向 `holder` 写入可重放的 `session_notice` 事件（`turn_id` 为 `"watch"`），不会唤醒或插队会话。
- `session/unwatch` 传 `watch` 时按 ID 删除单条回调（无论旧版或 W2）；仅传 `target` 时只清除 `(holder, target)` 上的旧版 `scoped = 0` 回调，不误删 W2 回调或停止作业。

持久作业（`JobInfo`）字段为 `id`、`session_id`、`turn_id`、`name?`、`command`、`cwd`、`state`（`starting`、`running`、`succeeded`、`failed`、`stopped`、`interrupted`）、`pid?`、`output_id`、`exit_code?`、`reason?`、`stopped_by?`、`wake`、`wake_status`（`none`、`pending`、`delivered`、`skipped`）、`wake_seq?`、`created_at`、`started_at?`、`ended_at?`、`running`。

- 作业自然结束（`succeeded` / `failed`）时发射 `job_exited` 事件（payload 含 `id`、`name`、`state`、`exitCode`、`reason`、`stoppedBy`、`wake`、`wakeStatus`、`ended_at`）。若 `job.wake = true`，直接唤醒（`deliver_job_wake`）与所有者自身 `wake = true` 的 W2 回调（`dispatch_scoped_watches`）共享同一个投递标识 `from = "job:<id>"` 与进程内 `wake_in_flight` 守卫，通过 `find_inbox_event_by_from` 去重并把匹配的 W2 `prompt` 合并到同一条唤醒消息中。
- `jobs/stop` 显式停止作业时，写入 `state = "stopped"`、`stopped_by`（缺省为 `origin:<channel>:<user>`、`model:<caller>` 或 `"user"`）和 `wake_status = "skipped"`，发射 `job_exited` 且不调用 `deliver_job_wake`。在 `dispatch_scoped_watches` 中，所有者对自身 `state = "stopped"` 的 `job_exited` 事件不触发 `wake = true` 的 W2 唤醒（`once=true` 且带 `source_id` 时删除该回调，否则推进 `last_cursor` 保留通配回调）；仅通知类（`wake = false`）回调与其他会话的回调照常触发。

## 会话导出与导入

`session/export`、`session/importPreview` 与 `session/import` 均对远程 `origin` 返回 `denied`（`reject_remote`），使用 `praxis-session-export` 格式（`version: 1`）的 JSON bundle：

- 只导出用户可读历史事件（如回合终态、`user_message`、`model_output`、`tool_images`、已配对的 `execution_started`/`execution_finished`、折叠/压缩、目标、待办、置顶、`artifact_added`、`result_published`、`agent_report`、`session_notice`、`ui_table`、`ui_panel`），剥离事件 `origin`，并保留原 `seq` 间隔以便折叠与压缩边界仍有效。
- 显式排除并在 `excluded` 中计数：`pending_decisions`、`active_jobs`、`pending_inbox`、`watches`、`schedules`、`permissions`（`mode_changed`/`sandbox_changed`）。不导出凭据、配置路径、原权限或运行中进程。
- RPC 省略 `include_artifacts` 时默认为 `false`。要在另一台机器打开图片和产物，请显式传 `true`，包内会以 base64 保存可达的附件。CLI 的 `praxis session <ID> export` 默认包含附件，可用 `--no-artifacts` 排除。
- 预览校验格式、版本和历史图片引用。导入时再核对附件字节与 SHA-256。未知顶层字段会被忽略并列入 `unknown_fields_ignored`。
- `session/importPreview` 无副作用返回统计、`source_workspace_available`、`excluded`、`sensitive_content_warning` 与 `unknown_fields_ignored`。
- `session/import` 生成全新 `session_id`、`snapshot_id` 与产物 ID，写入默认 `SessionConfig::default()`（并将 `read_through` 设为导入的最大 `seq`），不启动回合、不恢复权限、不修改目标工作区文件。

## 订阅

订阅通过 `jsonrpsee` 的订阅机制建立，返回一个订阅编号，后续推送经单向通知方法送达，取消订阅或断线即结束。

| 订阅方法 | 取消方法 | 参数 | 通知方法与 `params.result`（带 `type` 标签） |
| --- | --- | --- | --- |
| `session/subscribe` | `session/unsubscribe` | `session_id`、`after`（`>= 0`）、`snapshot_only?`、`origin?` | `session/notification`：`event`（`seq`、`cursor`、`at`、`turn_id`、`kind`、`payload`）、`delta`（`turn_id?`、`delta`）、`reasoning_delta`（`turn_id?`、`delta`）、`tool_call_started`（`turn_id?`）、`state`（`caught_up: true`、`busy`、`turn_id`、`model`、`effort`、`progress?`） |
| `models/fingerprint` | `models/fingerprintCancel` | `action`，见下文 | `models/fingerprintEvent`，推送 `library`、`acp_models`、`sample`、`result` 或 `error` |
| `session/btwSubscribe` | `session/btwUnsubscribe` | `session_id`、`question`、`history?`（`[{question, answer}]`）、`request_id?`、`workspace?`、`config?`、`origin?` | `session/btwNotification`（`SessionBtwNotification`）：`delta`（`request_id?`、`text`）、`reset`（`request_id?`）、`done`（`request_id?`、`text`）、`cancelled`（`request_id?`）、`error`（`request_id?`、`message`）。需 `read` 与 `message`；与 `session/btw` 共用 `(session_id, request_id)` 隔离取消（`Delta` 推送正文增量，`Reset` 表示重试前清空未提交输出且不向主历史写入 `model_retry`，`Done`/`Cancelled`/`Error` 结束本次流；取消订阅或断连即中止请求） |
| `events/watch` | `events/unwatch` | `after?`（默认 `0`）、`workspace?`、`origin?` | `events/notification`：`event`（`session_id`、`workspace`、`project`、`seq`、`cursor`、`at`、`turn_id`、`kind`、`payload`）、`state`（`caught_up: true`）。`workspace` 先解析成 `project` 后过滤 |
| `agent/events` | `agent/events/unwatch` | `session_id`、`target`、`after?` | `agent/events/notification`：格式同 `session/notification`（`deny_unknown_fields`，无 `origin`） |
| `session/events` | `session/events/unwatch` | `session_id`、`target`、`after?` | `session/events/notification`：格式同 `session/notification`（`deny_unknown_fields`，无 `origin`） |
| `agent/wait` | `agent/wait/unwait` | `session_id`、`session_ids`、`any?`、`timeout?` | `agent/wait/notification`：`event`、`done`（`finished`、`timed_out`，`finished[]` 含可选 `data`）（`deny_unknown_fields`，无 `origin`） |
| `session/ask` | `session/ask/unwait` | `session_id`、`target`、`text`、`timeout?` | `session/ask/notification`：`done`（`text`、`timed_out`）。不能向自身提问（返回 `invalid`）；问题无法开始新回合而滞留时直接删除孤立问题并返回 `limit` 或 `busy`；目标回合结束，或排队期间被改向、暂停、取消、放弃或触及上限时以原因文本结束等待（`deny_unknown_fields`，无 `origin`） |
| `group/wait` | `group/wait/unwait` | `name`、`any?`、`timeout?`、`session_id?`、`origin?` | `group/wait/notification`：`done`（`sessions`、`timed_out`）。`any` 为假时等到除调用方外全员空闲，为真时等到在场运行者任一结束；等待不包括调用方自身，远程调用须非空 `session_id`，且调用方与全组成员 `project` 具备 `read` 权限 |
| `terminal/subscribe` | `terminal/unsubscribe` | `terminal_id`、`origin?` | `terminal/output`：`{terminal_id, data_base64, replay, exited, exit_code?}`（`reject_remote`、`deny_unknown_fields`） |
| `ports/tunnel` | `ports/tunnelUnsubscribe` | `port_id`、`conn_id` 等隧道参数 | `ports/tunnelData`：向本机回环转发端口双向透传 HTTP/SSE/WebSocket 字节帧（配合 `ports/tunnelWrite` 与 `ports/tunnelClose` 使用，`reject_remote`） |

`models/fingerprint` 仅供本机和工作台使用。`action.type` 为 `update` 时刷新参考库并返回 `library`。`acp_models` 需要 `profile`，返回模型 ID 到名称的映射和当前选择。`detect` 需要原生 `model`，`acp` 需要 `profile` 和可选的 `model`。这两种检测都要求 `quick`，为 `true` 时采样一次，否则三次。每份样本只回传模型、数字计数、耗时、可选 token 数和截断状态。`result.decision` 为 `scored`、`partial`、`unscorable` 或 `not_model`，`matches` 为最多五个库内候选。订阅结束时关闭临时会话，断线不自动重新发题。

`session/subscribe` 在同一把锁内读取 `after` 之后的已提交事件、采集运行快照并注册实时接收端，确保衔接点不遗漏且增量不乱序。补读完毕后，在同一条 FIFO 通道中发出 `state`（`caught_up: true`），会话在回合完全收尾转为空闲时也会发出 `busy: false` 的 `state`，确保 `busy` 与 `turn_id` 严格对齐补读边界，`delta` 也不会乱序到 `model_output` 或终结事件之后。订阅在回合结束后持续保持，TUI 每个标签页只需维持一条订阅。

只需要当前进展的 Bridge 订阅时传 `{"session_id":"…","after":0,"snapshot_only":true}`（远端同时传 `origin`）。第一帧是 `state`。活动回合的 `progress`（`TurnProgress`）包含 `task?`、`turn_id`、`started_at`（整轮起点）、`phase_started_at`（当前阶段起点，两者均为 Unix 毫秒）、`phase`、`calls`、当前 `tool?`、`command?`、`execution_id?`、本回合的 `text` 与 `reasoning`，以及可选的：

- `progress`（`ProgressItem`）：`key?`、`label`、`current?`、`total?`、`execution_id?`、`updated_at`，由 `progress_updated` 更新；与当前 `view.execution_id` 不匹配的迟到更新会被忽略。
- `retry`（`RetryProgress`）：`attempt`、`max_attempts`、`delay_ms`、`retry_at?`（服务端 Unix 毫秒，由重试事件按 `now + delay_ms` 生成）、`error?`、`failover?`，在 `model_retry` 时写入并将 `phase` 置为 `"retrying"`、清空 `progress`，在 `model_output`、`execution_started` 或回合终结时清除。

`turn_started` 事件的 `payload.started_at` 与快照的整轮起点一致。同一阶段的连续增量沿用同一个阶段起点。重连时用快照替换旧内容，再追加后续增量。空闲时无 `progress` 字段。

`execution_started` 和 `execution_finished` 的 payload 携带工具名、命令和执行 ID，结束时附 `duration_ms`、可用的 `exit_code`、错误或超时标记。实时 `model_retry` 的 `rollback: true` 表示把当前回合的正文和思考分别截断到 `text_bytes`、`reasoning_bytes` 指定的 UTF-8 字节长度，再接收新尝试的增量。已提交的历史不需要回滚。`session_notice` 与 `ui_panel` 均为可重放生命周期事件；`session_notice` 只作提示，从不唤醒或插队会话；`ui_panel` 每次更新持久化一条事件，客户端可通过 `ui/panels` 拉取每块面板的最新状态。

`delta` 是答复正文的增量，`reasoning_delta` 是模型思维链（reasoning）的增量，二者形状相同（`{"type":"reasoning_delta","turn_id":"t1","delta":"…"}`），分开推送，客户端可以单独渲染思维链。`tool_call_started`（帧类型 `response.tool_call.started`）在模型开始一次函数调用时推送一次，客户端据此收起已写完的思维链。三者都只在实时回合中推送，补读时不回放；思维链是否有文本取决于 provider，没有时不推送。历史中只有带工具调用的回复在首个 `function_call` 条目的 `reasoning_content`（字符串数组）里保存思维链，供下一轮回放给模型；纯文本回复的思维链不写入历史。

`session/pending` 中，`can_route=true` 表示用户可调整这条本机 Agent 消息的投递方式，包括已保留的汇报。用 `inbox/queue`、`inbox/steer` 或 `inbox/redirect` 发送原文和 `replaces=seq`，不要传入新图片或设置 `replace_images=true`。Daemon 保留原发送者、附件和完成通知，返回新序号。已开始交付的消息不能替换。排队项还可用 `inbox/move` 调序。`sender_managed` 单独表示发送方的管理权限。

`turn/start` 与 `inbox/queue`、`inbox/steer`、`inbox/redirect` 的 `images` 随各自消息发送，每项 `{mime, data, name?}`：`mime` 为 `image/png`、`image/jpeg`、`image/gif` 或 `image/webp`，`data` 是 base64 编码的文件内容，`name` 是显示用的文件名。客户端可以先把长边缩到 2048 px 以内以省带宽；Daemon 无论如何都解码校验，长边超过 2048 px 的再缩小并重新编码，然后按所存文件的 SHA-256 把每张图片只存一份到 `<state_dir>/blobs/<sha256>.<扩展名>`，收件箱事件和最终交付的 `user_message` 只记录图片引用，格式不对返回 `invalid`。

发起回合与观测回合分成两个独立调用：客户端先建立 `session/subscribe`（新会话在 `turn/start` 返回 `session_id` 后以 `after: 0` 订阅），再观测事件流直至出现对应 `turn_id` 的 `turn_finished`、`turn_failed` 或 `turn_cancelled`（`compact` 回合包括无可压缩内容的情形同样以 `turn_finished` 收尾）。`session/revert` 不产生回合事件，期间通过 `session/subscribe` 接收 `decision_opened` 并调用 `decision/answer`，最终结果由请求的 `{text}` 直接返回。`exec --foreground` 在本地进程直接写库，不经 Daemon 广播路径，因此已连接的 `events/watch` 不会实时收到事件，需在补读时从历史读取。

## 错误

协议层采用标准 JSON-RPC 错误码（`-32700` 解析失败、`-32600` 请求无效或未 `initialize`、`-32601` 方法不存在、`-32602` 参数无效或存在未知字段）。业务错误统一使用错误码 `-32000`，由 `data.code` 区分具体原因：

| `data.code` | 含义 |
| --- | --- |
| `not_found` | 会话、事件、作业、产物、待决定事项或助手答复不存在 |
| `busy` | 会话有活动回合或撤销、worktree 正被运行中作业占用、目标会话在暂停状态拒绝 `ask`，或 `daemon/stop` 时仍有活动工作 |
| `already_resolved` | 待决定事项或问题已被回答，或待交付消息已在交付中 |
| `denied` | `origin` 未配置、权限不足、`project` 未被信任或未放行，或操作禁止远程来源 / 禁传 `caller` |
| `limit` | 超出 `[agents]` 并发上限、唤醒深度上限、无人值守唤醒上限或单连接订阅上限 |
| `invalid` | 语义条件不成立，如会话由 `--foreground` 持有、表单答案校验失败、`tail_bytes` 与非零 `offset` 互斥、所属工作区不匹配或 worktree 已被删除 |
| `conflict` | 状态或并发版本冲突，如 `workspace/fileWrite` 磁盘修订版本与 `expected_revision` 不符，或另存新文件时目标已存在 |
| `failed` | 其他运行时或存储错误，`message` 给出原因 |

## 类型定义

所有请求参数、结果与通知载荷均在 Rust 中使用 `serde` 与 `schemars` 派生。运行 `praxis daemon schema` 可导出完整的 JSON Schema 供外部客户端生成强类型绑定（例如 TypeScript 使用 `json-schema-to-typescript`）。协议不兼容变更时递增 `protocol` 版本号。

## 远程

客户端通过全局选项 `--remote HOST` 或环境变量 `PRAXIS_REMOTE` 经 SSH 访问远端机器上的 Daemon：

```sh
praxis --remote devbox --workspace /srv/app
praxis exec --remote devbox --workspace /srv/app "跑一下测试"
```

客户端启动 `ssh -T -- HOST praxis daemon proxy`（`--` 防止以 `-` 开头的 HOST 被当成 ssh 选项）并在标准输入输出上运行同一套 JSON-RPC 协议，直接沿用用户自己的 `~/.ssh/config`（别名、跳板与密钥），这条 SSH 通道无需额外开放 Daemon 的 RPC 端口。断开连接只结束当前客户端转发与订阅，远端回合照常执行，重连后用上次 `seq` 或 `cursor` 补齐。

远端模式下，客户端不在本地加载 `Config` 也不读取本地状态目录。交互式 TUI（省略 `--workspace`、`--session`、`--last`）会弹出 `pick_remote_target` 选择远端已放行工作区或会话，`praxis web --remote` 同样允许省略 `--workspace`；其余需要工作区的非交互命令必须显式提供远端路径 `--workspace`（支持 `~` 由远端 Daemon 展开），否则以退出码 `2` 报错。只有客户端自身恢复标签页的状态目录 `<state_dir>/tui-tabs/` 留在本地，按 `(remote_host, project)` 哈希命名隔离，使主检出与它的 git worktree 共用同一份标签页而互不混淆。

远端需安装相同协议版本的 `praxis`：`initialize` 若返回不匹配的 `protocol` 则报错退出；若仅 `build_match` 为 `false`，客户端向标准错误输出构建不一致警告后继续运行，不会替远端重启 Daemon。在 `--remote` 下，`daemon` 子命令仅允许 `daemon status` 与 `daemon stop`（其余返回用法错误 `2`），`auth login`、`auth use`、`auth logout` 与 `exec --foreground` 同样禁用（远程需登录时直接登录远端机器运行）。`/copy` 继续通过 OSC 52 写入本地终端剪贴板。

[Bridge](bridge.md) 同样可以经 `praxis daemon proxy` 连接远端主机上的 Daemon，使渠道服务不必与工作区在同一台机器上部署。

## ACP Client Sessions RPC 扩展

- `agents/profiles`（`Permission::Read`，受 `check_config_query` 约束，远程须传已放行 `workspace`，启用 `deny_unknown_fields`）：返回已配置命名 ACP profile 列表（`id`、`name`、`command`），不返回 `env` 密钥。
- `session/create`：新增可选 `backend`（`"native"` | `"acp"`）与 `profile`，结果补充 `backend`、`backend_profile`；远程 `origin` 请求 ACP 会话须具备 `Permission::Control`。本地新建 ACP 会话默认以 `full-access` 初始化并切换到外部 Agent 对应的原生/合成安全模式；ACP 会话沿用普通 `session_id`、昵称与全部现有会话/回合/收件箱/决策/交接 RPC。
- `agent/spawn`：新增可选 `profile`，支持原生会话派生外部 ACP 子会话，并在启动后同步继承的会话模式与有效权限。
- 对于 `backend = "acp"`，`sessions/list` 和 `session/show` 中的 `acp_steer` 表示外部进程是否支持实时引导。列表省略该字段时按 `false` 处理。仅当值为 `true` 时，客户端才向正在运行的 ACP 消息回合发送 `inbox/steer`。传入 `turn_id` 可避免把迟到的消息发给下一回合。此字段由 Praxis 提供，ACP 初始化协议没有新增字段。
- `sessions/list` 与 `session/show`：透出 `backend`、`backend_profile` 与 `archived_at`，ACP 会话的 `session/show` 附带 `acp_config_options`（活跃会话取实时选项，经 `AcpAgentKind` 按 Agent 增补权限/模式选项；非活跃会话回退读取历史记录的 `latest_acp_config_options`）。
- `control/apply`：对 ACP 会话支持 `SetTodo`、`SetPermissions`，并将 `SetMode` / `SetModel` / `SetEffort` / `SetFast` / `SetAcpConfig { config_id, value }` 映射到外部 Agent 声明的 `session/set_config_option`（同时保留旧版 `modes` 的 `SetSessionModeRequest` 兼容与伴随配置同步）；`SetPermissions` 与 `SetMode` 在 ACP 回合运行中返回 `busy`，`SetMode(Plan)` 同步下发只读约束。
