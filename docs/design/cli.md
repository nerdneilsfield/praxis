# CLI · 脚本与命令行入口

[设计哲学](SPEC.md) · [Core](core.md) · [TUI](tui.md) · [Daemon](daemon.md) · [ACP](acp.md)

CLI 负责把命令行参数和脚本标准输入翻译成对 Core 或 Daemon 的明确请求，并按可编程规范输出结构化结果与退出码。无论是 CI 自动化运行 `exec` 还是人在终端继续同一会话，底层共享同一套状态机与历史库。

## 设计原则

**一个意图对应唯一写法。** 创建或续接会话使用根命令或 `exec` 的 `--session` / `--last`；读取或变更某个已有会话一律统一使用 `praxis session <ID> <操作>`，不保留重复写法。

**终端语法不渗透到 Core。** 斜杠命令只在 TUI 输入框内有效；CLI 始终使用子命令和结构化参数。向 `praxis exec '/models'` 传参时，这七个字符会原样作为用户消息提交给模型。

**只读查询不阻塞且无副作用。** 查询会话概况、用量、上下文、最后答复、模型列表与待交付消息不会创建空会话，也不等待正在占用写入锁的模型回合。

**运行模式显式受控。** 一条命令在前台独立执行还是托管在后台 Daemon，完全由命令选项显式指定，不随状态目录中是否碰巧残留 socket 而隐式切换。

## 命令树

```text
praxis [启动选项] [PROMPT]
praxis exec [启动选项] [--json] [--foreground] [--yes] <PROMPT>
praxis groups
praxis group <NAME> create | show | send [--to TO] [--how HOW] <TEXT> | cancel
praxis sessions [--all] [--json]
praxis session <ID> <子命令>
praxis models [--refresh] [--json]
praxis auth login <PROVIDER> | logout <PROVIDER> | status [--json]
praxis skills [--json]
praxis mcp [--json]
praxis trust status | allow | deny
praxis config show [--sources] [--json]
praxis daemon start | stop | restart | status | run | proxy | schema
praxis doctor [--json]
praxis acp
praxis host <子命令>
```

### 选项作用域

- **全局选项**（适用于任意命令与子命令）：`--workspace <DIR>`、`--config <FILE>`、`--state-dir <DIR>`、`--remote <HOST>`（或环境变量 `PRAXIS_REMOTE`）、`-h`/`--help`、`-V`/`--version`（没有 `version` 子命令）。
- **会话启动选项**（仅存在于根命令 `praxis` 与 `praxis exec` 上）：`--session <ID>`（与 `--last` 互斥）、`--last`、`--model <NAME>`、`--effort <LEVEL>`、`--base-url <URL>`。全局选项不与任何子命令参数同名冲突。

`--remote <HOST>` 启动 `ssh -T <HOST> praxis daemon proxy` 在标准输入输出上承载 JSON-RPC 协议，不可与 `--foreground` 同时使用，也不加载本机配置文件；在远端模式下需要工作区的命令要求显式指定 `--workspace`。`daemon proxy` 把标准输入输出与本机 `daemon.sock` 双向转发；`daemon schema` 输出全部请求、结果与通知类型的 JSON Schema。

`sessions` 列出当前工作区的会话；加 `--all` 时覆盖全部工作区，并将子会话缩进两空格列在其父会话下方。因为历史库不存储墙钟时间戳，列表按最近事件先后排列并输出会话 ID、工作区、`last_seq`、运行状态、活动回合、`name`（若已命名）与 `pending` 待交付数；运行状态合并自 Daemon。

### 会话操作 `praxis session <ID>`

`<ID>` 支持完整会话 ID、至少 6 位唯一前缀或全局唯一的会话名称。

| 意图 | 操作 | 执行路径 |
| --- | --- | --- |
| 查询状态 | `show`、`context`、`usage`、`reply`、`pending`（均支持 `--json`） | Daemon 只读 WAL 查询 |
| 跟随进度 | `attach [--after SEQ]` | Daemon `session/subscribe` |
| 停止回合 | `cancel [--turn TURN]` | Daemon `turn/cancel` |
| 运行中收件 | `queue [--replace SEQ] <TEXT>`、`steer [--turn TURN] [--replace SEQ] <TEXT>`、`redirect [--turn TURN] <TEXT>`、`dismiss <SEQ>` | Daemon 收件箱 RPC |
| 调整工作视图 | `fold [--through SEQ]`、`unfold`、`pin <SEQ>`、`unpin <SEQ>`、`reload` | Daemon `control/apply` |
| 切换模型参数 | `model [--json] [NAME]`、`effort [--json] [LEVEL]` | 省略参数调 `session/show`；传参调 `control/apply` |
| 整理与摘要 | `compact`、`refine [--global] [--yes]`、`distill [--yes] <GOAL>` | Daemon `turn/start` |
| 派生与还原 | `fork`、`revert [--yes]` | Daemon `session/fork` 与 `session/revert` |
| 命名、回调与隔离 | `name <NAME>`、`watches`、`unwatch <WATCH>`、`worktree remove [--force]` | Daemon 元数据、回调与 Worktree 管理 RPC |

`reply` 将最近一条助手答复文本原样输出到 `stdout`，可直接管道传递给系统剪贴板工具。`model` / `effort` 设置仅作用于指定既有会话，不创建新会话；`name` 在模型执行回合内（`PRAXIS_HOST` 已设置时）调用会返回错误并拒绝改名。

## `exec`：非交互执行

`praxis exec` 向模型提交 `<PROMPT>` 并等待该回合结束，`<PROMPT>` 为 `-` 时从 `stdin` 读取全文保留空白与缩进。

### 托管方式

默认接入后台 Daemon（尚未运行时自动启动）。调用方断开只释放事件订阅，其余客户端可随时使用 `session <ID> attach`、`steer` 或 `cancel` 介入同一回合；`exec` 向 `stderr` 依次输出 `session <id>`、`turn <turn_id>` 以及每次程序调用首行 `{language} $ <首行>`。

传入 `--foreground` 时在当前进程内直接运行 Core 并持有会话写入权，回合结束立即退出进程，适合一次性容器与自动化 CI 测试。在此模式下，其他终端只可只读查询历史库，无法发送收件箱指令或取消该会话。

### 输出约定

`stdout` 专用于交付机器或下游程序消费的结果；其余运行进度、确认提示与诊断信息均写入 `stderr`：

| 输出模式 | 标准输出 (`stdout`) | 标准错误 (`stderr`) |
| --- | --- | --- |
| 默认文本模式 | 最终助手答复原文 | 会话 ID、回合 ID、调用进度、确认提示与错误 |
| `--json` 模式 | JSONL 事件流（每行一个事件对象） | 错误信息 |

`--json` 流输出的事件语义与 Core 对齐，每个对象都携带 `type` 与 `session_id`，回合内部事件额外携带 `turn_id`，落盘历史对应的事件额外携带 `seq`：

| `type` | 语义 | 附加关键字段 |
| --- | --- | --- |
| `session.started` | 会话就绪 | `model`、`effort`、`created` |
| `turn.started` | 回合受理 | `turn_id` |
| `message.delta` | 实时助手输出增量 | `text` |
| `item.started` / `item.completed` | 程序执行开始或结束 | `call_id`、`language`（`bash` / `python`）、`code`；结束时带 `exit_code`、`output_id`、`timed_out` |
| `message.completed` | 一段完整的助手输出文本 | `text` |
| `turn.completed` | 回合正常完成 | `text`、`usage`（缺失统计为 `null`） |
| `turn.failed` | 回合失败 | `reason` |
| `turn.cancelled` | 回合被取消 | `reason` |

其余单条查询命令在携带 `--json` 时均输出单个 JSON 对象。

### 退出码

| 退出码 | 含义 |
| --- | --- |
| `0` | 命令成功；对于 `exec` 表示回合完成 |
| `1` | 执行失败，包括回合失败、配置报错、Daemon 拒绝或未获人工确认 |
| `2` | 命令行参数或运行条件不满足（如非终端启动 TUI） |
| `3` | 回合被取消 |
| `130` | `exec` 运行期间收到第二次 `Ctrl+C` 强行退出 |

运行 `exec` 期间按第一次 `Ctrl+C` 会向 Daemon 或前台回合发起取消，并在收到 `turn_cancelled` 后正常退出；在收到 `stdout` 管道关闭时（SIGPIPE），CLI 优雅停止输出并返回 `0`，由 Daemon 托管的回合不受影响继续执行。

### 确认约定

`refine`、`distill` 与 `revert` 在更改磁盘文件之前触发人工确认：

- **交互终端**：在 `stderr` 打印完整 diff 或待修改路径预览并请求输入 `y`/`yes`（或通过已授权 TUI/Bridge 的 `decision/answer` 应答）。
- **非交互终端**：若标准输入不是终端且未传入 `--yes`，命令直接拒绝更改并在 `stderr` 列出被拒路径，以退出码 `1` 结束。传入 `--yes` 自动批准本次命令中的全部确认。

## 宿主命令

回合内部运行的 Bash 与 Python 进程通过 `praxis host` 访问当前回合持有的数据与能力。命令列表见 [Core 的宿主接口](core.md#哪些能力仍然需要宿主)。

`host` 命名空间完全依托局部连接环境变量 `PRAXIS_HOST` 与 `PRAXIS_CALL_TOKEN` 识别当前执行上下文，不改变其他 CLI 子命令的语义，输出统一为单行 JSON。在未处于回合执行环境中的普通终端里运行 `praxis host` 会报错拒绝。

## 环境检查与项目信任

`praxis doctor` 逐项输出 `ok`、`warn` 或 `FAIL` 状态并检查工作区、配置文件、凭据、Daemon 状态与外部工具依赖；只有包含至少一项 `FAIL` 时退出码才为 `1`。配置存在语法或未知字段错误时，`doctor` 将其列为一项失败诊断并继续完成其余工具检查。帮助信息、`--version`、`daemon` 生命周期子命令与 `auth` 登录管理可在无有效模型配置下运行。

项目信任状态使用 `praxis trust status` 只读查询，由 `praxis trust allow` 与 `praxis trust deny` 显式授权或撤销。
