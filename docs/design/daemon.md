# Daemon · 让工作独立于窗口

[设计哲学](SPEC.md) · [Core](core.md) · [CLI](cli.md) · [TUI](tui.md)

用户从笔记本发起构建，合上屏幕，再从另一台机器经 SSH 回到开发机。构建属于开发机上的会话。新终端应当能看到刚发生的事，继续提供输入，或明确停止这次工作。

## 当前服务

Daemon 是 Core 的本地常驻宿主。CLI 可以在前台直接运行 Core，TUI 可以按需启动后台。托管改变了谁持有任务，模型及工具仍由同一套 Core 驱动。

| 层级 | 持有的内容 | 工作结束时 |
| --- | --- | --- |
| 服务 | 本地监听、构建身份、活动会话和订阅关系 | 释放监听。历史和产物留在状态目录 |
| 会话 | 工作区、配置快照、事件序列、当前写入权 | 写入权释放，下一次可以恢复 |
| 回合 | 用户任务、取消信号、子任务、变更记录和后台进程 | 记录结束状态，回收仍由本回合持有的进程 |
| 执行 | 本次程序、宿主调用及输出流 | 程序退出，调用结果与产物引用可供后续使用 |

客户端拥有草稿、界面焦点和订阅位置。关掉客户端只释放它的订阅。已提交任务与尚在本地排队的草稿有不同的归属。

### 受理与交付

本地 Unix socket（状态目录下的 `daemon.sock`）传输逐行 JSON。每个连接提交一个操作并接收返回流。控制操作携带明确的参数，用户消息保留原文。

| 请求 | 语义 |
| --- | --- |
| `turn` | 在会话中开始一个回合：用户消息、压缩、记忆整理或提炼。服务登记回合后返回 `accepted`，执行中转发事件，结束时返回结果和 `idle` |
| `control` | 由会话写入者执行、不产生回合的操作：设置模型或推理强度、折叠、展开、固定、解除固定、重新加载入口 |
| `attach` | 指定会话和最后已读序号 `after`，收到 `subscribed` 后补读历史，`caught_up` 表示追上实时进度 |
| `cancel` | 指向会话和具体回合。`cancelled` 表示已受理，最终结果由回合记录给出 |
| `queue` | 会话忙时保存消息，当前回合正常结束后作为下一回合；会话空闲时立即开始新回合。带 `replaces` 时同时放弃一条待交付消息 |
| `steer` | 补充到活动回合的下一次推理。回合已关闭收件箱时保留为未交付。带 `replaces` 时同时放弃一条待交付消息 |
| `redirect` | 取消活动回合，暂停已有排队和未交付的补充，结算后以新方向开启新回合 |
| `dismiss` | 按事件序号放弃一条待交付消息。消息已在交付中时被拒绝 |
| `undo` | 向发起端交付 `undo_confirm` 预览，依据 `answer` 处理文件 |
| `status`、`stop` | 查询服务身份与活动工作，或请求服务结束监听 |

受理前的错误由 `error` 返回，受理后的失败由 `failed` 返回。

查询不经过 Daemon。会话列表、用量、上下文、最近答复、待交付消息和模型目录都由客户端直接读取 SQLite WAL 或本地目录，不等待会话写入者。Daemon 只承担需要写入者、取消信号或实时订阅的操作。

### 线格式

请求是带 `op` 字段的 JSON 对象。服务按表中顺序返回帧，每帧一行，带 `type` 字段。任何操作在受理前都可能返回 `error`（字段 `message`），表中不再重复。

| op | 必填字段 | 可选字段 | 返回的帧 |
| --- | --- | --- | --- |
| `turn` | `turn`（见下文）、`workspace` | `session_id`、`config`、`model`、`effort`、`base_url` | `accepted`（`session_id`、`turn_id`、`model`、`effort`、`created`，不含内存统计）、若干 `event` 与 `response.output_text.delta`、可能的 `confirm`、`result`（`text`）或 `failed`（`reason`）、`idle` |
| `control` | `session_id`、`workspace`、`control`（见下文） | `config`、`base_url` | `done`（`report`）。会话有活动回合或撤销，或会话由 `--foreground` 进程持有时为 `error` |
| `attach` | `session_id`、`after`（非负） | 无 | `subscribed`、`after` 之后的 `event`、`caught_up`。`subscribed.busy` 为真时继续转发 `event`、`delta`、`result` 或 `failed`，到 `idle` 结束；否则在 `caught_up` 后结束 |
| `cancel` | `session_id` | `turn_id`、`workspace` | `cancelled`（`turn_id`），目标不是活动回合时为 `error`。省略 `turn_id` 时取消受理时的活动回合 |
| `queue` | `session_id`、`text`、`workspace` | `replaces`、`config`、`model`、`base_url` | `queued`（`seq`、`turn_id`、`replaces`）。会话忙时 `turn_id` 为空；空闲时已启动新回合，`turn_id` 为新回合 |
| `steer` | `session_id`、`text` | `replaces`、`turn_id` | `steered`（`turn_id`、`seq`、`retained`、`replaces`） |
| `redirect` | `session_id`、`text` | `turn_id` | `redirected`（`turn_id`、`seq`） |
| `dismiss` | `session_id`、`seq`、`workspace` | 无 | `dismissed`（`seq`） |
| `undo` | `session_id`、`workspace` | `config` | `undo_confirm`（`preview`）、`result`（`text`） |
| `status` | 无 | `build` | `status`（`pid`、`version`、`build_match`、`sessions`）。`sessions` 是数组，每项含 `session_id`、`busy`、`turn_id`、`subscribers` |
| `stop` | 无 | 无 | `stopped`。有活动工作时为 `error` |

`replaces` 是本会话一条待交付消息的 seq。`queued` 和 `steered` 只在请求带 `replaces` 时返回该字段。

`turn` 字段取以下形式之一：`{"message": TEXT}`、`{"compact": {}}`、`{"refine": {"global": BOOL}}`、`{"distill": {"goal": TEXT}}`。只有 `message` 可以省略 `session_id`，此时服务新建会话，`accepted.created` 为真；`model`、`effort` 和 `base_url` 只对新建的会话生效。`message` 的文本原样交给模型，服务不解析斜杠命令。

`control` 字段取以下形式之一：`{"set_model": NAME}`、`{"set_effort": LEVEL}`、`{"fold": {"through": SEQ}}`（`through` 可为 `null`，表示折叠到最新）、`{"unfold": {}}`、`{"pin": SEQ}`、`{"unpin": SEQ}`、`{"reload": {}}`。`done.report` 是给人看的结果说明。`base_url` 只用于按它解析 `set_model` 的目录。

`turn`、`control`、`queue`、`steer`、`redirect`、`dismiss`、`undo`、`attach`、`cancel` 收到不存在的 `session_id` 时返回 `error`，不为它登记任何会话状态。

`confirm`（`path`、`diff`）和 `undo_confirm` 要求发起端在同一连接上回复 `{"type": "answer", "accepted": true}`。断开、超时或其他回复都按拒绝处理。

`event` 帧是已提交的历史事件，字段为 `seq`、`turn_id`、`kind` 和 `payload`，种类见 [Core](core.md#会话事件种类)。`inbox_queued`、`inbox_dismissed` 和会话级折叠不属于任何回合，`turn_id` 取固定值 `inbox` 或 `context-fold`。`response.output_text.delta`（字段 `delta`）只用于实时显示，不进入历史。

`queue`、`steer`、`redirect`、`dismiss` 受理后立即返回，不跟随回合。结果通过同一会话的 `attach` 或 `turn` 订阅者收到的 `event` 观察。`steer` 和 `redirect` 带 `turn_id` 时，必须等于受理时的活动回合，否则返回 `error`，不写事件也不取消任何东西。省略时绑定受理时的活动回合。


### 断开与恢复

同一会话按顺序写入，多个终端可订阅。服务先建立订阅，再补读指定序号以后的持久化事件。实时增量用于显示，已提交事件用于恢复。

假设用户在事件 12 后离开，回来时服务已写到 17。客户端从 12 继续。即使 17 同时出现在补读和实时流中，也只显示一次。终端可以恢复答复，无需再发一次原任务。`exec` 的客户端在连接中断后用 `attach` 补读，补读到 `turn_finished` 就输出答复，补读到 `turn_failed` 或 `turn_cancelled` 就报告原因，按 [CLI](cli.md#退出码) 的退出码结束。

若服务本身中断，启动时从持久化记录恢复。只留下开始记录的操作可能已经改过磁盘。保留“结果未知”这一事实，让用户或模型根据当前工作区决定下一步。

### 安装更新

`daemon start` 启动或复用后台，`daemon run` 在前台提供服务。`daemon status` 展示 PID、版本、构建匹配情况和活动数。活动工作用 `sessions` 查看，该命令把 `status.sessions` 与历史合并。

开发期间同一个版本号会对应不同的可执行文件。当前实现按本地安装文件识别构建。开始新工作时替换空闲的旧后台，避免用户在新版选择器中选中旧服务无法识别的模型。`daemon stop` 和 `daemon restart` 遇到活动任务会报告占用会话。

**读取与执行独立。** 同一会话由一个写入者提交事件。另一个终端查看用量、复制已有答复或浏览上下文时，通过 SQLite WAL 读取已提交的事件，无需等待会话写锁。MCP 连接复用共享的 Tokio 运行时。会话连接与运行资源按实际作用域复用，资源在所属作用域结束时释放。

分叉从已提交的历史创建新会话，保留已取消回合的现场，排除正在执行的回合。待交付消息属于原会话，分叉出的会话没有待交付消息。已交付的消息作为 `user_message` 保留。

### 在运行中交付消息

[Core](core.md#演进--任务进行中改变方向) 定义四种意图。Daemon 负责让多个终端对同一条消息看到相同的状态。已提交的消息由 Daemon 持有，未提交的草稿留在客户端。TUI 在回合运行时把新消息作为 `queue` 提交，`/steer` 和 `/redirect` 分别发送对应操作。

| 操作 | 目标 | 会话记录 |
| --- | --- | --- |
| queue | 会话 | 保存原文和排队顺序。开始下一回合时关联新 turn_id |
| steer | 会话和活动回合 | 保存原文和目标 turn_id。交付时关联进入模型输入的 user_message |
| cancel | 会话和活动回合 | 请求取消，随后记录终止现场 |
| redirect | 会话和活动回合 | 保存新方向，暂停已有 queue 和未交付的 steer，结算后关联新 turn_id |
| dismiss | 会话内待交付消息的 seq | 记录放弃，该消息不再交付 |
| 编辑、重新排队 | queue 或 steer 加 `replaces` | 先记录放弃被替换的消息，再记录新消息，新消息的载荷带 `replaces` |

**接收和交付是两件事。** 服务接收原文后以消息所在事件的 seq 作为引用返回。长命令还在运行时，通信端仍能收件。提交顺序由会话写入者管理，网络连接只订阅。把待交付原文写成用户消息时，同时记录来源 seq。多个待交付补充按收到的顺序进入同一次请求。交付表示已纳入请求，模型执行效果由后续事件说明。

例如，在终端 A 启动构建，终端 B 发来“保留调试符号”后离线。模型给出最终文本之前若已有待交付消息，Core 继续该回合。B 重连后按 seq 补读交付记录，无需重发。若终端 C 已取消任务，尚未交付的内容继续保留，用户可以编辑、取回或重新排队。服务重启后，已经提交的用户消息从历史恢复，尚未提交的操作不会因重新订阅而执行。

改向的新回合完成后，旧队列仍保持暂停，用户可以取回或重新安排。

**编辑与重新排队。** `queue` 和 `steer` 带 `replaces` 时，服务在同一次写入中先记录 `inbox_dismissed`，再记录新消息，并把被替换的消息从内存里的排队、补充和改向中移除。编辑是用同一种操作发新文本。重新排队是用 `queue` 加 `replaces` 发原文，例如把取消后暂停的排队消息，或已保留的补充放回队列。被替换的消息不存在、已放弃或已交付时返回 `error`，什么都不写。

**一条消息要么被放弃，要么被交付。** 服务把消息从队列取出准备交付的那一刻，就在同一把锁下把它标为交付中。此后对它的 `dismiss` 或 `replaces` 返回 `error`（already delivered），消息照常进入模型输入。

**连续两次改向。** 同一回合结算前再次 `redirect`，后一次覆盖前一次。前一次记为 `inbox_dismissed`，不再待交付，也不会开启回合。


### 会话与解释器

Daemon 按 `session_id` 持有 Bash 和 Python 进程。第一次调用某种语言时才启动它。回合结束后释放会话写锁，保留解释器。另一个终端接手同一会话时，可以继续使用此前的变量和函数。空闲解释器不计入活动回合。

分支和委派会话各自启动解释器。取消或改向打断正在运行的程序时，宿主回收对应的进程组，保留另一个空闲解释器。下一次请求的 Meter 列出仍存活的解释器。Daemon 重启后可以恢复历史，进程内的变量随旧进程结束。

### 程序如何调用当前宿主

直接运行时由进程内的 Core 持有任务和宿主调用连接。跨终端补充与改向面向 Daemon 托管的回合。单独的脚本若只想读取历史、用量和上下文，可直接访问已提交记录。

直跑和托管使用相同的回连方式。宿主给每次 Bash 或 Python 调用提供临时本地连接地址和本次调用的凭据。宿主从连接确定 session_id、turn_id 和 execution_id，子命令沿用当前会话的写入者与取消信号。本次调用结束后释放回连端点。委派和等待中的外部请求随所属调用取消。回连是独立于 `daemon.sock` 的另一套协议，不经过 Daemon，每次执行各自建立连接，格式见 [Core](core.md#哪些能力仍然需要宿主)。

`praxis host process start` 把进程交给回合。宿主用独立进程组启动它，返回 taskId 和 outputId。发起它的调用返回或超时后，下一条命令仍能读取同一任务。显式停止或回合结束时，宿主回收进程组，日志仍可通过 outputId 查询。

## 演进 · 后台工作与通知

**让状态主动抵达客户端。** 从已有事件生成跨会话状态变化。关注事项保留来源标识，重新连接时沿用已读位置。人看到的顺序由 [TUI](tui.md#人在别处时) 定义。服务记录等待回应的时间，用户实际花了多少注意力仍需独立判断。

**停止与重启。** 有活动回合时列出对应会话。用户可以选择 `--when-idle`，等当前工作结束后再停止或重启。
