# CLI · 把一次行动交给脚本

[设计哲学](SPEC.md) · [Core](core.md) · [TUI](tui.md) · [Daemon](daemon.md) · [ACP](acp.md)

CI 在夜里提交“找出发布流程中最耗时的步骤”。脚本要拿到最终答复，失败时得到非零退出码，必要时读一份结构化的事件流。第二天早上，开发者在终端里接着同一个会话问“保留调试符号，再比较一次”。两件事走的是同一个 Core 和同一份会话记录。CLI 只负责把参数翻译成明确的操作，再把结果交给下一个程序。

## 设计原则

**一个意图只有一种写法。** 指定会话、续接会话、设置模型，各自只有一个入口。同一个词在不同环境里不能有不同含义。

**终端语法不进入 Core。** 斜杠命令属于 TUI 的输入框。CLI 用子命令和参数表达操作，Core 接收结构化的操作类型，不解析任何文本命令。`praxis exec '/models'` 就是把这七个字符交给模型。

**查询没有副作用。** 列出模型、查看用量、读取上下文都不创建会话，也不等待会话写入者。读取已提交的数据直接走 SQLite WAL。

**托管方式是显式的。** 一条命令是否经过 Daemon，由命令和参数决定，不由状态目录里碰巧有没有 socket 决定。

## 命令树

```text
praxis [--session ID | --last] [PROMPT]     终端里打开 TUI，可带首条消息
praxis exec [--session ID | --last] [--json] [--foreground] [--yes] [PROMPT | -]
praxis sessions [--all] [--json]
praxis session <ID> <操作>
praxis models [--refresh] [--json]
praxis auth login <PROVIDER> | logout <PROVIDER> | status [--json]
praxis skills [--json]
praxis mcp [--json]
praxis trust status | allow | deny
praxis config show [--sources] [--json]
praxis daemon start | stop | restart | status | run | proxy | schema
praxis doctor [--json]
praxis acp
praxis host <宿主操作>                       只供回合内的程序使用
```

`--workspace`、`--config`、`--state-dir` 和 `--remote`（也读自 `PRAXIS_REMOTE`）是全局选项，选择工作区、状态目录或要连接的远程主机。`--remote HOST` 启动 `ssh -T HOST praxis daemon proxy` 在其标准输入输出上运行 JSON-RPC 协议，不与 `--foreground` 同时使用，也不加载本机配置或访问本机状态目录；在远程模式下需要工作区的命令要求显式传 `--workspace`。`daemon proxy` 把标准输入输出与本机 `daemon.sock` 双向转发；`daemon schema` 输出全部请求、结果与通知的 JSON Schema。`--model`、`--effort` 和 `--base-url` 只出现在根命令与 `exec` 上，决定新会话的模型。全局选项不与任何子命令的选项同名。

`--version` 打印版本。没有 `version` 子命令。

`sessions` 列出当前工作区的会话，`--all` 列出全部工作区。每一项包括会话 ID、工作区、最近事件序号 `last_seq`、运行状态、活动回合和待交付消息数；历史库没有墙钟列，因此不显示最近活动时间，只按最近事件的先后排序。运行状态来自 Daemon；Daemon 没有运行时，所有会话显示为空闲。

### 会话的指定方式

| 场景 | 写法 |
| --- | --- |
| 新会话 | 省略 `--session` 和 `--last` |
| 续接指定会话 | 根命令或 `exec` 加 `--session ID` |
| 续接当前工作区最近活动的会话 | 根命令或 `exec` 加 `--last` |
| 对会话执行操作 | `praxis session <ID> <操作>`，会话 ID 是唯一的位置参数 |

`--session` 只出现在根命令和 `exec` 上，它的含义是“在这个会话里开始下一回合”。`session <ID>` 下的操作都作用于这个会话，不再接受 `--session`。

### 会话操作

| 意图 | 操作 | 执行方式 |
| --- | --- | --- |
| 查看概况 | `show`、`context`、`usage`、`reply` | Daemon 只读查询 |
| 跟随进度 | `attach [--after SEQ]` | Daemon `session/subscribe` |
| 停止 | `cancel [--turn TURN]` | Daemon `turn/cancel` |
| 运行中补充 | `queue [TEXT \| --replace SEQ TEXT]`、`steer TEXT [--turn TURN] [--replace SEQ]`、`redirect TEXT [--turn TURN]`、`dismiss SEQ`、`pending` | Daemon 收件箱与只读查询 |
| 调整工作视图 | `fold [--through SEQ]`、`unfold`、`pin SEQ`、`unpin SEQ`、`reload` | Daemon `control/apply` |
| 选择模型 | `model [NAME]`、`effort [LEVEL]` | 无参数时 `session/show`；带参数时 Daemon `control/apply` |
| 产生回合的整理 | `compact`、`refine [--global]`、`distill GOAL` | Daemon `turn/start` |
| 使用已有成果 | `fork`、`revert` | Daemon `session/fork` 与 `session/revert` |

`reply` 把最近一条答复原样写到标准输出，复制到剪贴板交给 `| pbcopy` 或 `| wl-copy` 这类工具。`cancel` 省略 `--turn` 时取消受理时的活动回合；脚本应带上从 `exec --json` 拿到的回合 ID。

模型选择只对指定会话生效，从不顺手创建会话。新会话使用的模型来自根命令或 `exec` 的 `--model`，没有指定时取配置文件中的默认值。

## exec：非交互执行

`exec` 提交一条消息，等待回合结束，再把答复交给调用方。`PROMPT` 为 `-` 时从标准输入读取全文，原样保留。

### 托管方式

默认经过 Daemon。没有运行中的 Daemon 时，`exec` 会启动一个。回合属于会话，调用方断开只释放订阅，其他终端可以 `attach`、`steer` 或 `cancel`。

`queue` 的 `TEXT` 必填，`pending` 列出待交付消息。`exec` 在 stderr 打印 `session ID`、`turn ID`，并为每个程序打印 `bash $ <首行>` 进度。`--foreground` 在当前进程内运行 Core，回合结束后进程退出，适合 CI 和一次性容器。这种模式下会话写入权由当前进程持有，其他终端只能读取已提交的记录，对它发收件箱或 `cancel` 操作会得到明确的错误。

### 输出约定

标准输出只放结果，其余内容都写到标准错误。

| 模式 | 标准输出 | 标准错误 |
| --- | --- | --- |
| 默认 | 最终答复的原文 | 会话 ID、回合 ID、进度、确认提示和错误 |
| `--json` | JSONL 事件流，每行一个对象 | 错误 |

`--json` 的事件与 Core 的会话事件对齐，不暴露 Daemon 的线格式。每个事件都带 `session_id`；回合内的事件另带 `turn_id`；对应已提交历史的事件带 `seq`。

| type | 含义 | 关键字段 |
| --- | --- | --- |
| `session.started` | 会话已确定 | `session_id`、`model`、`effort`、`created` |
| `turn.started` | 回合已受理 | `turn_id` |
| `message.delta` | 助手文本增量，只用于实时显示 | `text` |
| `item.started`、`item.completed` | 一次程序执行开始或结束 | `call_id`、`language`、`code`；结束时带 `exit_code`、`output_id`、`timed_out` |
| `message.completed` | 一段完整的助手文本 | `text` |
| `turn.completed` | 回合正常结束 | `text`、`usage` |
| `turn.failed` | 回合失败 | `reason` |
| `turn.cancelled` | 回合被取消 | `reason` |

查询命令的 `--json` 输出一个 JSON 对象，而不是事件流。用量中缺失的统计写为 `null`，不写成 0。

### 退出码

| 退出码 | 含义 |
| --- | --- |
| 0 | 命令成功；对 `exec` 表示回合正常结束 |
| 1 | 执行失败，包括回合失败、配置错误、Daemon 拒绝请求 |
| 2 | 命令用法错误 |
| 3 | 回合被取消 |
| 130 | 用户按 Ctrl+C 中断了 `exec` |

`exec` 运行期间按 Ctrl+C，先取消本次回合，等待结束记录后以 130 退出。读取方提前关闭标准输出时，CLI 停止写出并以 0 退出；经 Daemon 托管的回合继续运行。

### 确认

`refine`、`distill` 和 `revert` 在写文件前需要确认。标准输入是终端时，在标准错误上展示差异并询问。标准输入不是终端时一律拒绝，并在标准错误列出被拒绝的路径。`--yes` 接受本次命令的全部确认，它是脚本唯一的自动接受方式。普通消息回合不需要确认，模型执行程序的权限边界见 [Core](core.md)。

## 宿主命令

回合内的 Bash 和 Python 程序通过 `praxis host` 调用宿主能力，例如 `praxis host output lines`、`praxis host delegate`、`praxis host session fold --through 20`。完整列表见 [Core 的宿主接口](core.md#哪些能力仍然需要宿主)。

`host` 是固定的命名空间。环境变量 `PRAXIS_HOST` 只提供回连地址，不改变命令解析。因此模型的程序里运行 `praxis exec` 或 `praxis sessions`，含义和在用户终端里完全相同。`praxis host` 在回合外运行时报错，说明它只能在执行中的程序里使用。宿主命令总是输出 JSON。

## 环境与诊断

`doctor` 每项检查的状态为 `ok`、`warn` 或 `FAIL`，只有 `FAIL` 使退出码为 1。`doctor` 报告当前工作区、信任状态、默认模型、凭据、Daemon 和运行依赖，并逐项给出检查结果。配置文件写错时，`doctor` 把错误列为一项检查结果，指出文件和键名，继续完成其他检查，最后以 1 退出。帮助、`--version`、`daemon` 的生命周期操作和 `auth` 不依赖可用的模型配置。

`trust status` 只读，`trust allow` 和 `trust deny` 记录用户的选择。

## 从旧命令迁移

正式发布前不保留旧写法。

| 旧命令 | 新写法 |
| --- | --- |
| `run PROMPT` | `exec PROMPT` |
| `tui`、`resume [ID]` | `praxis`、`praxis --session ID`、`praxis --last` |
| 全局 `--session` | 根命令和 `exec` 的 `--session`；其他场合用 `session <ID>` |
| `session list` | `sessions` |
| `session <操作> <ID>` | `session <ID> <操作>` |
| `session copy` | `session <ID> reply` |
| `session queue --drop SEQ` | `session <ID> dismiss SEQ` |
| `model`、`effort` | `session <ID> model`、`session <ID> effort`；新会话用 `--model`、`--effort` |
| `login`、`logout` | `auth login`、`auth logout` |
| `trust`、`untrust` | `trust allow`、`trust deny` |
| `status`、`version` | `doctor`、`--version` |
| `diff` | 删除，直接使用 `git diff` |
| `daemon sessions` | 删除，用 `sessions` 查看活动状态 |
| 回合内的 `praxis output ...` 等 | `praxis host output ...` 等 |
