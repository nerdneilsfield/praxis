# Core · 让模型能改变做法

[设计哲学](SPEC.md) · [CLI](cli.md) · [TUI](tui.md) · [Daemon](daemon.md)

Core 提供模型与真实环境之间的接口。用户可以指定一套做法，也可以只说“让发布快一点”。两种请求都经过同一个 Rust 会话。区别在于用户给了模型多少选择。

## 当前 · 从用户消息到下一次推理

一次用户输入开启一个回合。模型可以直接回答，也可以提交程序。Rust 记录模型给出的调用，交给会话中的 Bash 或 Python 执行，再把退出状态、输出和日志引用交给模型。终端和后台服务共用这条路径。

假设用户想缩短发布耗时。模型先在 Python 中构建并提取编译记录。

```python
import subprocess
build = subprocess.run(["cargo", "build", "--release", "--timings"],
                       stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
crates = {line.split()[1] for line in build.stdout.splitlines() if "Compiling " in line}
print(build.returncode, len(crates))
```

用户追问哪些依赖与网络有关。下一次调用直接执行 `print(sorted(c for c in crates if "http" in c))`。原始输出仍在 `build.stdout` 里，进入对话的只有两次打印的结果。

### Core 接收的操作

Core 不解析文本命令。斜杠命令是 [TUI](tui.md) 输入框的语法，CLI 用子命令表达同样的意图，两者都翻译成下面的结构化操作。

| 类别 | 操作 | 由谁执行 |
| --- | --- | --- |
| 回合 | 用户消息、压缩、记忆整理、提炼 | 会话写入者，产生 turn_id |
| 控制 | 设置模型、设置推理强度、折叠、展开、固定、解除固定、重新加载入口 | 会话写入者，不产生回合 |
| 查询 | 会话列表、用量、上下文、最近答复、待交付消息、模型目录 | 调用方直接读已提交记录 |

代码中回合操作是 `TurnOp`（`Message`、`Compact`、`Refine`、`Distill`），控制操作是 `ControlOp`，查询是直接读库的函数（`Session::read_only` 加用量、上下文、`show` 的 JSON 与文本输出），`fork` 由客户端直接写入新会话。

用户消息的文本原样交给模型，首行缩进和末尾换行都保留。全是空白的消息被拒绝。

### 四种不同的结束方式

| 发生了什么 | 哪一部分停止 | 接下来能做什么 |
| --- | --- | --- |
| 命令退出或 Python 抛错 | 当前命令或程序 | 模型读取退出码、异常和输出，自己决定下一步 |
| 单次执行超时 | 当前解释器和它等待的子调用 | 模型收到 `timedOut`、`elapsedMs` 和 `outputId`，可以读取已有输出并继续 |
| 用户取消 | 当前回合及其持有的任务 | 接着上次现场发新消息，查看已经发生的变更，或撤销文件修改 |
| 终端断开 | 这个客户端的订阅 | Daemon 继续托管工作，其他终端按会话序号接入 |

模型可用 `timeout_ms` 选择本次等待时间。用户设置了 `execution.timeout_ms` 时，两者取较短者。两者都省略时，Praxis 不设置执行期限。单独启动的 `process.start` 进程属于回合，可以跨多次调用读取，回合结束时回收。

模型因输出上限停止时，本次响应中的调用一个也不执行，包括已经完整的调用。已有文本照常记录和显示，回合以 `turn_failed` 结束，`reason` 为 `output_limit`。三种协议的触发条件不同：Anthropic 是 `stop_reason=max_tokens`，Chat Completions 是 `finish_reason=length`，Responses 是 `incomplete` 且原因为 `max_output_tokens`。纯文本回答被截断时同样如此，不记为 `turn_finished`。被截断的调用不进入后续上下文。

取消或失败后，已完成的操作及结果进入后续上下文。缺少结果的调用记为中断或未知。服务进程本身退出时，磁盘可能已经改变，内存中的撤销基线也可能丢失。恢复依据已提交事件，不自动重跑命令。

## 工作区里的程序

模型用 `shell(command)` 执行 Bash，用 `python(code)` 执行 Python 3。两者都接受 `timeout_ms` 和 `reset`。首次调用启动对应进程。Bash 保留变量、函数和导出环境，Python 保留对象、导入和函数，支持顶层 `await`。两个进程共享工作区文件，各自维护当前目录。

Daemon 按会话保留解释器，断开终端后重新连接可以继续使用。直接运行时状态随进程结束。新会话、分支会话和委派会话各自启动解释器。Daemon 重启后从历史恢复对话，解释器从空环境开始。

`reset=true` 先重启选定的解释器。Bash 的 `exit`、触发退出的 `set -e` 或单次执行超时会结束该进程，结果中的 `stateReset` 标明这次退出。取消正在执行的程序也会回收对应的进程组。普通 Python 异常保留已定义的变量。

例如对比打包前后的体积，程序在本地完成两次测量和差值计算，只将结果写到标准输出。下次要重复测量，可以直接把这段程序放进仓库。

```sh
before=$(wc -c < dist/app)
./scripts/package.sh || exit $?
after=$(wc -c < dist/app)
printf 'bytes before=%d after=%d delta=%d\n' "$before" "$after" "$((after-before))"
```

### 哪些能力仍然需要宿主

命令可以自行读写工作区。只有 Praxis 持有的会话状态、长期运行的进程、外部连接和模型调用需要回到 Rust。把下面的能力做成 `praxis host` 命名空间下的子命令。脚本从标准输入接收数据，用标准输出串联下一步。

| 接口 | 返回什么 | 谁持有状态 |
| --- | --- | --- |
| `praxis host output lines <outputId> [--offset N] [--contains TEXT] [--limit N]` | 匹配行、下一字节位置、是否读到当前末尾 | 产物存储 |
| `praxis host history read --after N` | 带 seq 的事件和结果引用 | 会话历史 |
| `praxis host process start/read/stop` | 任务、输出引用、读取位置、退出状态 | 父回合 |
| `praxis host skills list/read`、`praxis host mcp list/tools/call` | 名称、按需取得的说明或调用结果 | 已加载的目录和服务连接 |
| `praxis host delegate [--model ID] [--effort LEVEL] <PROMPT>` | 结束的那一项 `{session_id, status, text, reason}` | 组合 `agent.spawn` 与 `agent.wait`，不另设请求。失败或取消时命令失败。父回合结束时取消这个子会话 |
| `praxis host session context/fold/unfold` | 上下文占用与工作视图 | 会话写入者 |
| `praxis host session pin/unpin SEQ` | `{"seq":N}`。`SEQ` 必须是本会话一条 `user_message` | 会话事件 |

`PRAXIS_HOST` 只提供回连地址，不改变命令解析，回合内运行 `praxis exec` 与在终端中含义相同，见 [CLI](cli.md#宿主命令)。模型启动的程序继承会话和回合的引用。外部终端显式指定会话。

`output lines` 遇到日志末尾没有换行的一段时，若写入方仍在写，这一段不返回，`nextOffset` 停在它之前，`eof` 表示读到当前末尾。写入方结束后，这一段作为最后一行返回。本次执行的日志在执行返回前算在写，`process start` 的日志在其首进程退出前算在写，其余产物均已写完。

宿主回连按连接独立处理。一个已连接但尚未发完请求的连接，不阻塞其他连接、取消和期限检查。客户端关闭写端表示请求发完。

**调用回到当前宿主。** 例如 shell 执行 `praxis host delegate`，子命令向父回合的本地连接发送请求。宿主在等待程序返回期间继续接收调用。若子命令再次打开父会话写锁，它就会与等待它退出的父进程互相阻塞。回连与 Daemon 的 `daemon.sock` 是两套协议。每次 Bash 或 Python 执行，宿主在 `/tmp/prx-*` 下新建一个 Unix socket，并通过环境变量 `PRAXIS_HOST` 和 `PRAXIS_CALL_TOKEN` 把地址和本次调用的凭据交给解释器。请求是一行 JSON 二元组 `[token, Request]`，`Request` 与 `praxis host` 的子命令对应。响应是一行 `{"result": ...}` 或 `{"error":{"code","message"}}`，凭据不符时宿主直接关闭连接。`code` 的取值见 [Python 库](python.md#错误)。直接运行和 Daemon 托管使用同一套处理函数，连接在本次执行结束后释放。两种模式下都由宿主在独立进程组启动后台任务，发起命令退出后任务仍由回合持有。具体归属见 [Daemon](daemon.md)。读取已提交事件可以直接走 SQLite WAL。

### 并发与结果归属

普通程序用管道、后台作业、`wait` 或语言自带的并发库表达依赖。Rust 并发服务各个子命令，独立读取、委派和外部请求可以先后完成。程序等待自己需要的结果。模型同一响应中的多个 Bash 或 Python 调用按给出的顺序运行，避免宿主猜测任意 shell 文本是否修改了相同的文件。显式并发由程序表达。单条命令非零退出或超时后，后续调用照常执行。需要前一步成功才继续时，程序可以用 `&&` 表达。用户取消时停止后续调用，为尚未执行的调用补上带原 call_id 的中断结果。

会话写入者按实际发生顺序提交事件。模型请求按原 `call_id` 配对。一个程序启动多个子任务时，每项都有自己的任务或子会话编号。父调用的结果可以只是一行汇总，用户仍能从执行记录追到原命令和输出。

命令结果带 `exitCode`、`outputId` 和可直接阅读的输出。超出用户配置的返回大小时，交付预览和原文引用。输出游标指向已扫描的原始字节，未匹配的行也推进游标。读到当前末尾与进程退出分别报告。读取结果本身可以直接交给脚本处理。

## 演进 · 任务进行中改变方向

以“缩短发布耗时”为例，构建已经开始。用户的下一句话有几种完全不同的含义。

| 用户原话 | 操作 | 当前工作 | 消息去向 |
| --- | --- | --- | --- |
| “做好后再构建 ARM 包” | queue | 继续 | 当前回合正常结束后，作为下一回合 |
| “保留调试符号” | steer | 继续 | 当前回合下一次推理 |
| “先停下” | cancel | 停止 | 保留现场，等待用户下一步 |
| “停，先查重复打包” | redirect | 停止 | 当前回合结算后，在同一会话开启新回合 |

Core 通过会话收件箱读取补充消息。工具调用和结果全部配对后，在组装下一次请求时取出待交付原文。模型给出最终文本时，在关闭回合前也查看一次。若有新要求，保留这段文本作为中间回答，追加用户原话并继续当前回合。这样，恰好赶在回答末尾的纠正也能生效。

提交最终结果和关闭收件箱由同一写入者排序。已经关闭的回合收到的补充保留为未交付，供用户重新安排。取消或失败时，未发送的排队消息仍然可取回。改向只启动用户指定的新任务，旧队列保持暂停，直到用户重新安排。交付和重连见 [Daemon](daemon.md)。

## 演进 · 能力发现与委派

新会话、显式重载和压缩形成更新目录的时机。目录为空时省略。非空时列出可调用 Skill 的名称和一句用途，以及已启用 MCP 服务的名称。请求具体能力时才读取正文、连接服务、查询工具参数。窗口内观察到增删时，从下一次请求尾部告知变化。历史前缀保持原样。

委派沿用父会话所选的模型和推理强度，调用方可分别覆盖。模型从已有模型目录解析，认证沿用对应账户。子会话获得父会话的工作区和入口快照，任务材料由调用方传入。子会话拥有独立对话，文件系统仍然共享。父回合开始委派时就记录 `childSessionId`，即使父调用提前结束，用户也能找到子会话已经完成的工作。

父任务的总用量可以展开到各个子会话，按产生请求的会话记账。并行委派的费用相加，墙钟时间从父任务起止时间计算。是否委派、交给谁、如何使用答复由调用方决定。

## 当前 · 同一份工作，三种视图

**事件和产物**保存当时发生的事情。模型的假设可能被推翻，原测量仍然可用。用户恢复会话时可以看到原文和调用结果。

**工作上下文**是下一次请求需要的材料。系统提示、工具声明和已有指令形成稳定前缀。会话消息按序追加，大输出可通过引用取回。用户通过 TUI 的 `/fold [seq]` 或 `praxis session <ID> fold`、模型通过 `praxis host session fold --through SEQ` 将指定序号及之前的工具结果换成引用。展开用 `/unfold`、`praxis session <ID> unfold` 或 `praxis host session unfold`。显式压缩沿用原系统提示和工具声明，把交接请求附到历史末尾，保留最近完整回合。压缩结果不会改写原始历史。

**长期知识**由用户控制。新会话固定当时的指令和记忆。重新连接沿用原快照，重新加载才采纳磁盘变化。整理记忆时，模型提出差异，用户选择是否应用。整理不修改行为规范。

### 当前 · 折叠、压缩与用户原话

折叠替换工作视图中的工具输出。第一次替换的位置也可能成为下一次前缀缓存失效的位置。`session context` 分开列出稳定前缀、对话和工具输出占用，并列出占用较大的结果及 seq。用户与模型都可以据此选择折叠范围。用量来自正常请求，折叠本身没有模型调用。

显式压缩使用当时可见的工作视图。交接摘要保留已折叠部分的来源范围。新检查点生效后，最近保留的完整回合按原文恢复，之前的折叠位置随旧窗口结束。例：折叠到 20，压缩覆盖 1–10，保留 11–20。新视图中 1–10 由摘要表示，11–20 恢复原始结果。后续展开只作用于新窗口，早期原文仍可按 seq 查询。

用户在 TUI 中用 `/pin <seq>`、在 CLI 中用 `praxis session <ID> pin SEQ` 固定一条自己的消息，用对应的 unpin 解除。`seq` 必须是本会话某条 `user_message` 的序号，否则报错。两个命令不开回合，不调用模型，各写一条会话级事件，事件引用原消息的 `source_seq`。工作视图按这些事件的先后得出当前固定的集合。

固定的原话还在保留区时只展示一次，位置不变。来源落到压缩摘要覆盖的范围时，在摘要之后补一条用户消息，带出处 seq 和原文。解除固定只改变之后的工作视图，已发出的请求和原始历史不变。`session context` 的报告逐条列出当前固定的消息及 seq。模型无需从聊天中猜出哪些话构成永久规则。

### 演进 · 从完成一次到重复使用

`refine` 整理经验，`distill` 把本次工作中值得复用的程序提取为脚本或 Skill。二者复用当前会话、文件差异预览和用户选择。用户可以只留下打包测量脚本，下一次在 CI 中直接调用。需要解释适用场景时再附上 `SKILL.md`。普通回合结束时不产生额外推理，脚本的版本和维护沿用仓库本身。

## 模型、凭据与成本

Responses、Chat Completions 和 Anthropic Messages 共用会话语义。适配器负责转换协议和用量。模型由供应商与模型 ID 共同标识，用户切换模型后仍可继续同一份工作。

模型与 MCP 目录采用 Pi 风格 JSON，其他配置使用 TOML。凭据单独存储或由环境提供。生效的模型选择随会话保存。更新供应商目录和更新运行时是两件独立的事。

每个完成的模型响应记录用途、输入、输出、缓存读写、首字延迟和估算费用。总输入包含缓存读取。未命中量等于总输入减读取量，其中缓存写入按供应商价格单独计算。供应商明确报告为 0 的统计记为 0，没有报告的统计保留为未知。压缩前后的账单都要看，历史变短与实际费用降低可能发生在不同时间。

## 交付给其他模块的事实

### 会话事件种类

事件写入会话历史，`kind` 区分种类。`inbox_queued`、`inbox_dismissed`、会话级折叠和固定不属于任何回合，`turn_id` 取固定值 `inbox`、`context-fold` 或 `context-pin`；`undo` 的待决定事项属于 `undo`。`turn_started` 和两种 `decision` 事件只由 Daemon 托管的会话写入。下表只列关键的 payload 字段。

| kind | 含义 | payload |
| --- | --- | --- |
| `turn_started` | Daemon 登记了一个回合 | `kind`（`message`、`compact`、`refine`、`distill`）。来自远程渠道时带 `origin` |
| `user_message` | 用户消息进入模型输入 | `role`、`content`。来自 queue 或 steer 的消息带 `source_seq`；来自远程渠道时带 `origin`；来自另一个会话时带 `from`（发送方的 session id） |
| `model_output` | 模型一次响应的输出项 | 输出项数组 |
| `model_usage` | 一次模型请求的用量 | `purpose`、`input_tokens`、`cached_input_tokens`、`cache_creation_tokens`、`output_tokens`、`cost_usd`、`first_token_ms` |
| `execution_started` | 宿主开始执行一次程序 | `execution_id`、`call_id` |
| `execution_finished` | 程序结束，或恢复时标记结果未知 | `execution_id`、`call_id`、`operations`、`duration_ms`、`output`，失败时有 `error`，未知时有 `unknown` |
| `turn_finished` | 回合正常结束 | `text` |
| `turn_cancelled` | 回合被取消 | `reason` |
| `turn_failed` | 回合失败 | `reason`。模型因输出上限停止时为 `output_limit` |
| `context_fold` | 工作视图折叠到某个序号 | `through` |
| `message_pinned` | 固定一条用户消息 | `source_seq` |
| `message_unpinned` | 解除固定 | `source_seq` |
| `context_compact` | 显式压缩形成的检查点 | `from_seq`、`to_seq`、`summary`、`tail_start_seq` |
| `agent_spawned` | 父会话派生了一个子会话 | `childSessionId`、`name`、`detached` |
| `workspace_snapshot_unavailable` | 撤销基线无法记录 | `error` |
| `inbox_queued` | 接收一条排队消息 | `text`。来自远程渠道时带 `origin`；来自另一个会话时带 `from` |
| `inbox_steered` | 接收一条补充消息 | `text`、`target_turn`。来自远程渠道时带 `origin`；来自另一个会话时带 `from` |
| `inbox_redirected` | 接收一个新方向 | `text`、`target_turn`。来自远程渠道时带 `origin`；来自另一个会话时带 `from` |
| `inbox_dismissed` | 放弃一条待交付消息 | `source_seq`，指向被放弃消息的 seq |
| `decision_opened` | 会话等待人来决定 | `decision_id`、`kind`（`write` 或 `undo`）、`summary`、`paths`、`diff`；设定了超时时有 `expires_at` 和 `on_timeout` |
| `decision_resolved` | 待决定事项有了回答 | `decision_id`、`accepted`，回答者的 `origin`。超时回答时 `origin` 为 `{"channel": "timeout"}` |

### 标识

| 标识 | 含义 |
| --- | --- |
| session_id、turn_id | 哪段工作、哪次用户任务 |
| seq | 在这个会话内，哪些事件已经提交 |
| call_id、execution_id | 模型发出的调用与宿主实际执行的程序 |
| outputId | 后续可以重新读取的原始结果 |

直接运行和后台托管共用这些含义。同一份发布日志可以被模型筛选、被终端展开，也可以被下一次会话提炼成脚本。是否值得把脚本长期留下，由用户根据后续工作决定。
