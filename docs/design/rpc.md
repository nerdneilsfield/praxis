# RPC · Daemon 的客户端协议

[设计哲学](SPEC.md) · [Daemon](daemon.md) · [Bridge](bridge.md) · [Agents](agents.md) · [TUI](tui.md) · [CLI](cli.md)

TUI、CLI、ACP、飞书 bridge 以及经 SSH 连接的远程终端，都通过同一套长连接 JSON-RPC 2.0 协议使用 Daemon。外部语言无需照着文档手抄结构，本机客户端与远程通道也不需要维护两套解析代码。

如果每条连接只执行一次操作并按顺序等待回复，诸如 `session/revert` 等待人工确认这类慢请求就会堵死同一条连接上的 `turn/cancel` 和 `decision/answer`，纯字符串错误也无法区分参数错、权限拒绝与会话忙碌。使用带请求 `id` 的 JSON-RPC 2.0、独立业务错误码以及通过 `praxis daemon schema` 导出的 JSON Schema，可以同时解决多路复用、流式推送与外部语言类型生成问题，也与 ACP、LSP 的协议模型保持一致。

## 传输

消息采用换行分隔的 JSON-RPC 2.0（每行一条 JSON，以 `\n` 结尾）。本机客户端连接状态目录下的 `daemon.sock`（权限 `0600`）；`praxis daemon proxy` 连接本机 `daemon.sock`（Daemon 未运行时先拉起它），在标准输入输出与 socket 之间双向转发，自身日志只写标准错误，任意一端关闭即清理退出，不留孤儿进程。

长连接支持同时并发多个请求与多个订阅，响应按 `id` 匹配，不保证返回顺序。客户端需要为 `session/revert` 这类等待人工确认或超时的请求放宽或取消客户端侧超时。

Daemon 通过 `jsonrpsee` 的 `RpcModule` 注册方法与订阅，在 Tokio 上运行，并将写会话、SQLite 查询和子进程操作交由 `spawn_blocking` 处理。每条连接由独立的读写任务并发派发请求，避免慢请求阻塞同一连接上的 `decision/answer` 或 `turn/cancel`，并经连接级单一写通道顺序写出响应与通知。由于 `jsonrpsee` 的 `Methods::raw_json_request` 不携带连接标识，连接层自行维护每条连接的已初始化标记与活跃订阅取消表，在取消订阅或断线时中止转发任务并释放接收端，触发 `SubscriptionSink` 清理。

## 握手

连接后的第一个请求必须是 `initialize`：

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"client":{"name":"praxis-tui","version":"0.1.0"},"build":"<构建标识>"}}
```

`build` 对 Rust 客户端必填、对外部客户端可选（省略时 `build_match` 为 `true`）。构建标识由编译期源码信息确定，不依赖本地可执行文件的 inode 或修改时间，因此跨机器通过 SSH 连接同一源码构建时可以准确匹配。

返回结果为 `{"protocol":1,"version":"0.1.0","build":"<构建标识>","build_match":true,"pid":1234}`。`protocol` 不一致时客户端报错断开；`build_match` 为 `false` 时，本机客户端在空闲时按规则重启旧后台，远程客户端仅提示版本不一致并继续工作。在 `initialize` 之前调用任何其他方法返回 `-32600`（Invalid Request）。

## 方法

方法名按领域分组，参数与结果沿用 [Daemon](daemon.md)、[Bridge](bridge.md)、[Agents](agents.md) 和 [Orchestration](orchestration.md) 中的命名。对话、工作区、配置、事件查询与会话管理方法接受可选的 `origin` 并按 [Bridge 信任模型](bridge.md#信任模型) 校验（其中 `daemon/stop`、`session/revert`、`session/fork`、`auth/status` 与带 `set` 的 `workspace/trust` 对远程 `origin` 一律返回 `denied`；`daemon/status` 需要 `read` 权限，带 `origin` 时只返回该来源已放行的项目）。带 `origin` 的请求一律使用 Daemon 启动时的配置，传入 `config`、`base_url`、`env` 或 `state_dir_cli` 返回 `denied`；`models/list`、`config/show`、`skills/list`、`mcp/list`、`doctor/run` 带 `origin` 时必须传入已放行的 `workspace`，否则返回 `invalid`。远程请求的拒绝信息不含路径，路径不存在与未放行返回同一个 `denied`；`turn/start`、`inbox/queue`、`inbox/steer`、`inbox/redirect` 接受可选的 `client_msg_id`；需要加载配置的方法接受可选的 `config?`。所有由宿主代会话发起的内部方法（`agent/*`、`session/peers`、`session/peerStatus`、`session/send`、`session/ask`、`session/questionReply`、`session/events`、`session/peerCancel`、`session/peerControl`、`session/watch`）均启用未知字段拒绝（`deny_unknown_fields`），传入 `origin` 等多余字段会报 `-32602` 参数错误，不会静默退化为本机调用。会话、快照、产物、回调、通知、问题与待决定事项编号均使用小写连字符 UUID（UUID v4）。

| 方法 | 参数 | 结果 |
| --- | --- | --- |
| `turn/start` | `workspace`、`turn`、`session_id?`、`model?`、`effort?`、`base_url?`、`config?`、`images?` | `{session_id, turn_id, created, model, effort, name, duplicate?}`，受理后立即返回。`name` 是会话绰号，没有则为 null |
| `turn/cancel` | `session_id`、`turn_id?` | `{turn_id}` |
| `inbox/queue` | `session_id`、`text`、`images?`、`replaces?`、`workspace?`、`model?`、`base_url?`、`config?` | `{seq, turn_id?, replaces?, duplicate?}` |
| `inbox/steer` | `session_id`、`text`、`images?`、`turn_id?`、`replaces?` | `{seq, turn_id, retained, replaces?, duplicate?}` |
| `inbox/redirect` | `session_id`、`text`、`images?`、`turn_id?` | `{seq, turn_id, duplicate?}` |
| `inbox/dismiss` | `session_id`、`seq`、`workspace?` | `{seq}` |
| `control/apply` | `session_id`、`control`（`ControlOp`，含模型/强度、目标、自主模式、上下文控制、`reload`、`set_todo`、`set_mode`）、`workspace?`、`base_url?`、`config?` | `{report}` |
| `decision/answer` | `session_id`、`decision_id`、`accepted`、`answers?`（`question` 事项的答案，每题一项 `{choices: [string], text?: string}`；写入、撤销与 `escalate` 越权只用 `accepted`） | `{resolved}`，已被别人回答时返回 `already_resolved` |
| `session/create` | `workspace`、`model?`、`effort?`、`base_url?`、`config?` | `{session_id, model, effort, name}`。`name` 是创建时分配的绰号，没有则为 null |
| `session/revert` | `session_id`、`workspace?`、`config?` | 写入 `decision_opened` 后挂起等待回答或超时，完成后返回 `{text}` |
| `session/fork` | `session_id`、`btw_turns?`（`[{question, answer}]`）、`workspace?`、`config?` | `{session_id}`。基于原会话已提交历史分叉出新会话；传入 `btw_turns` 时顺次写入各轮 `turn_started`/`user_message`/`model_output`/`turn_finished` 事件，原会话不受影响 |
| `session/btw` | `session_id`、`question`、`history?`（`[{question, answer}]`）、`workspace?`、`config?` | `{text}`。旁路多轮对话：以会话已提交历史（含仍在运行的回合，没有结果的调用记为 `still running`）加上可选临时 `history` 与当前问题发起一次不允许调用工具的模型请求，请求沿用回合的 instructions 与 tools（`tool_choice` 为 `none`）以命中 prompt cache，并带上当前目标与 plan 模式的提示。只读打开会话，不占写锁，因此回合运行中也可调用；问题、临时历史和答复都不写入会话历史，只写一条 `purpose` 为 `btw` 的 `model_usage`。需要 `read` 与 `message` 两项权限；用量计入会话，`/auto` 的费用预算也会计入；答复在完成后一次返回，不推送增量 |
| `sessions/list` | `workspace?`、`all?`、`config?` | `{sessions: [...]}`，含 `session_id`、`workspace`、`project`、`last_seq`、`state`、`turn_id`、`pending`、`parent`、`name`、`group`、`title`、`failed`、`children`、`waiting`、`depth`、`unattended`、`limited`。`all` 不为真且无 `origin` 时 `workspace` 必填；传入的 `workspace` 先解析成 `project` 再过滤，远程无 `workspace` 时按已放行项目过滤 |
| `session/show`、`session/usage`、`session/context`、`session/reply`、`session/pending` | `session_id`、`workspace?`、`config?` | 与 CLI 同名查询的 `--json` 输出一致；`session/show` 还带 `context_window`（当前模型的上下文窗口，单位 token）；`session/pending` 的每个待交付项含可选 `images` 引用 |
| `session/blob` | `session_id`、`sha256` | `{mime, data}`：该会话某条 `user_message` 或待交付收件箱消息引用的图片，`data` 为 base64；会话里没有这张图返回 `not_found`；需要 `read` 权限。TUI 全屏模式与取回排队消息经它取图，本机和 `--remote` 走同一条路径 |
| `session/historyPage` | `session_id`、`outline?`、`before?`、`limit`、`turn_id?`、`origin?` | 从最新向前取 `seq < before` 的一页，按时间正序返回 `{events,has_more}`。默认只含用户消息、执行结果和回合终态。指定回合时只含该轮模型输出和终态。下一页用本页首个 seq。outline 为 true 时只返回已完成的回复，跳过压缩回合。 |
| `session/history` | `session_id`、`after`（`>= 0`）、`limit?` | `{events: [...]}`，每项含 `seq`、`cursor`、`at`、`turn_id`、`kind`、`payload` |
| `session/resolve` | `reference` | `{session_id}` |
| `session/name` | `session_id`、`name` | `{name}`，需对该会话所在 `project` 具备 `control` 权限 |
| `session/discard` | `session_id` | `{discarded}`：会话从没收到过用户消息且没在运行时删除它及其记录，否则不做任何事；远端来源不可用 |
| `session/watches` | `session_id` | `{watches: [{id, target, on_kinds, wake, once}]}` |
| `session/watch` | `session_id`、`target`、`on`、`wake?`、`once?` | `{watch_id}`，供宿主跨会话登记回调 |
| `session/unwatch` | `session_id`、`watch?`、`target?` | `{}` |
| `schedule/add` | `session_id`、`prompt`、`kind`（`at` \| `every` \| `cron`）、`spec`、`caller?` | `{id, session_id, prompt, kind, spec, next_at, created_by, created_at}`；远程 `origin` 须具备目标 `project` 的 `control` 权限，且不能同时传 `caller` |
| `schedule/list` | `session_id?`、`caller?` | `{schedules: [...]}`；远程 `origin` 要求 `read` 权限（省略 `session_id` 时仅返回已放行项目的任务） |
| `schedule/remove` | `id`、`caller?` | `{}`；远程 `origin` 要求对应任务所属 `project` 的 `control` 权限，且不能同时传 `caller` |
| `session/worktreeRemove` | `session_id`、`force?` | `{}`。有活动回合或撤销时返回 `busy`；有未提交改动或未合并提交时须 `force=true` 否则返回 `invalid`；删除后保留分支、会话保持只读可查，新回合或投递消息报 `invalid` |
| `session/peers` | `session_id` | `{sessions: [...]}` |
| `session/peerStatus` | `session_id`、`target` | `{session}`，运行时含 `session.progress` |
| `session/peerHistory` | `session_id`、`target`、`after?`、`before?`、`limit`、`calls`、`turn_id?`、`full?` | 按 seq 升序的事件数组，默认取最新一页。上下界均排除，指定 after 时向后读，最多 100 条。calls 为 true 时仅列已完成的工具调用。turn_id 限定回合，full 返回存储的原始载荷。 |
| `session/send` | `session_id`、`target`、`text`、`how`、`notify?` | `{seq, duplicate?}` |
| `session/questionReply` | `session_id`、`question_id`、`text` | `{}`。调用方须为被提问会话，二次回答返回 `already_resolved` |
| `session/peerCancel` | `session_id`、`target` | `{}` |
| `session/peerControl` | `session_id`、`target`、`control` | `{report}` |
| `agent/spawn` | `session_id`、`turn_id`、`prompt`、`name?`、`model?`、`effort?`、`detach?`、`notify?`、`worktree?`、`group?` | `{session_id}`。`worktree` 为真时在 `state/worktrees/<子会话 ID>` 建分支 `praxis/<传入的名字、否则绰号、再否则 ID 前 8 位>`，非 git 仓库返回 `invalid`；创建前检查上限与深度，中途被拒时连同分支一并清理。`group` 省略时沿用调用方所在组；`group` 已存在时调用方须是其创建者或成员，否则返回 `denied` |
| `agent/list` | `session_id` | `{agents: [...]}` |
| `agent/status` | `session_id`、`target` | `{agent}` |
| `agent/send` | `session_id`、`target`、`text`、`how`、`notify?` | `{seq, duplicate?}` |
| `agent/cancel` | `session_id`、`target` | `{}` |
| `group/list` | 无 | `{groups: [{name, creator, members}]}`；远程请求只列出全部成员 `project` 均已放行的组（空组可见，成员工作区已删除的组不列出） |
| `group/get` | `name`、`session_id?` | `{name, creator}`。组不存在时以调用方为创建者新建（CLI 传空字符串）；远程调用须非空 `session_id`、调用方 `project` 具备 `control` 权限，操作已存在组还须全部成员 `project` 具备 `control` 权限 |
| `group/add` | `name`、`session`、`session_id?` | `{}`。组必须已存在；远程调用还须非空 `session_id`，且调用方、目标会话与组内所有成员所属 `project` 具备 `control` 权限 |
| `group/members` | `name`、`session_id?` | `{members: [...]}`；远程调用须非空 `session_id`，且调用方与组内所有成员 `project` 具备 `read` 权限 |
| `group/send` | `name`、`to`、`text`、`how`、`notify?`、`session_id?` | `{sent: [{session_id, seq, duplicate?}]}`。`to` 取 `@all`、`@idle`、`@running` 或 `@<组名>`，跳过发送方自己；远程调用须非空 `session_id`，且调用方与全组成员 `project` 具备 `control` 权限；投递的收件箱事件记录 `origin` |
| `group/cancel` | `name`、`session_id?` | `{cancelled}`。取消除调用方外所有成员的活动回合；远程调用须非空 `session_id`，且调用方与全组成员 `project` 具备 `control` 权限 |
| `models/list` | `refresh?`、`workspace?`、`config?` | `{current, models, report}`，与 `praxis models --json` 兼容 |
| `workspace/list` | 无 | `{workspaces: [...]}`，本机受信任且目录仍存在的项目根路径；远程 `origin` 要求 `read` 权限，与本机调用返回同一列表 |
| `workspace/trust` | `workspace`、`set?`（`bool`） | `{trust}`（`"trusted"`、`"untrusted"`、`"unset"` 或 `"changed"`），传入 `set` 时拒绝远程 `origin` |
| `workspace/diff` | `workspace` | `{diff, status}`（相对 `HEAD` 含未跟踪文件；`status` 取 `"changes"`、`"clean"`、`"empty_repository"`） |
| `workspace/complete` | `workspace`、`prefix` | `{entries: [...]}`；带 `origin` 时禁止绝对路径，目录不存在或解析到工作区外时都返回空列表 |
| `config/show` | `workspace?`、`config?`、`sources?`、`state_dir_cli?`、`env?` | `{fields, report}`，兼容 `praxis config show --json` |
| `skills/list` | `workspace?`、`config?` | 与 `praxis skills --json` 相同 |
| `mcp/list` | `workspace?`、`config?` | 与 `praxis mcp --json` 相同 |
| `doctor/run` | `workspace?`、`config?`、`session_id?` | 与 `praxis doctor --json` 相同 |
| `auth/status` | `config?` | `{providers: [{id, label, logged_in, account_id, accounts: [{name, active, account_id}]}]}` |
| `daemon/status` | `origin?`（远程需 `read`） | `{pid, version, build, build_match, started_at, uptime_ms, busy_ms, last_activity_at, process, counts, usage, sessions}`；带 `origin` 时会话、计数与用量只覆盖已放行项目 |
| `daemon/stop` | 无（拒绝远程 `origin`） | `{}`，有活动工作时返回 `busy` |

`agent/spawn` 和各类 send 省略 notify 时自动提醒。成功的 agent/wait 和返回 turn_finished 的 session/peerHistory 会消费对应调用方的未交付自动提醒。显式 true 始终回传全文，false 关闭通知。

只读查询由 Daemon 在 `spawn_blocking` 中通过只读 SQLite WAL 连接（带 `busy_timeout`）执行，不等待会话写锁，因此会话忙碌时仍立即返回。除 `praxis exec --foreground`、本机 `daemon status` 与无 Daemon 运行时的本机 `doctor` 外，客户端不直接打开状态库文件，本机与远程经过同一条协议路径。

## 订阅

订阅通过 `jsonrpsee` 的订阅机制建立，返回一个订阅编号，后续推送经单向通知方法送达，取消订阅或断线即结束。

| 订阅方法 | 取消方法 | 参数 | 通知方法与 `params.result`（带 `type` 标签） |
| --- | --- | --- | --- |
| `session/subscribe` | `session/unsubscribe` | `session_id`、`after`（`>= 0`） | `session/notification`：`event`（`seq`、`cursor`、`at`、`turn_id`、`kind`、`payload`）、`delta`（`turn_id?`、`delta`）、`reasoning_delta`（`turn_id?`、`delta`）、`state`（`caught_up: true`、`busy`、`turn_id`、`model`、`effort`） |
| `events/watch` | `events/unwatch` | `after?`（默认 `0`）、`workspace?`、`origin?` | `events/notification`：`event`（`session_id`、`workspace`、`project`、`seq`、`cursor`、`at`、`turn_id`、`kind`、`payload`）、`state`（`caught_up: true`）。`workspace` 先解析成 `project` 后过滤 |
| `agent/events` | `agent/events/unwatch` | `session_id`、`target`、`after?` | `agent/events/notification`：格式同 `session/notification` |
| `session/events` | `session/events/unwatch` | `session_id`、`target`、`after?` | `session/events/notification`：格式同 `session/notification` |
| `agent/wait` | `agent/wait/unwait` | `session_id`、`session_ids`、`any?`、`timeout?` | `agent/wait/notification`：`event`、`done`（`finished`、`timed_out`） |
| `session/ask` | `session/ask/unwait` | `session_id`、`target`、`text`、`timeout?` | `session/ask/notification`：`done`（`text`、`timed_out`）。不能向自身提问（返回 `invalid`）；问题无法开始新回合而滞留时直接删除孤立问题并返回 `limit` 或 `busy`；目标回合结束，或排队期间被改向、暂停、取消、放弃或触及上限时以原因文本结束等待 |
| `group/wait` | `group/wait/unwait` | `name`、`any?`、`timeout?`、`session_id?` | `group/wait/notification`：`done`（`sessions`、`timed_out`）。`any` 为假时等到除调用方外全员空闲，为真时等到在场运行者任一结束；等待不包括调用方自身，远程调用须非空 `session_id`，且调用方与全组成员 `project` 具备 `read` 权限 |

`session/subscribe` 在同一把锁内读取 `after` 之后的已提交事件、采集运行快照并注册实时接收端，确保衔接点不遗漏且增量不乱序。补读完毕后，在同一条 FIFO 通道中发出 `state`（`caught_up: true`），会话在回合完全收尾转为空闲时也会发出 `busy: false` 的 `state`，确保 `busy` 与 `turn_id` 严格对齐补读边界，`delta` 也不会乱序到 `model_output` 或终结事件之后。订阅在回合结束后持续保持，TUI 每个标签页只需维持一条订阅。

只需要当前进展的 Bridge 订阅时传 `{"session_id":"…","after":0,"snapshot_only":true}`（远端同时传 `origin`）。第一帧是 `state`。活动回合的 `progress` 包含 `turn_id`、`started_at`（Unix 毫秒）、`phase`、`calls`、当前 `tool`、`command`、`execution_id` 以及本回合的 `text` 和 `reasoning`。重连时用快照替换旧内容，再追加后续增量。空闲时无进度字段。

`execution_started` 和 `execution_finished` 的 payload 携带工具名、命令和执行 ID，结束时附 `duration_ms`、可用的 `exit_code`、错误或超时标记。实时 `model_retry` 的 `rollback: true` 表示把当前回合的正文和思考分别截断到 `text_bytes`、`reasoning_bytes` 指定的 UTF-8 字节长度，再接收新尝试的增量。已提交的历史不需要回滚。

`delta` 是答复正文的增量，`reasoning_delta` 是模型思维链（reasoning）的增量，二者形状相同（`{"type":"reasoning_delta","turn_id":"t1","delta":"…"}`），分开推送，客户端可以单独渲染思维链。`tool_call_started`（帧类型 `response.tool_call.started`）在模型开始一次函数调用时推送一次，客户端据此收起已写完的思维链。三者都只在实时回合中推送，补读时不回放；思维链是否有文本取决于 provider，没有时不推送。历史中只有带工具调用的回复在首个 `function_call` 条目的 `reasoning_content`（字符串数组）里保存思维链，供下一轮回放给模型；纯文本回复的思维链不写入历史。

`turn/start` 与 `inbox/queue`、`inbox/steer`、`inbox/redirect` 的 `images` 随各自消息发送，每项 `{mime, data, name?}`：`mime` 为 `image/png`、`image/jpeg`、`image/gif` 或 `image/webp`，`data` 是 base64 编码的文件内容，`name` 是显示用的文件名。客户端可以先把长边缩到 2048 px 以内以省带宽；Daemon 无论如何都解码校验，长边超过 2048 px 的再缩小并重新编码，然后按所存文件的 SHA-256 把每张图片只存一份到 `<state_dir>/blobs/<sha256>.<扩展名>`，收件箱事件和最终交付的 `user_message` 只记录图片引用，格式不对返回 `invalid`。

发起回合与观测回合分成两个独立调用：客户端先建立 `session/subscribe`（新会话在 `turn/start` 返回 `session_id` 后以 `after: 0` 订阅），再观测事件流直至出现对应 `turn_id` 的 `turn_finished`、`turn_failed` 或 `turn_cancelled`（`compact` 回合包括无可压缩内容的情形同样以 `turn_finished` 收尾）。`session/revert` 不产生回合事件，期间通过 `session/subscribe` 接收 `decision_opened` 并调用 `decision/answer`，最终结果由请求的 `{text}` 直接返回。`exec --foreground` 在本地进程直接写库，不经 Daemon 广播路径，因此已连接的 `events/watch` 不会实时收到事件，需在补读时从历史读取。

## 错误

协议层采用标准 JSON-RPC 错误码（`-32700` 解析失败、`-32600` 请求无效或未 `initialize`、`-32601` 方法不存在、`-32602` 参数无效或存在未知字段）。业务错误统一使用错误码 `-32000`，由 `data.code` 区分具体原因：

| `data.code` | 含义 |
| --- | --- |
| `not_found` | 会话、事件、待决定事项或助手答复不存在 |
| `busy` | 会话有活动回合或撤销、目标会话在暂停状态拒绝 `ask`，或 `daemon/stop` 时仍有活动工作 |
| `already_resolved` | 待决定事项或问题已被回答，或待交付消息已在交付中 |
| `denied` | `origin` 未配置、权限不足、`project` 未被信任或未放行，或操作禁止远程来源 |
| `limit` | 超出 `[agents]` 并发上限、唤醒深度上限或无人值守唤醒上限 |
| `invalid` | 语义条件不成立，如会话由 `--foreground` 持有、所属工作区不匹配或 worktree 已被删除 |
| `failed` | 其他运行时或存储错误，`message` 给出原因 |

## 类型定义

所有请求参数、结果与通知载荷均在 Rust 中使用 `serde` 与 `schemars` 派生。运行 `praxis daemon schema` 可导出完整的 JSON Schema 供外部客户端生成强类型绑定（例如 TypeScript 使用 `json-schema-to-typescript`）。协议不兼容变更时递增 `protocol` 版本号。

## 远程

客户端通过全局选项 `--remote HOST` 或环境变量 `PRAXIS_REMOTE` 经 SSH 访问远端机器上的 Daemon：

```sh
praxis --remote devbox --workspace /srv/app
praxis exec --remote devbox --workspace /srv/app "跑一下测试"
```

客户端启动 `ssh -T -- HOST praxis daemon proxy`（`--` 防止以 `-` 开头的 HOST 被当成 ssh 选项）并在标准输入输出上运行同一套 JSON-RPC 协议，直接沿用用户自己的 `~/.ssh/config`（别名、跳板与密钥），Praxis 本身不监听任何网络端口也不额外实现鉴权。断开连接只结束当前客户端转发与订阅，远端回合照常执行，重连后用上次 `seq` 或 `cursor` 补齐。

远端模式下，客户端不在本地加载 `Config` 也不读取本地状态目录，需要工作区的命令必须显式提供远端路径 `--workspace`（支持 `~` 由远端 Daemon 展开），否则以退出码 `2` 报错。只有客户端自身恢复标签页的状态目录 `<state_dir>/tui-tabs/` 留在本地，按 `(remote_host, project)` 哈希命名隔离，使主检出与它的 git worktree 共用同一份标签页而互不混淆。

远端需安装相同协议版本的 `praxis`：`initialize` 若返回不匹配的 `protocol` 则报错退出；若仅 `build_match` 为 `false`，客户端向标准错误输出构建不一致警告后继续运行，不会替远端重启 Daemon。在 `--remote` 下，`daemon` 子命令仅允许 `daemon status` 与 `daemon stop`（其余返回用法错误 `2`），`auth login`、`auth use`、`auth logout` 与 `exec --foreground` 同样禁用（远程需登录时直接登录远端机器运行）。`/copy` 继续通过 OSC 52 写入本地终端剪贴板。

[Bridge](bridge.md) 同样可以经 `praxis daemon proxy` 连接远端主机上的 Daemon，使渠道服务不必与工作区在同一台机器上部署。
