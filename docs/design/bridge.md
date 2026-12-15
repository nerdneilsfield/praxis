# Bridge · 从别处接手工作

[设计哲学](SPEC.md) · [Daemon](daemon.md) · [TUI](tui.md)

用户离开电脑后，仍想在手机上看到构建做完了没有、补一句要求、批准一次写入。飞书、Telegram、Slack 或网页都可以作为这样的渠道。Praxis 不为每个渠道写一套集成，而是让 Daemon 提供一组渠道无关的操作和通知；每个渠道由一个独立的 bridge 进程接入，负责鉴别渠道上的用户、把消息转成 Daemon 请求、把通知渲染成渠道里的卡片。

此前为 paseo、orca 和 herdr 写的三个飞书接入几乎是同一份代码的三次移植：会话绑定、本地排队、消息去重、轮询差分、判断回合是否真正结束、审批回复。其中多数是因为被控工具没有结构化的事件和队列。Praxis 的 Daemon 已经持有收件箱、回合事件和取消信号，本设计补上剩下的部分，使 bridge 只剩渠道相关的代码。

## 形态

Bridge 是普通进程，像 TUI 和 ACP 一样连接 `state/daemon.sock`，使用 [Daemon 线格式](daemon.md#线格式)。用户可以用任何语言写 bridge；协议是逐行 JSON，不需要 SDK。

Daemon 可以代为启动 bridge。配置中每个 `[[bridge]]` 项给出名称、命令和参数：

```toml
[[bridge]]
name = "feishu"
command = "praxis-feishu"
args = ["--config", "~/.config/praxis-feishu.toml"]
```

Daemon 启动时运行它们，停止时结束它们，bridge 的输出写入 `state/bridge-<name>.log`，每次启动时清空。Bridge 退出后 Daemon 把退出状态写进自己的标准错误，不自动重启；启动失败的也只记录。停止时 Daemon 先向 bridge 发出 SIGTERM，五秒后仍在的进程被强制结束。不在配置中的 bridge 可以由 systemd 等外部工具启动，行为相同。

`[[bridge]]`、`[[remote]]` 和 `[decisions]` 只从 Daemon 自己的用户配置读取：`--config`、`PRAXIS_CONFIG` 或默认路径，`praxis daemon start` 会把调用方用 `--config` 指定的文件传给后台。Daemon 启动时读一次，修改后要重启。

不采用 Daemon 内置 HTTP 服务，因为它要求 Daemon 自己处理网络鉴权，扩大了攻击面。不复用 ACP，因为 ACP 是编辑器协议，没有会话列表、收件箱、跨会话通知和待决定事项。

## 信任模型

远程渠道能发消息，就能让模型执行任意代码。所以边界划在两处。

Bridge 负责证明“渠道上的这个人是谁”。它用渠道自己的机制校验发送者，例如飞书的 `open_id`、只接受私聊、拒绝被转发到群里的卡片，然后在每个请求上标出 `origin`：`{"channel": "feishu", "user": "ou_..."}`。

Daemon 负责决定“这个人能做什么”。配置中的 `[[remote]]` 列出允许的来源和各自的权限：

```toml
[[remote]]
channel = "feishu"
user = "ou_xxx"
allow = ["read", "message", "decide"]
workspaces = ["~/src/praxis"]
```

| 权限 | 包含的操作 |
| --- | --- |
| `read` | `watch`、`attach`，以及 bridge 自己读取 SQLite |
| `message` | `turn {"message"}`、`queue`、`steer`、`redirect`、`dismiss`、`cancel` |
| `control` | `control`，以及 `turn` 的压缩、整理和提炼 |
| `decide` | `decide`，即回答写入确认和撤销预览 |

带 `origin` 的请求只能作用于 `workspaces` 中且已被信任的工作区。不在配置中的来源一律返回 `error`。没有 `origin` 的请求来自本机用户，权限不受限制。Daemon socket 仍是 `0600`，只有同一用户的进程能连接；bridge 进程本身是可信的，它对 `origin` 的声明是 Daemon 执行策略的依据。

`workspaces` 里的路径可以带 `~`，展开后必须是绝对路径。请求到达时把路径解析成 project 再比较：git 仓库取 git common dir 的父目录，非 git 目录就是该目录。会话是否被允许，看它的 project 是否在这份列表里。工作区是否已信任在请求到达时检查，`watch` 在订阅时检查。表中没有列出的 op（`undo`、`status`、`stop`）对远程来源一律返回 `error`。带 `origin` 的 `watch` 不带 `workspace` 时，只转发该来源被允许且已信任的 project。

带 `origin` 的写操作把它记入产生的历史事件（`inbox_queued`、`user_message`、`decision_resolved` 等的 `origin` 字段）。用户在任何终端都能看到某条消息或某次批准来自哪个渠道的谁。

## Daemon 侧

本设计对 Daemon 增加四项能力。TUI 同样使用它们。

### 全局订阅 `watch`

`attach` 只订阅一个会话。远程渠道和空闲的 TUI 需要知道所有会话里发生了什么，所以新增 `watch`：

| op | 必填字段 | 可选字段 | 返回的帧 |
| --- | --- | --- | --- |
| `watch` | 无 | `after`、`workspace`、`origin` | `watching`、`after` 之后的 `event`、`caught_up`，之后持续转发 |

`watch` 只转发会话生命周期事件：`turn_started`、`turn_finished`（带答复全文）、`turn_failed`、`turn_cancelled`、收件箱事件、`decision_opened`、`decision_resolved`、`agent_spawned`。其中 `turn_started` 是新增的事件种类，在回合登记时写入，字段为回合类型（消息、压缩、整理、提炼）和 `origin`；新会话的第一个 `turn_started` 就是它出现的信号。`watch` 不转发模型输出的增量，需要实时显示答复的客户端再对具体会话 `attach`。

每个 `event` 帧在 `seq` 之外带 `cursor`，即事件在历史库中的全局顺序号。客户端保存最后处理的 `cursor`，重连时作为 `after` 传入，Daemon 从历史库补读中间的事件。Bridge 由此在重启后恢复，不需要自己保存会话状态。

`watching` 帧没有其他字段，`after` 省略时取 0。转发的 `event` 帧另带 `session_id`、`workspace` 和 `project`。同一条连接上，实时事件按 `cursor` 递增到达；`caught_up` 之后的最初几帧可能与补读重复，`cursor` 相同，按 `cursor` 去重即可。

`turn_started` 的 payload 是 `kind`（`message`、`compact`、`refine`、`distill`）和 `origin`。只有经 Daemon 运行的回合写它；`exec --foreground` 直跑和子智能体的回合没有这个事件。回合在自己的结束事件之前失败或被取消时（例如压缩请求返回了工具调用），Daemon 补写 `turn_failed` 或 `turn_cancelled`，bridge 据此定稿卡片；没有可压缩内容的压缩回合只写 `turn_started`。

### 待决定事项

今天，写入确认（`confirm`）和撤销预览（`undo_confirm`）只发给发起请求的那条连接，发起者断开就按拒绝处理。远程渠道往往不是发起者，于是无法回答。

改为：需要人决定时，会话写入事件 `decision_opened`，字段为 `decision_id`、`kind`（`write` 或 `undo`）、`summary`、`paths` 和 `diff`。所有订阅该会话的连接和所有 `watch` 都会收到它。任何有权限的客户端用 `decide` 回答：

| op | 必填字段 | 可选字段 | 返回的帧 |
| --- | --- | --- | --- |
| `decide` | `session_id`、`decision_id`、`accepted` | `origin` | `decided`，或 `error`（`already_resolved`） |

先到的回答生效，Daemon 在会话的写入者里完成判断，随后写入 `decision_resolved`（带 `accepted` 和 `origin`），其他客户端据此关闭各自的确认框或卡片。发起者断开不再视为拒绝。`praxis exec` 在非终端下立即回答拒绝，`--yes` 时回答接受，行为与 [CLI](cli.md) 的规定一致。

没有人回答时，事项默认一直等待，直到被回答或回合被取消。长时间任务可以按事项种类设定超时后的默认回答：

```toml
[decisions.write]
timeout = "20m"
on_timeout = "accept"   # 或 "deny"

[decisions.undo]
timeout = "10m"
on_timeout = "deny"
```

设定了超时的事项，`decision_opened` 带 `expires_at` 和 `on_timeout`，TUI 和远程卡片据此显示倒计时和到期后的结果。到期时 Daemon 按 `on_timeout` 回答，`decision_resolved` 的 `origin` 为 `{"channel": "timeout"}`，用户事后能看出这次写入是自动批准的。到期前任何人回答，都以人的回答为准。这两项只从用户配置读取，工作区里的配置文件不能设置，避免仓库内容替用户批准写入。`timeout` 的写法如 `90s`、`20m`、`1h`；`on_timeout` 省略时为 `deny`。

几个字段的取值：`decision_id` 是随机的 128 位十六进制串。`summary` 对写入是 `write <路径>`，对撤销是预览的首行；`paths` 是涉及的文件；`diff` 对撤销是预览全文。`expires_at` 是 Unix 毫秒时间戳。`decision_resolved` 的 payload 是 `decision_id`、`accepted` 和回答者的 `origin`，本机用户回答时不带 `origin`。回合被取消时，没有回答的事项按拒绝写入 `decision_resolved`，不带 `origin`。`decide` 和其他 op 一样独占一条连接。

### 幂等

渠道会重复投递同一条消息。`turn`、`queue`、`steer` 和 `redirect` 接受可选的 `client_msg_id`。Daemon 在历史库中记录它与产生的会话和 seq；同一 `client_msg_id` 再次到达时，返回第一次的结果并标记 `duplicate: true`，不再执行。飞书 bridge 直接用飞书的 `message_id`。

第一次请求没有被受理时，这个 id 不保留，重发会再执行一次；上一个 Daemon 留下的、没有回答的 id 在启动时清理。重复的 `turn` 只得到 `accepted`，不跟随回合，需要答复时对会话 `attach`。

### 来源字段

上述写操作都接受可选的 `origin`，按[信任模型](#信任模型)检查权限并记入事件：`turn_started`、收件箱事件、消息回合的 `user_message` 和 `decision_resolved`。`cancel` 产生的 `turn_cancelled` 不带 `origin`。

## Bridge 侧的职责

以下是 Daemon 不承担、留给每个 bridge 的事情：

- 校验渠道用户身份，拒绝非本人或非私聊的输入；
- 把渠道里的一个对话或话题绑定到一个会话，保存在 bridge 自己的状态里；
- 渲染：一个回合一张卡片，最多每秒更新一次；回合结束时更新卡片，再单独发一条消息触发手机通知；长答复截断并给出继续阅读的方式；
- 把卡片上的按钮转成 `decide`、`cancel` 或 `steer`。

Bridge 不需要自己排队、轮询或判断回合是否结束，这些由 Daemon 的收件箱和事件给出。

## 飞书 bridge 的主要流程

1. 启动时连接 Daemon，发送 `watch`，`after` 取上次保存的 `cursor`。
2. 收到飞书消息，校验发送者，查出绑定的会话。会话空闲时发 `turn {"message"}`，有活动回合时发 `queue`；用户用 `/steer` 前缀时发 `steer`。请求带 `origin` 和 `client_msg_id = message_id`。
3. 收到该会话的 `turn_started` 后发一张回复卡片，并对会话 `attach`，把增量按秒合并后更新卡片。
4. 收到 `decision_opened` 时发审批卡片。用户点击后发 `decide`，按返回的 `decided` 或 `already_resolved` 更新卡片。
5. 收到 `turn_finished` 或 `turn_failed` 时定稿卡片，再发一条完成提醒，保存 `cursor`。
6. 断线或重启后回到第 1 步，Daemon 补齐中间的事件。

## 不做的事

不在 Daemon 中实现任何具体渠道。不支持附件和图片输入。不提供多人共享同一会话的角色模型，`[[remote]]` 只按来源授权。
