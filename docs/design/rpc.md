# RPC · Daemon 的客户端协议

[设计哲学](SPEC.md) · [Daemon](daemon.md) · [Bridge](bridge.md) · [TUI](tui.md) · [CLI](cli.md)

TUI、CLI、ACP、飞书 bridge 以及经 SSH 连接的远程终端，都通过同一套 JSON-RPC 2.0 协议使用 Daemon。本文取代 [Daemon](daemon.md#线格式) 中逐个 op 定义的线格式；旧格式直接删除，所有客户端一起迁移。

旧格式一条连接只能执行一个 op，回复只能按顺序对应，帧类型逐个 op 自定，错误只有一段字符串，也没有机器可读的定义。外部语言写的 bridge 必须照着文档手抄类型。JSON-RPC 解决这些问题，而且与 ACP、LSP、codex app-server 的做法一致。

## 传输

- 消息是 JSON-RPC 2.0，每行一条 JSON，以 `\n` 结尾。
- 本机客户端连接 `state/daemon.sock`，权限仍是 `0600`。
- `praxis daemon proxy` 连接本机的 `daemon.sock`（Daemon 未运行时先启动它），把标准输入输出与 socket 双向转发。远程客户端经 SSH 运行它，见[远程](#远程)。
- 一条连接是长连接，可以同时有多个请求和多个订阅。请求带 `id`，响应按 `id` 对应，顺序不保证。
- Daemon 用 `jsonrpsee` 的 `RpcModule` 注册方法和订阅，由一小段传输代码逐行读取请求、交给 `raw_json_request`、写回响应和通知。RPC 层运行在 tokio 上，会话写入等阻塞工作交给 `spawn_blocking`。

## 握手

连接后的第一个请求必须是 `initialize`：

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"client":{"name":"praxis-tui","version":"0.1.0"},"build":"<构建标识>"}}
```

结果为 `{"protocol":1,"version":"0.1.0","build":"<构建标识>","build_match":true,"pid":1234}`。`build_match` 为假时，本机客户端按现有规则重启 Daemon，远程客户端只提示版本不一致。其他方法在 `initialize` 之前调用会返回错误。

## 方法

方法名按领域分组。参数和结果的字段沿用 [Daemon](daemon.md)、[Bridge](bridge.md)、[Agents](agents.md) 和 [Orchestration](orchestration.md) 中已有的命名。写操作都接受可选的 `origin`，按 [Bridge](bridge.md#信任模型) 的规则检查；`turn/start` 和 `inbox/*` 接受可选的 `client_msg_id`。

| 方法 | 参数 | 结果 |
| --- | --- | --- |
| `turn/start` | `workspace`、`turn`、`session_id?`、`model?`、`effort?`、`base_url?` | `{session_id, turn_id, created, model, effort, duplicate?}`，受理后立即返回 |
| `turn/cancel` | `session_id`、`turn_id?` | `{turn_id}` |
| `inbox/queue` | `session_id`、`text`、`replaces?` | `{seq, turn_id?, replaces?, duplicate?}` |
| `inbox/steer` | `session_id`、`text`、`turn_id?`、`replaces?` | `{seq, turn_id, retained, replaces?, duplicate?}` |
| `inbox/redirect` | `session_id`、`text`、`turn_id?` | `{seq, turn_id, duplicate?}` |
| `inbox/dismiss` | `session_id`、`seq` | `{seq}` |
| `control/apply` | `session_id`、`control`、`base_url?` | `{report}` |
| `decision/answer` | `session_id`、`decision_id`、`accepted` | `{resolved}`，已被别人回答时为 `already_resolved` 错误 |
| `session/revert` | `session_id` | 开启撤销预览的待决定事项，回答后返回 `{text}` |
| `session/fork` | `session_id` | `{session_id}` |
| `sessions/list` | `workspace?`、`all?` | 会话摘要数组，含运行状态、父会话、名字、组、待交付数量、待决定事项 |
| `session/show`、`session/usage`、`session/context`、`session/reply`、`session/pending` | `session_id` | 与 CLI 同名查询的 `--json` 输出相同 |
| `session/history` | `session_id`、`after`、`limit?` | 事件数组 |
| `models/list` | `refresh?` | 模型目录 |
| `workspace/trust` | `workspace`、`set?` | `{trust}` |
| `workspace/diff` | `workspace` | 相对 HEAD 的差异文本，包括未跟踪文件 |
| `workspace/complete` | `workspace`、`prefix` | 路径补全候选 |
| `auth/status` | 无 | 各账号的登录状态 |
| `daemon/status` | 无 | `{pid, version, sessions}` |
| `daemon/stop` | 无 | `{}`，有活动工作时报错 |

[Agents](agents.md) 与 [Orchestration](orchestration.md) 中给用户使用的会话命名、回调、组和 worktree 操作，以 `session/name`、`session/watches`、`session/unwatch`、`group/*`、`session/worktreeRemove` 等方法提供，参数与对应的 CLI 命令一致。模型在执行中调用的宿主请求不经过本协议，仍使用每次执行一个的宿主 socket，见 [Core](core.md)。

查询由 Daemon 用只读连接读取 SQLite，不等待会话写入者，所以会话忙时查询也立即返回。客户端不再直接打开状态目录，本机与远程走同一条路径。

## 订阅

订阅用 `jsonrpsee` 的订阅机制：订阅方法返回订阅 ID，之后的数据以通知送达，取消订阅或断开连接即结束。

| 订阅方法 | 参数 | 通知 |
| --- | --- | --- |
| `session/subscribe` | `session_id`、`after` | `session/event`（已提交的事件，带 `seq` 和 `cursor`）、`session/delta`（`turn_id`、`delta`，只用于实时显示）、`session/state`（`caught_up`、`busy`、`turn_id`） |
| `events/watch` | `after?`、`workspace?` | `events/event`（生命周期事件，带 `session_id`、`workspace`、`cursor`）、`events/state`（`caught_up`） |

`session/subscribe` 与旧的 `attach` 一样，先订阅再从 `after` 之后补读，补读与实时之间可能有重复，客户端按 `seq` 或 `cursor` 去重。补读结束后发一次 `session/state`，`caught_up` 为真。订阅不会因为回合结束而结束，空闲的会话之后开始的回合也会推送，所以 TUI 的每个标签页只需要一个订阅。

开始回合和跟随回合是两个调用：客户端先 `session/subscribe`（新会话在 `turn/start` 返回后再订阅，`after` 取 0），再 `turn/start`。回合的结果就是订阅里的 `turn_finished`、`turn_failed` 或 `turn_cancelled` 事件。

## 错误

使用 JSON-RPC 的标准错误码表示协议错误（`-32700` 解析失败、`-32601` 方法不存在、`-32602` 参数不合法）。Praxis 的业务错误使用 `-32000`，`data.code` 给出原因：

| `data.code` | 含义 |
| --- | --- |
| `not_found` | 会话、事件或事项不存在 |
| `busy` | 会话有活动回合或撤销，操作不能并行 |
| `already_resolved` | 待决定事项或问题已被回答 |
| `denied` | 带 `origin` 的请求超出 `[[remote]]` 的权限 |
| `limit` | 超出并发或节奏限制 |
| `invalid` | 参数在语义上不成立，例如 `foreground` 进程持有该会话 |
| `failed` | 其他失败，`message` 给出原因 |

## 类型定义

请求参数、结果和通知都是 Rust 中带 `serde` 与 `schemars` 派生的类型。`praxis daemon schema` 输出完整的 JSON Schema，外部客户端据此生成类型，例如 TypeScript 用 `json-schema-to-typescript`。协议变化时 `protocol` 加一。

## 远程

客户端可以经 SSH 使用另一台机器上的 Daemon：

```sh
praxis --remote devbox --workspace /srv/app
praxis exec --remote devbox --workspace /srv/app "跑一下测试"
```

- `--remote HOST` 是全局选项，也可以用环境变量 `PRAXIS_REMOTE`。客户端启动 `ssh -T HOST praxis daemon proxy`，在它的标准输入输出上运行本协议。`HOST` 原样交给 `ssh`，所以 `~/.ssh/config` 中的别名、跳板和密钥都可以用。
- 鉴权完全由 SSH 负责，Praxis 不监听网络端口。
- `--workspace` 是远程机器上的路径。
- 连接断开时，远程回合照常运行。客户端重连后用订阅的 `after` 补齐。
- 远程机器上需要已安装同一构建的 `praxis`。`initialize` 报告构建不一致时，客户端提示版本不一致，不替远程重启 Daemon。

| 能力 | 远程模式下 |
| --- | --- |
| 会话、查询、差异、补全、信任 | 经 RPC 在远程执行 |
| `/copy` | OSC 52 写入本地终端的剪贴板，不受影响 |
| 登录 | 在远程机器上运行 `praxis auth login`。TUI 发现远程未登录时提示这一点 |
| `exec --foreground` | 不支持，`--remote` 与 `--foreground` 同时出现时报用法错误 |

[Bridge](bridge.md) 同样可以经 `praxis daemon proxy` 连接远程 Daemon，bridge 不必和 Daemon 在同一台机器上。
