# CLI · 把一次行动交给脚本

[设计哲学](SPEC.md) · [Core](core.md) · [TUI](tui.md) · [Daemon](daemon.md) · [ACP](acp.md)

CI 在夜里提交“找出发布流程中最耗时的步骤”。脚本要拿到最终答复，失败时得到非零退出码，必要时读一份结构化的事件流。第二天早上，开发者在终端里接着同一个会话问“保留调试符号，再比较一次”。两件事走的是同一个 Core 和同一份会话记录。CLI 只负责把参数翻译成明确的操作，再把结果交给下一个程序。

## 设计原则

**一个意图只有一种写法。** 指定会话、续接会话、设置模型各自只有一个入口，同一个词在不同环境里不能有不同含义。

**终端语法不进入 Core。** 斜杠命令属于 [TUI](tui.md) 的输入框。CLI 用子命令和结构化参数表达操作，Core 只接收结构化的操作类型，不解析任何文本命令。执行 `praxis exec '/models'` 就是把这七个字符交给模型。

**查询没有副作用。** 列出模型、查看用量、读取上下文都不创建会话，也不等待会话写入者。本机读取已提交的数据直接走 SQLite WAL，远端查询由 Daemon 只读返回。

**托管方式是显式的。** 一条命令在前台独立执行还是经过 Daemon，由命令和参数明确决定，不由状态目录里碰巧有没有 socket 决定。

## 命令树

```text
praxis [--session ID | --last] [PROMPT]     终端里打开 TUI，可带首条消息
praxis --list-sessions | --list-workspaces  列出已知会话或工作区后退出
praxis bots                                 打开或创建全局 Bot 或当前工作区 Bot
praxis chat [OPTIONS] [<QUESTION>...]       以 inline 模式打开快速对话
praxis grill [OPTIONS] <TOPIC>...           打开 TUI，先调研再逐轮提问澄清方案
praxis exec [--session ID | --last] [--json] [--foreground] [--yes] [PROMPT | -]
praxis external list | open | import | resume <codex|agy> ...
praxis groups
praxis group <NAME> create | show | send [--to TO] [--how HOW] <TEXT> | cancel
praxis sessions [--all] [--archived] [--json]
praxis session <ID> <操作>
praxis import-preview <SOURCE> [--workspace DIR] [--json]
praxis import <SOURCE> [--workspace DIR] [-y|--yes] [--json]
praxis models [--refresh] [--json]
praxis auth login [<PROVIDER>] [--custom [--base-url URL] [--api FORMAT]] [--account NAME]
praxis auth use <PROVIDER> [--account NAME] | logout <PROVIDER> [--account NAME] | status [--json]
praxis skills [--json] | list [--json] | read <NAME> [--json]
praxis skill <NAME> [--json]
praxis search <QUERY>... [-n|--limit N] [-k|--kind KIND]... [--session ID] [--project DIR] [--group NAME] [-v|--exclude TEXT]... [--since TIME] [--until TIME] [--sort recent|relevance] [--before CURSOR] [--json | --jsonl]
praxis history around <SESSION> <SEQ> [--before N] [--after N] [--json]
praxis handoff create [SESSION] [--through-seq N] [--before N] [--after N] [--file PATH]... [--format prompt|bundle] [--note TEXT] [--output PATH] [--json]
praxis handoff show <ID> [--session ID] [--json]
praxis agent list [--json] | create <PROFILE> [--json]
praxis artifacts read <REF> [--session ID] [--output PATH] [--json]
praxis forum list | show | post | reply | update | delete
praxis memory list | search | add | mode | pin | unpin | delete | digest
praxis ports forward | list | close
praxis mcp [--json] | serve --session <SESSION_ID>
praxis trust status | allow | deny              信任记录在 state/trust.toml（仅允许或拒绝，不再对项目配置做摘要校验）
praxis config show [--sources] [--json]
praxis daemon start | stop [--force] | restart [--force] | status [--json] | run | proxy | schema
praxis logs [-n|--lines N] [-f|--follow] [--level LEVEL] [-g|--grep TEXT]... [-v|--exclude TEXT]... [-t|--target MODULE] [--since TIME] [--until TIME] [--bridge NAME | --stderr] [--path]   （别名 `log`）
praxis schedule add (--at SPEC | --every DURATION | --cron EXPR) [--session ID] <PROMPT | -> | list [--session ID] [--json] | rm <ID>
praxis doctor [--json]
praxis init [--global] [--update]           创建项目/全局配置；--update 增量合并新增默认配置项而不覆盖已有编辑
praxis relay [--site SITE] enable --relay-url URL [--tailscale] [--wireguard FILE] [--cf-access-file FILE] [--proxy URL_OR_DIRECT] [--down-url URL] [--public-url URL] [--public-down-url URL] [--app-url URL] [--name NAME]
praxis relay [--site SITE] connect | pair [--app-url URL] | status | devices | revoke | disable
praxis web [--tailscale [--tailscale-no-auth]] [--cloudflare] [--cloudflare-token-file FILE] [--bind <ADDR>] [--token TOKEN] [--no-auth] [--unsafe-no-auth] [--open] [--trust-proxy] [--trust-proxies LIST]... [--trust-clients|--trust-client LIST]... [--allowed-origin ORIGIN]... [--dev-origin ORIGIN] [--allow-daemon-stop] [--no-qr]
praxis acp
praxis open <PATH> [--preview]              直接打开工作区文件（支持 `:LINE`），不创建会话
praxis host <宿主操作>                       只供回合内的程序使用
```

### 选项作用域

`--workspace`、`--config`、`--state-dir` 和 `--remote`（也读自 `PRAXIS_REMOTE`）是全局选项，用来选择工作区、配置、状态目录或远程主机，另有 `-h`/`--help` 与 `-V`/`--version`（没有 `version` 子命令）。全局选项不与任何子命令的选项同名，避免位置不同带来歧义。

`--remote <HOST>` 启动 `ssh -T -- <HOST> praxis daemon proxy` 在标准输入输出上运行 JSON-RPC 协议，不与 `--foreground` 同时使用，也不加载本机配置或访问本机状态目录；远端模式下需要工作区的命令要求显式传 `--workspace`。`daemon proxy` 把标准输入输出与本机 `daemon.sock` 双向转发；`daemon schema` 输出全部请求、结果与通知的 JSON Schema。关闭默认 `local` feature、启用 `web` feature 编译的 `praxis-remote` 瘦客户端（支持 Windows、macOS 与 Linux）强制要求 `--remote` 或 `PRAXIS_REMOTE`，命令树只保留可经远端 Daemon 执行的入口：`exec`（不含 `--foreground`）、`sessions`、`--list-sessions`、`--list-workspaces`、`daemon status|stop`、`search`、`history around`、`handoff`、`agent`、`artifacts read`、`skill`、`logs`（不含 `--follow`）、`web`（完整支持 `--token`、`--trust-proxy`、`--trust-proxies`、`--trust-clients`/`--trust-client`、`--allowed-origin`、`--dev-origin`、`--allow-daemon-stop`、`--no-qr`、`--no-auth`、`--unsafe-no-auth` 及对应 `PRAXIS_WEB_*` 环境变量）、`acp`、`open` 与远程 TUI。

`--session`、`--last`（二者互斥）、`--model`、`--effort` 和 `--base-url` 出现在根命令、`chat`、`grill` 和 `exec` 上，用来决定要打开或续接的会话以及新会话的模型配置。`--permissions <PRESET>` 是全局选项，取 `read-only`、`low`、`auto` 或 `full-access`，为这条命令新建的会话设置权限（创建后立即写入 `sandbox_changed`）。

`praxis chat` 始终以紧凑 inline 快聊模式运行（强制 `fullscreen = false`、不恢复主 TUI 标签且 `tabs_dir = None`），保留首问、追问、图片附件、`--session`/`--last`、原生滚动复制及完整工具与权限体系，退出时保留终端回滚区中的最终答案。所有交互 TUI（全屏、inline 与 `praxis chat`，无论空闲还是忙碌）遵循统一的退出继续会话约定：正常退出并恢复终端后，只要存在有效 `session_id`，就在标准错误打印醒目的“继续会话”与独立一行严格 POSIX 单引号转义、可直接粘贴执行的续聊命令（按入口使用 `praxis`、`praxis chat` 或远端精简版 `praxis-remote`，保留 `--workspace`、`--remote` 以及显式传入的 `--config`、`--state-dir`、`--model`；绝不输出 `--base-url`、API key、token 或其他密钥）。没有有效会话时不打印无效命令；若退出时仍有后台回合运行，`turn continues in background` 仅打印一次（位于续聊命令前）。

`--list-sessions` 与 `--list-workspaces` 不能与任何子命令、`--session`、`--last`、`PROMPT` 或彼此同时使用；`--list-sessions` 未传 `--workspace` 时列出全部工作区。`sessions` 列出当前 `project` 的顶层会话（按 Git 仓库主检出归并 worktree，非 Git 目录为其自身），`--all` 列出全部项目并将子会话缩进两空格列在其父会话下方。事件表 `events.at` 存储 RFC 3339 本地时间（仅迁移前的历史旧事件为空串），`sessions` 列表本身仍按最近事件的写入序列（`last_seq` / 全局事件先后）排序。每一项包括会话 ID（小写连字符 UUID）、工作区、`last_seq`、运行状态、活动回合、名称（若已设置）与待交付消息数；运行状态来自 Daemon，Daemon 没有运行时显示为空闲。

### 会话的指定方式

| 场景 | 写法 |
| --- | --- |
| 新会话 | 省略 `--session` 和 `--last` |
| 续接指定会话 | 根命令、`chat`、`grill` 或 `exec` 加 `--session ID` |
| 续接当前 `project` 最近活动的会话 | 根命令、`chat`、`grill` 或 `exec` 加 `--last` |
| 对会话执行操作 | `praxis session <ID> <操作>`，会话 ID 是唯一的位置参数 |

`--session` 只出现在根命令、`chat`、`grill` 和 `exec` 上，它的含义是“在这个会话里继续或开始下一回合”。`session <ID>` 下的操作都作用于这个会话，因此不再接受 `--session`，避免同一句命令里出现两个互相冲突的会话参数。`<ID>` 支持完整会话 ID、至少 6 位的唯一前缀，或全局唯一的会话名称。

### 会话操作

| 意图 | 操作 | 执行方式 |
| --- | --- | --- |
| 查看概况 | `show`、`context`、`usage`、`reply`、`pending`（均支持 `--json`） | Daemon 只读 WAL 查询 |
| 产物浏览与导出 | `artifacts [REF] [-o\|--output PATH] [--json]`、`export -o\|--output PATH [--include-artifacts <true\|false> \| --no-artifacts] [--through-turn TURN] [--json]` | Daemon `artifacts/list`、`artifacts/read` 与 `session/export` |
| 持久后台任务 | `jobs [--json]`、`job-log <JOB> [-f\|--follow] [--offset N]`、`job-stop <JOB>` | Daemon `jobs/list`、`jobs/get`、`jobs/read`、`jobs/stop` |
| 跟随进度 | `attach [--after SEQ]` | Daemon `session/subscribe` |
| 停止回合 | `cancel [--turn TURN]` | Daemon `turn/cancel` |
| 运行中补充 | `queue [--replace SEQ] <TEXT>`、`steer [--turn TURN] [--replace SEQ] <TEXT>`、`redirect [--turn TURN] <TEXT>`、`dismiss <SEQ>`、`delivery <SEQ> [--json]` | Daemon 收件箱 RPC |
| 调整工作视图 | `fold [--through SEQ]`、`unfold`、`pin <SEQ>`、`unpin <SEQ>`、`reload` | Daemon `control/apply` |
| 选择模型参数 | `model [--json] [NAME]`、`effort [--json] [LEVEL]` | 无参数时 `session/show`；带参数时 `control/apply` |
| 目标 | `goal [--check <COMMAND>] [<TEXT>\|clear] [--clear] [--json]` | 显示时 `session/show`；设置或清除时 `control/apply` |
| 自主模式 | `auto [--overnight] [--interval <DUR>] [--turns <N>] [--time <DUR>] [--cost <USD>] \| off \| --off` | Daemon `control/apply` |
| Todo 清单 | `todo show [--json] \| set [<TEXT>...] \| update <ID> [--status S] [--text T]` | 查询与修改起点读 `session/history`；改写经 `control/apply`（`set_todo`） |
| 模式切换 | `plan [build\|plan]` | 省略参数时读 `session/show` 后切换；切模式经 `control/apply`（`set_mode`） |
| 权限预设 | `permissions <PRESET>` | `control/apply`（`set_permissions`），回合进行中也可用 |
| 产生回合的整理 | `compact`、`refine [--global] [--yes]`、`distill [--yes] <GOAL>` | Daemon `turn/start` |
| 派生与撤销 | `fork`、`revert [--yes]` | Daemon `session/fork` 与 `session/revert` |
| 交接快照 | `praxis handoff create \| show <ID>`、`praxis history around <SESSION> <SEQ> --before N --after N --json`、`praxis search <QUERY> --session <SESSION> --json`、`praxis artifacts read <ID>`、`praxis skill praxis-handoff` | 主接手流程（纯 shell，不依赖 Python）；回合内可选用 `praxis host handoff` 或 Python `praxis.handoff` |
| 命名、回调与隔离 | `name <NAME>`、`watches`、`unwatch <WATCH>`、`worktree show \| remove [--force]` | Daemon 元数据、回调与 Worktree 管理 RPC |

`reply` 把最近一条答复原样写到标准输出，便于通过管道直接交给 `| pbcopy` 或 `| wl-copy` 这类剪贴板工具。`artifacts` 不带参数列出本会话产物，带 `<REF>` 预览前 8192 B UTF-8 文本（二进制仅报告字节数），加 `-o/--output` 按 256 KiB 分块经临时文件无覆盖写入（`REF` 与 `--json` 互斥，`--output` 须带 `REF`）。`export` 默认携带可达图片与产物（`--no-artifacts` 仅导出元数据），输出消息、事件、图片/产物包含与缺失数、排除的运行时项（`decisions`、`jobs`、`inbox`、`watches`、`schedules`、`permissions`）及敏感内容提示。`import-preview` 与 `import` 分别调用 `session/importPreview` 与 `session/import`，`--workspace` 覆盖全局选项（缺省为当前目录）；`import` 未传 `-y/--yes` 时先打印预览并在标准错误询问 `[y/N]`，拒绝则打印 `cancelled` 并以 `0` 退出。

`job-log` 与 `job-stop` 支持按任务 ID 或名称解析，并先经 `jobs/get` 校验归属当前会话；`job-log` 从 `--offset`（默认 `0`）读取，带 `-f/--follow` 时每 500 ms 轮询直到读完且任务停止。`delivery <SEQ>` 查询指定消息的投递状态、接收回合或替代它的 `seq`。`cancel` 省略 `--turn` 时取消受理时的活动回合；脚本应当传入从 `exec --json` 拿到的回合 ID，避免在并发消息切换回合后误取消下一个回合。

`model` 和 `effort` 只对指定会话生效，不会顺手创建空会话。新会话使用的模型来自根命令或 `exec` 的 `--model`，没有指定时取配置文件默认值。`name` 在回合内部（`PRAXIS_HOST` 已设置时）调用会拒绝改名，避免运行中程序随意篡改正在协作的会话标识。`worktree show` 输出检出位置、创建以来改动、未合入提交与活动任务；`worktree remove` 在有活动任务占用时以 `busy` 拒绝（不受 `--force` 影响），有未提交或未合入改动时默认拒绝（`--force` 可强制），移除后保留分支与历史只读可查，并拒绝在该会话发起新回合或投递消息。

## `exec`：非交互执行

`exec` 提交一条消息，等待回合结束，再把答复交给调用方。`<PROMPT>` 为 `-` 时从标准输入读取全文，缩进和空行原样保留。

### 托管方式

默认经过 Daemon，Daemon 没有运行时由 `exec` 按需拉起。回合属于会话而不是调用这次命令的终端，调用方断开只释放事件订阅，其他客户端可以随时接上 `session <ID> attach`、`steer` 或 `cancel`。`exec` 在标准错误依次打印 `session <id>`、`turn <turn_id>`，并为每次程序调用打印 `{language} $ <首行>` 进度。

`--foreground` 在当前进程内直接运行 Core 并持有会话写入权，回合结束后进程立刻退出，适合 CI 和一次性容器。在此模式下，其他终端只可只读查询已提交记录，对它发收件箱指令或 `cancel` 会得到明确错误。

### 输出约定

标准输出只放结果，确保上游输出能直接接入脚本管道；其余运行进度、确认提示和错误信息都写到标准错误：

| 模式 | 标准输出 (`stdout`) | 标准错误 (`stderr`) |
| --- | --- | --- |
| 默认 | 最终答复的原文 | 会话 ID、回合 ID、调用进度、确认提示和错误 |
| `--json` | JSONL 事件流，每行一个对象 | 错误 |

`--json` 的事件与 Core 的会话事件对齐，不暴露 Daemon 内部 JSON-RPC 协议的线格式。每个事件都带 `type` 与 `session_id`；回合内的事件另带 `turn_id`；对应已提交历史的事件带 `seq`：

| `type` | 含义 | 关键字段 |
| --- | --- | --- |
| `session.started` | 会话已确定 | `model`、`effort`、`created` |
| `turn.started` | 回合已受理 | `turn_id` |
| `message.delta` | 助手文本增量，只用于实时显示 | `text` |
| `item.started`、`item.completed` | 一次程序执行开始或结束 | `call_id`、`language`（`bash` / `python`）、`code`；结束时带 `exit_code`、`output_id`、`timed_out`，有对应信息时附带 `error`、`unknown`、`duration_ms`、`operations` |
| `message.completed` | 一段完整的助手文本 | `text` |
| `turn.completed` | 回合正常结束 | `text`、`usage` |
| `turn.failed` | 回合失败 | `reason` |
| `turn.cancelled` | 回合被取消 | `reason` |
| `session_notice`、`result_published`、`model_retry`、`progress_updated` | 会话通知、发布结果报告、重试与进度更新 | 透传原事件载荷（`result_published` 非 JSON 模式同时打印标题、正文与产物清单） |

其余单条查询命令携带 `--json` 时输出一个 JSON 对象，而不是事件流。用量中缺失的统计写为 `null`，而不伪写成 `0`，让调用方区分“供应商未上报”和“零消耗”。

### 退出码

| 退出码 | 含义 |
| --- | --- |
| `0` | 命令成功；对 `exec` 表示回合正常结束 |
| `1` | 执行失败，包括回合失败、配置错误、Daemon 拒绝或未获人工确认 |
| `2` | 命令用法或运行条件错误（例如在非终端下直接启动 TUI） |
| `3` | 回合被取消 |
| `130` | `exec` 运行期间被用户按 Ctrl+C 中断 |

`exec` 运行期间按 `Ctrl+C` 会向活动回合发起取消，等待结束记录后以 `130` 退出；第二次按 `Ctrl+C` 直接以 `130` 终止客户端。读取方提前关闭标准输出（`SIGPIPE`）时，CLI 停止写出并以 `0` 退出，由 Daemon 托管的回合继续运行，避免下游管道提前截断输出时误杀后台任务。

### 确认约定

`refine`、`distill` 和 `revert` 在修改工作区或记忆文件前需要确认。标准输入是终端时，在标准错误展示差异并询问（同时可通过已授权 TUI 或远程 Bridge 的 `decision/answer` 应答）；标准输入不是终端时一律拒绝，并在标准错误列出被拒绝的路径后以退出码 `1` 失败。`--yes` 接受这些文件写入与撤销确认，但从不批准模型程序的 sandbox 越权（`auto` 自动允许，低权限模式仅在终端询问，无终端时拒绝）。普通消息回合不需要逐次确认，模型执行程序的权限边界由项目信任、`[sandbox]` 和文件撤销机制守住，见 [Core](core.md)。

## 终端样式与纯文本控制

人类可读的 CLI 输出（`--help`、`daemon status`、`sessions`/`--list-sessions`、`--list-workspaces`、`session show`/`usage`/`context`/`goal`/`jobs`/`artifacts`、`schedule list`、`doctor`、`auth status`、`models`/`skills`/`mcp`/`config show`、`trust`/`init`、运行进度、确认、告警与错误）在 TTY 下使用克制的 ANSI 层次：标题与表头加粗，命令与关键 ID 高亮，成功、等待与错误分色，次要信息弱化；列宽按可见宽度先排版后上色，不对用户正文、日志原文或代码盲目上色。

`stdout` 与 `stderr` 各自独立检测 `is_terminal()`，并尊重非空 `NO_COLOR` 与 `TERM=dumb`。管道或重定向、`--json`/JSONL、`--raw`、日志原文、`daemon proxy`、ACP 以及共享 `crates/praxis-daemon/src/rpc/format.rs`、TUI 与 RPC 文本保持纯文本、无 ANSI 转义序列。交互 TTY 下，`sessions`、`--list-workspaces`、`session jobs`、`session artifacts` 与 `schedule list` 使用对齐表格；非 TTY 或无色模式下保留原制表符或紧凑脚本格式。

## 宿主命令

回合内的 Bash 和 Python 程序通过 `praxis host` 调用宿主能力，例如 `praxis host output lines`、`praxis host agent spawn`、`praxis host session fold --through 20`。完整列表见 [Core 的宿主接口](core.md#哪些能力仍然需要宿主)。

`host` 是固定的命名空间。环境变量 `PRAXIS_HOST` 与 `PRAXIS_CALL_TOKEN` 只提供回连地址与凭据，不劫持其他 CLI 子命令的参数解析。因此模型在程序里运行 `praxis exec` 或 `praxis sessions` 时，含义和在用户终端里完全相同；低权限和只读模式限制 Unix socket，这些命令在 sandbox 内连不上 Daemon，见 [Core](core.md#sandbox-与越权)。`praxis host` 在回合外运行时报错，明确限制它只能在执行中的程序里使用。所有宿主子命令统一输出单行 JSON。

## 环境与诊断

`praxis doctor` 逐项检查工作区、配置文件、项目信任、默认模型、凭据、Daemon 与外部工具依赖，每项状态记为 `ok`、`warn` 或 `FAIL`，只有包含 `FAIL` 时退出码才为 `1`。即使配置文件有语法或未知字段错误，`doctor` 也将其列为一项失败结果（指出文件和键名）并继续完成其余诊断。帮助、`--version`、`daemon` 的生命周期管理以及 `auth` 凭据管理都不依赖可用的模型配置，确保配置写坏时仍能查看文档、清理凭据或重启服务。`auth login`、`auth use` 与 `auth logout` 只在本机配置目录上执行，传入 `--remote` 时报用法错误；`models --refresh` 同时刷新内置缓存与 `models.json` 中的自定义 provider 列表。

`trust status` 只读查询，`trust allow` 和 `trust deny` 显式记录用户的信任决定。`logs`（别名 `log`）默认输出主日志末尾 100 行，可用 `-n/--lines` 调整行数、`--level` 按最低级别（`error`/`warn`/`info`/`debug`/`trace`）过滤、`-g/--grep`（可重复，大小写不敏感全匹配）与 `-v/--exclude`（可重复）按内容筛选、`-t/--target` 按 tracing 目标模块子串筛选、`--since`/`--until` 按时间窗口（支持 `10m`/`2h`、RFC 3339、`YYYY-MM-DD HH:MM:SS`、`HH:MM`）筛选、`--bridge <NAME>` 查看桥接日志、`--stderr` 查看 `daemon.stderr`（二者互斥）、`--path` 仅打印日志路径（与 `--follow`、`--level`、`--grep`、`--exclude`、`--target`、`--since`、`--until` 互斥）；本机支持 `-f/--follow` 持续跟随，`--remote` 通过 `daemon/logs` 读取（`daemon/logs` 拒绝带 `origin` 的远程渠道调用，仅限本机及受信任客户端）且不支持 `--follow`。`praxis logs` 本身不初始化文件日志 appender，避免仅查看或查询 `--path` 时创建空文件；正常进程写入的日志目录与日志文件收紧为 `0700` / `0600` 权限，文件日志每行带 `[pid=...]` 进程标识，交互 TUI 与 `praxis open` 期间压制 `stderr` 日志输出。
