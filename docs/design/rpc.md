# RPC · Daemon 的客户端协议

[设计哲学](SPEC.md) · [Daemon](daemon.md) · [Bridge](bridge.md) · [Agents](agents.md) · [TUI](tui.md) · [CLI](cli.md)

TUI、CLI、ACP、飞书 bridge 以及经 SSH 连接的远程终端，都通过同一套 JSON-RPC 2.0 协议使用 Daemon。旧逐 op 线格式已删除，所有客户端一起迁移。

旧格式一条连接只能执行一个 op，回复只能按顺序对应，帧类型逐个 op 自定，错误只有一段字符串，也没有机器可读的定义。外部语言写的 bridge 必须照着文档手抄类型。JSON-RPC 解决这些问题，而且与 ACP、LSP、codex app-server 的做法一致。

## 传输

- 消息是 JSON-RPC 2.0，每行一条 JSON，以 `\n` 结尾。
- 本机客户端连接 `state/daemon.sock`，权限仍是 `0600`。
- `praxis daemon proxy` 连接本机的 `daemon.sock`（Daemon 未运行时先启动它），把标准输入输出与 socket 双向转发。自身的日志只写到标准错误；任意一端关闭时立即清理并退出，不留孤儿进程。远程客户端经 SSH 运行它，见[远程](#远程)。
- 一条连接是长连接，可以同时有多个请求和多个订阅。请求带 `id`，响应按 `id` 对应，顺序不保证。客户端需为 `session/revert` 等等待人工确认的请求放宽或禁用超时。
- Daemon 用 `jsonrpsee` 的 `RpcModule` 注册方法和订阅，运行在 tokio 上，会话写入、SQLite 查询、子进程等阻塞工作交给 `spawn_blocking`。每条连接由独立读写任务并发派发请求（避免慢请求阻塞同一连接上的 `decision/answer` 或 `turn/cancel`），通过连接级唯一写通道顺序写回响应和通知。
- 注意 `jsonrpsee` 的 `Methods::raw_json_request` 不携带连接 ID，无法跨请求隔离每条连接的活跃订阅和 `initialize` 状态。连接层需自行维护每条连接的已初始化标记与活跃订阅取消表（在 `unsubscribe` 或连接断开时中止转发任务并释放接收端，从而触发 `SubscriptionSink` 清理）。

## 握手

连接后的第一个请求必须是 `initialize`：

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"client":{"name":"praxis-tui","version":"0.1.0"},"build":"<构建标识>"}}
```

`build` 对 Rust 客户端必填、对外部客户端可选（省略时 `build_match` 为真）。构建标识必须由编译期信息确定，不能依赖本地可执行文件的 inode 或修改时间，否则跨机器连接永远不匹配。

结果为 `{"protocol":1,"version":"0.1.0","build":"<构建标识>","build_match":true,"pid":1234}`。`protocol` 不一致时客户端报错断开；`build_match` 为假时，本机客户端按现有规则重启空闲 Daemon，远程客户端只提示版本不一致并继续工作。`initialize` 之前调用其他方法返回 `-32600`（Invalid Request）。

## 方法

方法名按领域分组。参数和结果的字段沿用 [Daemon](daemon.md)、[Bridge](bridge.md)、[Agents](agents.md) 和 [Orchestration](orchestration.md) 中已有的命名。写操作以及会话/工作区查询和订阅都接受可选的 `origin`，按 [Bridge](bridge.md#信任模型) 的规则检查（`workspace/trust` 写入、`session/revert`、`session/fork` 和 `daemon/stop` 对远程来源一律返回 `denied`）；`turn/start` 和 `inbox/*` 接受可选的 `client_msg_id`。需要加载配置的方法接受可选的 `config?`。

| 方法 | 参数 | 结果 |
| --- | --- | --- |
| `turn/start` | `workspace`、`turn`、`session_id?`、`model?`、`effort?`、`base_url?`、`config?` | `{session_id, turn_id, created, model, effort, duplicate?}`，受理后立即返回 |
| `turn/cancel` | `session_id`、`turn_id?` | `{turn_id}` |
| `inbox/queue` | `session_id`、`text`、`replaces?`、`workspace?`、`model?`、`base_url?`、`config?` | `{seq, turn_id?, replaces?, duplicate?}` |
| `inbox/steer` | `session_id`、`text`、`turn_id?`、`replaces?` | `{seq, turn_id, retained, replaces?, duplicate?}` |
| `inbox/redirect` | `session_id`、`text`、`turn_id?` | `{seq, turn_id, duplicate?}` |
| `inbox/dismiss` | `session_id`、`seq`、`workspace?` | `{seq}` |
| `control/apply` | `session_id`、`control`、`workspace?`、`base_url?`、`config?` | `{report}` |
| `decision/answer` | `session_id`、`decision_id`、`accepted` | `{resolved}`，已被别人回答时为 `already_resolved` 错误 |
| `session/create` | `workspace`、`model?`、`effort?`、`base_url?`、`config?` | `{session_id, model, effort}` |
| `session/revert` | `session_id`、`workspace?`、`config?` | 开启撤销预览的待决定事项，挂起等待回答或超时后返回 `{text}` |
| `session/fork` | `session_id`、`workspace?`、`config?` | `{session_id}` |
| `sessions/list` | `workspace?`、`all?`、`config?` | `{sessions: [...]}`，每项含 `session_id`、`workspace`、`project`、`last_seq`、`state`、`turn_id`、`pending`、`parent`、`name`、`group`、`title`、`failed`、`children`、`waiting`、`depth`、`unattended`、`limited`。`workspace` 仍是会话实际目录；传入的目录先解析成 `project` 再过滤 |
| `session/show`、`session/usage`、`session/context`、`session/reply`、`session/pending` | `session_id` | 与 CLI 同名查询的 `--json` 输出相同 |
| `session/history` | `session_id`、`after`（`>= 0`）、`limit?` | `{events: [...]}`，每项含 `seq`、`cursor`、`turn_id`、`kind`、`payload` |
| `models/list` | `refresh?`、`workspace?`、`config?` | `{current, models, report}`，除本机报告文本外与 `praxis models --json` 相同 |
| `workspace/trust` | `workspace`、`set?`（`bool`） | `{trust}`（`"trusted"`、`"untrusted"` 或 `"unset"`） |
| `workspace/diff` | `workspace` | `{diff, status}`（相对 HEAD 的差异文本，包括未跟踪文件；`status` 区分 `"changes"`、`"clean"`、`"empty_repository"`） |
| `workspace/complete` | `workspace`、`prefix` | `{entries: [...]}`，路径补全候选（带 `origin` 时限制在工作区内） |
| `config/show` | `workspace?`、`config?`、`sources?`、`state_dir_cli?`、`env?` | `{fields, report}`，与 `praxis config show --json` 兼容（本机客户端可通过 `state_dir_cli` 与 `env` 传递调用方的来源标注） |
| `skills/list` | `workspace?`、`config?` | 与 `praxis skills --json` 相同 |
| `mcp/list` | `workspace?`、`config?` | 与 `praxis mcp --json` 相同 |
| `doctor/run` | `workspace?`、`config?`、`session_id?` | 与 `praxis doctor --json` 相同 |
| `auth/status` | `config?` | `{providers: [...]}`，各账号的登录状态 |
| `daemon/status` | 无（可选 `origin`） | `{pid, version, build, build_match, sessions}`，远程 `origin` 返回 `denied` |
| `daemon/stop` | 无（可选 `origin`） | `{}`，有活动工作时返回 `busy`，远程 `origin` 返回 `denied` |
| `session/resolve` | `reference` | `{session_id}` |
| `session/name` | `session_id`、`name` | `{name}`，命名该会话；不允许远程 `origin` |
| `session/watches` | `session_id` | `{watches: [...]}` |
| `session/watch` | `session_id`、`target`、`on`、`wake?`、`once?` | `{watch_id}`，供宿主跨会话监视 |
| `session/unwatch` | `session_id`、`watch?`、`target?` | `{}` |
| `session/peers` | `session_id` | `{sessions: [...]}` |
| `session/peerStatus` | `session_id`、`target` | `{session}` |
| `session/send` | `session_id`、`target`、`text`、`how`、`notify?` | `{seq, duplicate?}` |
| `session/ask` | `session_id`、`target`、`text`、`timeout?`（毫秒） | 订阅。通知 `session/ask/notification` 的 `done` 带 `text` 和 `timed_out`。问题以 `queue` 投递，信封带 `kind="question"` 和 `question_id`。超时后问题仍有效 |
| `session/questionReply` | `session_id`、`question_id`、`text` | `{}`。调用方必须是被问的会话。第二次回答返回 `already_resolved`。宿主请求 `session.reply` 对应这个方法；`session/reply` 仍是查询最后一条答复 |
| `session/peerCancel` | `session_id`、`target` | `{}` |
| `session/peerControl` | `session_id`、`target`、`control` | `{report}` |
| `agent/spawn` | `session_id`、`turn_id`、`prompt`、`name?`、`model?`、`effort?`、`detach?`、`notify?`、`worktree?`、`group?` | `{session_id}`。`worktree` 为真时在 `state/worktrees/<子会话 ID>` 建分支 `praxis/<名字或 ID 前 8 位>`；父工作区不是 git 仓库时返回 `invalid`。`group` 省略时子会话加入调用方所在的组 |
| `group/list` | 无 | `{groups: [{name, creator, members}]}` |
| `group/get` | `name`、`session_id?` | `{name, creator}`。没有这个组时创建。`session_id` 是调用方，CLI 传空字符串，创建者记为空 |
| `group/add` | `name`、`session`、`session_id?` | `{}`。组必须已存在。把 `session` 移入该组。调用方必须是成员或创建者；CLI 的空调用方可以操作本机的组 |
| `group/members` | `name`、`session_id?` | `{members: [{session_id, name, status, ...}]}` |
| `group/send` | `name`、`to`、`text`、`how`、`notify?`、`session_id?` | `{sent: [{session_id, seq, duplicate?}]}`。`to` 是 `@all`、`@idle`、`@running` 或 `@<组名>`（与 `@all` 相同）。展开后每个目标遵守会话之间的节奏。发送方自己除外 |
| `group/cancel` | `name`、`session_id?` | `{cancelled}`。取消除调用方以外、当前有活动回合的成员 |
| `session/worktreeRemove` | `session_id`、`force?` | `{}`。删除该会话的 worktree，保留分支。有未提交修改或分支相对父工作区 `HEAD` 有未合并提交时返回 `invalid`，`force` 为真才删除 |
| `agent/list` | `session_id` | `{agents: [...]}` |
| `agent/status` | `session_id`、`target` | `{agent}` |
| `agent/send` | `session_id`、`target`、`text`、`how`、`notify?` | `{seq, duplicate?}` |
| `agent/cancel` | `session_id`、`target` | `{}` |

子会话、同级会话和组方法（`agent/*`、`session/peers`、`session/peerStatus`、`session/send`、`session/ask`、`session/questionReply`、`session/peerCancel`、`session/peerControl`、`session/watch`、`group/get`、`group/add`、`group/members`、`group/send`、`group/wait`、`group/cancel`）供宿主进程代理回合内的调用。`group/list` 与 `praxis groups` 对应。`session/worktreeRemove` 是用户命令，宿主里的对应开关是 `agent.spawn` 的 `worktree`。模型在执行中调用的宿主请求仍通过每次执行一条的宿主 socket 经宿主进程转发给 Daemon，见 [Core](core.md)。组的规则见 [Orchestration](orchestration.md#组)。

查询由 Daemon 用只读连接读取 SQLite（带 `busy_timeout`，在 `spawn_blocking` 中执行），不等待会话写入者，所以会话忙时查询也立即返回。客户端不再直接打开状态目录，本机与远程走同一条路径；除本机 `daemon status` 与本机 `doctor` 不自动拉起 Daemon 外，其余需要与 Daemon 通信的命令在 Daemon 未运行时按需启动它（`exec --foreground` 除外，它只在本地进程内运行）。

## 订阅

订阅用 `jsonrpsee` 的订阅机制：订阅方法返回订阅 ID，之后的数据作为单通知方法的通知送达，取消订阅或断开连接即结束。

| 订阅方法 | 取消方法 | 参数 | 通知方法与 `params.result`（带 `type` 标签） |
| --- | --- | --- | --- |
| `session/subscribe` | `session/unsubscribe` | `session_id`、`after`（`>= 0`） | `session/notification`：`{"type":"event", "seq", "cursor", "turn_id", "kind", "payload"}`、`{"type":"delta", "turn_id", "delta"}`、`{"type":"state", "caught_up": true, "busy", "turn_id", "model", "effort"}` |
| `events/watch` | `events/unwatch` | `after?`（`>= 0`，默认 `0`）、`workspace?`、`origin?` | `events/notification`：`{"type":"event", "session_id", "workspace", "project", "seq", "cursor", "turn_id", "kind", "payload"}`、`{"type":"state", "caught_up": true}`。`workspace` 参数解析成 `project` 后过滤 |
| `agent/events` | `agent/events/unwatch` | `session_id`、`target`、`after?` | `agent/events/notification`：与 `session/notification` 相同 |
| `session/events` | `session/events/unwatch` | `session_id`、`target`、`after?` | `session/events/notification`：与 `session/notification` 相同 |
| `agent/wait` | `agent/wait/unwait` | `session_id`、`session_ids`、`any?`、`timeout?` | `agent/wait/notification`：`{"type":"event", "event"}`、`{"type":"done", "finished", "timed_out"}` |
| `session/ask` | `session/ask/unwait` | `session_id`、`target`、`text`、`timeout?` | `session/ask/notification`：`{"type":"done", "text", "timed_out"}` |
| `group/wait` | `group/wait/unwait` | `name`、`any?`、`timeout?`、`session_id?` | `group/wait/notification`：`{"type":"done", "sessions", "timed_out"}`。`any` 为假时等到除调用方外的成员都没有活动回合；为真时，调用时正在运行的任一成员结束即返回，当时没有人在运行则立即返回。等待不包括调用方自己 |

`session/subscribe` 与旧的 `attach` 一样，先在会话注册实时接收端，再从 `after` 之后补读已提交事件，保证不漏事件；补读与实时之间可能有重复，客户端按 `seq`（或 `events/watch` 的 `cursor`）去重。补读结束后在有序队列的衔接点发一次 `state`（`caught_up: true`），确保 `busy`/`turn_id` 状态与补读末尾及后续实时事件不乱序。同一个订阅内的 `event`、`delta`、`state` 经过同一条 FIFO 通道送出，`delta` 不会乱序到该回合的 `model_output` 或结束事件之后。订阅不会因为回合结束而结束，空闲的会话之后开始的回合也会推送，所以 TUI 的每个标签页只需要一个订阅。

开始回合和跟随回合是两个调用：客户端先 `session/subscribe`（新会话在 `turn/start` 返回后再订阅，`after` 取 0），再 `turn/start`。如果新会话的回合在订阅建立前已经结束，客户端可从 `after: 0` 的补读拿到全部持久化事件（因此客户端需检查补读中目标 `turn_id` 的终结事件，而不只看 `state.busy`）。回合的结果就是订阅里的 `turn_finished`、`turn_failed` 或 `turn_cancelled` 事件（`compact` 回合包括无可压缩内容的情况结束时也写入 `turn_finished`，`payload.text` 为压缩报告）。`session/revert` 不产生回合事件，其结果直接由请求的 `{text}` 返回，期间通过 `session/subscribe` 接收 `decision_opened` 并用 `decision/answer` 回答。

`exec --foreground` 运行的回合在客户端进程内直接写历史，不经过 Daemon 的写入与广播路径；已连接的 `events/watch` 不会实时收到该回合的事件，只有在客户端重连并从已有游标 `after` 补读时才能读到已提交的 `turn_finished` 等事件。

## 错误

使用 JSON-RPC 的标准错误码表示协议错误（`-32700` 解析失败、`-32600` 请求不合法或尚未 `initialize`、`-32601` 方法不存在、`-32602` 参数不合法）。Praxis 的业务错误使用 `-32000`，`data.code` 给出原因：

| `data.code` | 含义 |
| --- | --- |
| `not_found` | 会话、事件、事项或助手答复不存在 |
| `busy` | 会话有活动回合或撤销，或 `daemon/stop` 时仍有活动工作 |
| `already_resolved` | 待决定事项或问题已被回答，或待交付消息已被交付 |
| `denied` | 带 `origin` 的请求未配置、超出 `[[remote]]` 权限、未授权工作区或不允许远程调用 |
| `limit` | 超出并发或节奏限制 |
| `invalid` | 参数在语义上不成立，例如 `foreground` 进程持有该会话、会话属于其他工作区 |
| `failed` | 其他失败，`message` 给出原因 |

## 类型定义

请求参数、结果和通知都是 Rust 中带 `serde` 与 `schemars` 派生的类型。`praxis daemon schema` 输出完整的 JSON Schema，外部客户端据此生成类型，例如 TypeScript 用 `json-schema-to-typescript`。协议变化时 `protocol` 加一。

## 远程

客户端可以经 SSH 使用另一台机器上的 Daemon：

```sh
praxis --remote devbox --workspace /srv/app
praxis exec --remote devbox --workspace /srv/app "跑一下测试"
```

- `--remote HOST` 是全局选项，也可以用环境变量 `PRAXIS_REMOTE`。客户端启动 `ssh -T HOST praxis daemon proxy`（不带客户端本地配置与状态目录），在它的标准输入输出上运行本协议。`HOST` 原样交给 `ssh`，所以 `~/.ssh/config` 中的别名、跳板和密钥都可以用。
- 鉴权完全由 SSH 负责，Praxis 不监听网络端口。
- 远程模式下客户端不在本地加载 `Config`、不访问本地状态目录。`--workspace` 是远程机器上的路径（不能依赖本地当前工作目录）；启动需要工作区的方法时未传 `--workspace` 报用法错误，远程的 `~` 由远程 Daemon 展开。
- TUI 恢复标签页等客户端本地状态按远程主机与 project 隔离存储（远程模式存放在本机状态目录 `tui-tabs/` 下，按 `(remote_host, project)` 哈希命名，不与本机路径混淆）。project 是 git common dir 的父目录，非 git 目录就是该目录。
- 连接断开时，远程回合照常运行。客户端重连后用订阅的 `after` 补齐。
- 远程机器上需要已安装同一构建的 `praxis`。`initialize` 报告 `protocol` 不一致时报错退出；`build_match` 为假时在标准错误输出提示版本不一致并继续运行，不替远程重启 Daemon。
- `--remote` 下 `daemon` 子命令仅允许 `daemon status`（映射为 `daemon/status`）与 `daemon stop`（映射为 `daemon/stop`），其余 `daemon start/restart/run/proxy/schema` 报用法错误（退出码 `2`）。

| 能力 | 远程模式下 |
| --- | --- |
| 会话、查询、差异、补全、信任、配置、skills、mcp、doctor、models | 经 RPC 在远程执行（首次询问信任先查 `workspace/trust`，再按用户输入写入） |
| `/copy` | OSC 52 写入本地终端的剪贴板，不受影响 |
| 登录 | `praxis --remote ... auth login/logout` 报用法错误，提示在远程机器上直接运行；TUI 发现远程未登录时同样提示 |
| `exec --foreground` | 不支持，`--remote` 与 `--foreground` 同时出现时报用法错误 |

[Bridge](bridge.md) 同样可以经 `praxis daemon proxy` 连接远程 Daemon，bridge 不必和 Daemon 在同一台机器上。
