# Core · 运行时与执行核心

[设计哲学](SPEC.md) · [CLI](cli.md) · [TUI](tui.md) · [Daemon](daemon.md)

Core 定义模型与工作区环境之间的全部运行时行为，使单机直接执行与后台 Daemon 托管共享同一套会话状态机、工具接口、上下文裁剪与撤销安全边界。

## 从用户消息到下一次推理

用户输入或内部控制命令进入 Core 后，由同一会话状态机驱动执行并记录事件。模型可直接返回文本，也可并发或依次发出程序调用；Rust 宿主在持久化的解释器中运行程序，再将退出状态、输出截取与日志引用返回给下一轮模型推理。

```python
import subprocess

build = subprocess.run(
    ["cargo", "build", "--release", "--timings"],
    stdout=subprocess.PIPE,
    stderr=subprocess.STDOUT,
    text=True,
)
crates = {line.split()[1] for line in build.stdout.splitlines() if "Compiling " in line}
print(build.returncode, len(crates))
```

若后续追问其中与网络相关的 crate，模型只需在同一个 Python 会话中直接执行 `print(sorted(c for c in crates if "http" in c))`，完整输出保留在变量或产物文件中，进入历史上下文的只有两次打印的精简摘要。

### Core 接收的操作

Core 不解析文本形式的斜杠命令。TUI 负责解析输入中的斜杠命令，CLI 负责解析子命令与参数，二者统一构造以下结构化操作交给 Core 或只读查询函数：

| 操作类型 | 具体变体 | 执行方式与结果 |
| --- | --- | --- |
| 回合操作 (`TurnOp`) | `Message`、`Compact`、`Refine`、`Distill` | 持会话写入锁执行并分配 `turn_id` |
| 控制操作 (`ControlOp`) | `SetModel`、`SetEffort`、`Fold`、`Unfold`、`Pin`、`Unpin`、`Reload` | 持会话写入锁修改状态或写事件，不创建 `turn_id` |
| 只读查询 | `show`、`context`、`usage`、`reply`、`pending` | 通过 SQLite WAL 只读连接立即返回，不等待写入锁 |
| 分叉 (`fork`) | 复制已提交事件流创建新会话 | 独立写入新会话记录，排除未结束回合与收件箱待办 |

消息文本以原样传给模型，保留首行缩进和末尾换行；纯空白消息在解析阶段即被拒绝。

### 四种结束方式与恢复原则

| 发生情况 | 停止边界 | 现场与恢复行为 |
| --- | --- | --- |
| 命令非零退出或 Python 抛异常 | 仅该次执行 | 模型读取退出码、异常或截断输出并决定后续处理 |
| 单次执行超时 | 当前解释器进程及它等待中的子调用 | 返回 `timedOut`、`elapsedMs` 与 `outputId`，进程重启，回合继续 |
| 用户主动取消 | 当前回合、待执行的后续调用与所属后台进程 | 保留已完成调用及文件改动，未开始调用按原 `call_id` 记为中断 |
| 客户端断开或进程崩溃 | 客户端订阅或本地过程 | Daemon 托管中回合继续运行；若服务进程异常退出，下次恢复把未完结调用记为 `unknown` |

模型可在单次调用传入 `timeout_ms`；若用户配置了全局 `[execution].timeout_ms`，两者取较短者，均未配置时不设执行期限。经 `process.start` 启动的后台任务归属当前回合，跨次调用保持运行并在回合结束或取消时自动回收。

若模型响应因输出上限截断（Anthropic `stop_reason=max_tokens`、Chat Completions `finish_reason=length`、Responses `incomplete` 且原因为 `max_output_tokens`），本次返回中的工具调用一概不执行（包含已完整生成的调用），已生成文本照常记录后回合以 `turn_failed`（`reason: "output_limit"`）结束，截断调用不进入后续输入前缀。

## 工作区里的程序

模型使用两个持久化的语言接口：执行 Bash 的 `shell(command, timeout_ms, reset)` 与执行 Python 3 的 `python(code, timeout_ms, reset)`。首次调用对应工具时才拉起各自子进程；两个解释器共享工作区文件系统并各自保持工作目录、导出变量与内存对象（Python 运行于支持顶层 `await` 的事件循环中）。

Daemon 按会话保持解释器进程，客户端重连不丢失解释器上下文；`exec --foreground` 模式下解释器随命令进程结束；Daemon 重启或新建/分叉会话时重新启动空环境解释器。传递 `reset=true` 会显式销毁并重启选定解释器；Bash 执行 `exit`、`set -e` 退出或执行超时导致进程中止时，返回结果中的 `stateReset` 标记为真。普通 Python 异常不会销毁解释器。

### 哪些能力仍然需要宿主

文件检索、脚本运行、编译和 Git 读写由解释器直接完成；只有会改变会话持久状态、生命周期受回合管理、或跨连接复用的能力保留在宿主侧：

| 宿主接口 (`praxis host`) | 用途 | 状态持有者 |
| --- | --- | --- |
| `output lines <ID> [--offset] [--contains] [--limit]` | 按字节偏移和子串分页读取大执行日志 | 产物文件存储 |
| `history read [--after] [--limit]` | 读取本会话已提交历史事件 | SQLite WAL |
| `process start \| read \| stop` | 启动、读取和停止回合后台进程 | 当前回合 |
| `skills [list \| read <NAME>]` | 列出可用技能或按需加载正文 | 技能目录 |
| `mcp list \| tools <SERVER> \| call <SERVER> <TOOL> [ARGS]` | 按需连接 MCP 服务器并执行调用 | 会话 MCP 连接池 |
| `delegate [--model] [--effort] <PROMPT>` | 依次执行 `agent.spawn` 与 `agent.wait`，父取消时联动取消 | Daemon 子会话 |
| `agent spawn \| list \| status \| wait \| events \| send \| cancel` | 派生、等待、流式观测、发送消息及取消本回合派生的子会话 | Daemon 子会话 |
| `session context \| fold \| unfold \| pin \| unpin` | 查询预算并折叠、固定上下文条目 | 当前会话写入者 |

除此之外，内部请求枚举还包含用于跨会话协作与组编排的 `session.list`、`session.status`、`session.events`、`session.send`、`session.ask`、`session.reply`、`session.control`、`session.cancel`、`session.watch`、`session.unwatch` 与 `group.get`、`group.add`、`group.members`、`group.send`、`group.wait`、`group.cancel`，具体语义见 [Agents](agents.md)、[Orchestration](orchestration.md) 与 [Python 库](python.md)。

每次启动 `shell` 或 `python` 执行前，宿主都会生成临时本地 Unix socket（`/tmp/prx-*`），将路径与调用令牌通过环境变量 `PRAXIS_HOST` 与 `PRAXIS_CALL_TOKEN` 注入子进程，在运行外部 CLI 命令时再由终端会话清理或独立管理。协议采用按行分隔的 JSON 请求二元组 `[token, Request]` 与响应 `{"result": ...}` / `{"error": {"code", "message"}}`，凭据校验失败时直接关闭连接。该通道独立于 `daemon.sock`，每个并发子调用各自建立短连接或流式连接，互不阻塞。`output lines` 遇到尚在写入且末尾缺少换行符的行时将 `nextOffset` 停留在末行前并标 `eof: false`，待写入方关闭日志后再输出完整末行。

环境变量 `PRAXIS_HOST` 不改变 `praxis exec` 等用户向子命令的行为，仅用于 `praxis host` 或内嵌 Python `praxis` 库识别当前执行所在回合，详见 [CLI 宿主的命令设计](cli.md#宿主命令)。

### 并发与顺序语义

同一条模型响应中若连续给出多个程序调用，宿主按响应中列出的顺序依次执行，避免在无法分析外部命令行副作用的情况下并行篡改工作区文件；显式并发由程序内部使用管道、后台作业或 Python `asyncio.gather` 自行组织。单条执行出错或超时后，同一批响应中的后续调用仍照常运行；若步骤间存在前置依赖，程序自行使用逻辑运算符连接；只有收到用户取消信号时才会跳过未执行的调用并补记中断响应。

## 任务进行中改变方向

构建或长耗时任务执行途中，用户在终端或另一客户端输入的新指令通过会话收件箱进入 Core：

| 用户意图 | 操作 | 当前回合动作 | 消息流向 |
| --- | --- | --- | --- |
| “做好后继续测 ARM” | `queue` | 不中断，继续运行 | 当前回合结束后作为新回合入口 |
| “保留调试符号” | `steer` | 不中断，下一次推理纳入输入 | 写入带 `source_seq` 的 `user_message` 并加入输入 |
| “停下当前步骤” | `cancel` | 立即取消 | 结算中止现场，原有排队消息保持在收件箱 |
| “停下，先查重复打包” | `redirect` | 立即取消 | 暂停原有待办后，立即以此文本开启新回合 |

Core 在工具结果全部配对后与最终答复即将落盘前分别拉取收件箱中的 `steer` 补充。若模型即将结束回合时仍有待交付的 `steer`，当前文本降为中间叙述保留，追加 `user_message` 后继续当前回合推理。最终结算回合与关闭收件箱在同一写入锁内串行完成，确保边界处达到的补充不丢失，已关闭回合后收到的 `steer` 保留为 `retained` 状态供用户 `/requeue`。

## 能力发现、派生与复用

会话创建、`reload` 或 `compact` 时生成系统入口快照。基础提示仅向模型注入可按需读取的技能名称与一句话简介，以及已配置的 MCP 服务名；完整 `SKILL.md` 正文与具体 MCP 工具 JSON Schema 仅在模型调用 `skills.read` 或 `mcp.tools` 时按需读取。会话过程中加载列表发生变化时，变化通告附在下一轮模型输入末尾，不破坏缓存前缀。

父会话调用 `delegate` 或 `spawn` 派生子会话时，子会话继承父会话工作区、项目信任与默认执行配置（支持显式覆盖模型和推理强度），拥有独立的对话事件历史与解释器上下文。用量统一按发出请求的会话分别记账，父会话统计可逐级汇总子会话用量。

`refine`（记忆整理）与 `distill`（脚本与技能提炼）以独立回合复用同一会话窗口运行；前者只提议修改记忆文件，后者提议生成独立脚本与可选 `SKILL.md`，两者在写入前都会生成 diff 预览交由用户或授权客户端确认。

## 上下文视图：历史、工作视图与长期记忆

Core 将工作记录严格拆分为三层，各自承担不同持久化语义：

- **历史与产物**：SQLite 与产物目录按 `seq` 不可变追加原始输入、模型响应、执行代码、输出片段与用法记录。
- **工作视图**：每次模型请求从历史恢复并裁剪生成稳定前缀与近期完整回合。用户通过 `/fold [seq]` / `praxis session <ID> fold` 或模型通过 `praxis host session fold` 将早期工具输出折叠为紧凑引用，保留原文可追溯能力；通过 `/pin <seq>` / `/unpin <seq>` 固定或解除固定指定 `user_message` 原文。`compact` 生成带保留范围的摘要检查点：检查点生效后，摘要覆盖区之前的旧折叠边界随旧窗口收口，摘要保留区内的最新完整回合按原文呈现，被固定的远期消息紧随摘要补入一条带来源 `seq` 标注的用户消息。
- **长期知识**：项目及全局的 `AGENTS.md` 与 `MEMORY.md` 在创建或显式 `reload` 时冻结进入口快照，使长对话过程中前缀缓存保持稳定。

## 模型适配器、凭据与费用统计

Chat Completions、Responses、OpenAI Codex Responses 与 Anthropic Messages 四类协议通过适配器统一映射到同一套内部会话事件格式，使跨模型切换时历史得以复用。模型统一以 `<provider>/<id>` 标识并随会话保存选择结果。

`model_usage` 记录模型请求用途、总输入 `input_tokens`（含命中部分）、`cached_input_tokens`、`cache_creation_tokens`、`output_tokens`、`cost_usd` 与首字延迟 `first_token_ms`。总输入包含缓存读取命中；未命中量为总输入减去读取与写入缓存；当上游未提供对应字段时保持缺失或 `null`，不伪造为 `0`。

## 工作区撤销快照

撤销系统在工作区磁盘文件层提供按回合粒度的数据保护，同时严守以下不变约束：

- **采样时机**：回合开始时不预先扫描工作区；仅当回合内第一次真实执行 `shell` 或 `python` 调用前，在内存中扫描生成基线。未执行代码的回合不生成快照条目。
- **差异留存**：回合结束（含中途取消或报错失败）时对比基线与终态，只将内容、存在性或权限位发生改变的条目保存至 `history.db` 的 `workspace_turns` 与 `workspace_files` 表；临时基线本身不落盘。
- **硬上限**：单文件大小上限 `1 MiB`、工作区可扫描路径上限 `4096`、基线有效文件内容总上限 `64 MiB`、单回合变更总留存上限 `16 MiB`、每会话最多保留 `16` 个有变更的回合。超过任一限制或工作区为 `$HOME` 或 `/` 时，写入 `workspace_snapshot_unavailable` 事件并放弃本回合快照，但允许常规模型回合继续完成。
- **安全边界与排除项**：快照扫描始终留在工作区内部，自动排除状态目录、所有 `.git` 路径段、Git 忽略列表路径（在 Git 仓库下以禁用用户配置的 `git ls-files` / `git check-ignore` 确定）、符号链接、硬链接（`nlink != 1`）与特殊文件。每次读写与冲突复查前都通过 `lstat` 逐级检验父目录；只要基线或终态任一侧被排除，该路径即不纳入变更加减。
- **冲突验证与原子还原**：用户确认之前及确认之后，系统两次将磁盘现状与记录的 `after` 状态比对；只要任一路径内容、权限、文件类型被外部改动或现已落入忽略/符号链接下，整次撤销立即报错拒绝，保持零写入。校验通过后通过同目录临时文件写入与原子重命名还原字节与权限位，删除本回合新建文件，且从不修改事件历史、产物日志或执行 Git 清理命令。

## 交付给其他模块的事实

### 会话事件种类

会话历史库持久化 25 种事件。`inbox_queued`、`inbox_dismissed`、`group_changed`、`unattended_limit` 以及未绑定具体回合的 `question_answered` 使用固定 `turn_id = "inbox"`；折叠与展开使用 `context-fold`；固定与解除固定使用 `context-pin`；撤销待决与结算使用 `undo`。其中 15 种生命周期事件同时通过 `events/watch` 向看板和远程 Bridge 广播。

| kind | 所属分类 | 关键 payload 字段 |
| --- | --- | --- |
| `turn_started` | 生命周期 | `kind`（`message`、`compact`、`refine`、`distill`）、`depth`、`unattended`，可选 `origin`、`from`、`from_name` |
| `turn_finished` | 生命周期 | `text` |
| `turn_cancelled` | 生命周期 | `reason` |
| `turn_failed` | 生命周期 | `reason`（输出截断时为 `"output_limit"`） |
| `question_asked` | 生命周期 | `question_id`、`from`、`text` |
| `question_answered` | 生命周期 | `question_id`、`text` |
| `inbox_queued` | 生命周期 | `text`，可选 `origin`、`from`、`from_name`、`question_id` |
| `inbox_steered` | 生命周期 | `text`、`target_turn`，可选 `origin`、`from`、`from_name` |
| `inbox_redirected` | 生命周期 | `text`、`target_turn`，可选 `origin`、`from`、`from_name` |
| `inbox_dismissed` | 生命周期 | `source_seq` |
| `decision_opened` | 生命周期 | `decision_id`、`kind`（`write` 或 `undo`）、`summary`、`paths`、`diff`，可选 `expires_at`、`on_timeout` |
| `decision_resolved` | 生命周期 | `decision_id`、`accepted`，可选 `origin`（超时自动应答时为 `{"channel": "timeout"}`） |
| `agent_spawned` | 生命周期 | `childSessionId`、`name`、`detached` |
| `group_changed` | 生命周期 | `session_id`、`group` |
| `unattended_limit` | 生命周期 | `text`（`"已达无人值守上限"`） |
| `user_message` | 对话内容 | `role`、`content`，可选 `source_seq`、`origin`、`from`、`from_name`、`depth`、`kind`、`question_id` |
| `model_output` | 对话内容 | 模型输出项 JSON 数组 |
| `model_usage` | 对话计量 | `purpose`、`input_tokens`、`cached_input_tokens`、`cache_creation_tokens`、`output_tokens`、`cost_usd`、`first_token_ms` |
| `execution_started` | 程序执行 | `execution_id`、`call_id` |
| `execution_finished` | 程序执行 | `execution_id`、`call_id`、`operations`、`duration_ms`、`output`，可选 `error`、`unknown` |
| `context_fold` | 工作视图 | `through` |
| `message_pinned` | 工作视图 | `source_seq` |
| `message_unpinned` | 工作视图 | `source_seq` |
| `context_compact` | 检查点 | `from_seq`、`to_seq`、`summary`、`tail_start_seq` |
| `workspace_snapshot_unavailable` | 撤销异常 | `error` |

### 标识约定

| 标识 | 作用域与语义 |
| --- | --- |
| `session_id`、`turn_id` | 唯一标识一次会话及其内部某一个用户回合 |
| `seq`、`cursor` | 单会话内递增的事件序号，与跨全部会话的全局存储顺序号 |
| `call_id`、`execution_id` | 模型响应中的调用 ID 与宿主执行记录编号 |
| `outputId` | 用于经 `praxis host output lines` 重新分页读取的产物文件索引 |
