# CLI 与 TUI 手册

## 工作区、Daemon 与远端连接

未传入 `--workspace` 时，Praxis 在 Git 仓库中定位仓库根目录，在非 Git 目录中使用当前目录。会话历史、模型配置快照与文件变更记录保存在状态目录（默认 `$HOME/.local/state/praxis`）的 `history.db` 中，模型目录缓存位于同目录 `catalog.cache`。可通过 `--state-dir` 或 `PRAXIS_STATE_DIR` 修改状态目录位置。

全局配置目录（默认 `$HOME/.config/praxis`）包含 `config.toml`、`models.json`、`mcp.json`、`auth.json`、`active-accounts.json`、`AGENTS.md`、`memories/MEMORY.md` 与 `skills/`。通过 `--config` 或 `PRAXIS_CONFIG` 指定其他配置文件时，上述同级文件一并切换到该目录；`$HOME/.agents/AGENTS.md` 始终单独加载。项目受信任时，工作区根目录的 `AGENTS.md` 之后还会加载 `AGENTS.local.md`。

除 `praxis exec --foreground`、本机 `praxis daemon status` 以及无 Daemon 运行时的本机 `praxis doctor` 外，所有客户端命令和带有 `--session`、`--last` 或 `--remote` 的 TUI 都会连接后台 Daemon，并在后台尚未运行时自动启动它。本地直接打开空会话 TUI 时，会在首次提交消息或执行交互操作时拉起 Daemon。

会话与活动回合由 Daemon 持有，因此关闭 TUI 只断开当前界面的事件订阅，不会中止运行中的回合。所有交互 TUI（全屏、inline 与 `praxis chat`，无论空闲还是忙碌）在正常退出并恢复终端后，只要存在有效 `session_id`，就会在 `stderr` 打印醒目的“继续会话”与独立一行经 POSIX 单引号转义、可直接粘贴执行的续聊命令；没有有效会话时不打印无效命令，退出时若仍有回合在运行，`turn continues in background` 仅打印一次。命令入口按当前程序使用 `praxis`、`praxis chat` 或远端精简版 `praxis-remote`，保留 `--workspace`、`--remote` 以及显式传入的 `--config`、`--state-dir`、`--model`，绝不包含 `--base-url` 或密钥。Daemon 从启动时的进程环境中读取模型 API 密钥环境变量；设置新环境变量后，应在对应终端内首次拉起 Daemon，或执行 `praxis daemon restart` 使新变量生效。

### 停止或重启本机 Daemon

`praxis daemon stop` 和 `praxis daemon restart` 遇到活动回合或文件撤销会返回 `busy`。确认可以中断这些工作时，使用 `praxis daemon stop --force` 关闭服务，或使用 `praxis daemon restart --force` 关闭后再启动。两条命令都只操作本机当前状态目录的 Daemon，支持 `--state-dir`，不支持 `--remote`。

强制操作会中断活动回合、后台作业、终端和端口转发。CLI 先发 `SIGTERM` 让 Daemon 执行清理，12 秒后仍未停止才向原进程发 `SIGKILL`。强杀可能留下未完成的文件修改，重启后请检查工作区和任务状态。

### 经 SSH 连接远端 Daemon

通过全局选项 `--remote <HOST>` 或环境变量 `PRAXIS_REMOTE` 可连接远端机器上的 Daemon。例如 `praxis --remote dev --session blueberry-vole` 按远端会话昵称续接，无需指定 `--workspace`。用 `praxis --remote dev --list-sessions` 查看昵称。若启动 TUI 时同时省略 `--workspace`、`--session` 与 `--last`，会弹出交互式远端选择器列出远端工作区与会话（也可直接输入 `/` 或 `~` 开头的远端路径）；传入 `--last` 且未指定 `--workspace` 时自动续接远端最近一次活动的顶层会话；`praxis-remote --remote <HOST> web`（或 `praxis --remote <HOST> web`）同样可在不传 `--workspace` 时启动。客户端运行 `ssh -T <HOST> praxis daemon proxy`，在其标准输入输出上转发 JSON-RPC 请求。

- 远端模式下不读取本地配置文件（只决定本机终端显示方式的 `[tui]` 节除外），也不访问本地状态目录（TUI 恢复标签页索引除外，索引按远端主机与 `project` 保存在本地 `<state_dir>/tui-tabs/` 下）。
- 传给命令的 `--workspace` 是远端主机上的路径，支持以 `~` 开头由远端展开；除上述 TUI 交互选择器、`--last` 与 `web` 外，需要工作区的操作在远端模式下必须显式提供 `--workspace`。
- 远端构建标识与本机不一致时，命令行标准错误输出警告并继续运行，客户端不替远端重启 Daemon。
- 远端模式下，`daemon` 仅允许 `status` 与 `stop`；`auth login`、`auth use`、`auth logout` 与 `exec --foreground` 不可在远端模式下执行。
- 单独发行的瘦客户端 `praxis-remote`（支持 Windows、macOS 与 Linux，关闭 `local` feature、启用 `web` feature 构建）包含 TUI（含 `--list-sessions`、`--list-workspaces`）、嵌入式 `web` 工作台、`acp`、`exec`、`sessions`、`daemon status|stop` 与 `search`、`history`、`handoff`、`agent`、`artifacts`、`skill`、`open`、`logs` 等远端可用的 CLI 命令，不包含本机 Daemon 与执行核心，必须传入 `--remote <HOST>` 或设置 `PRAXIS_REMOTE`。

## Bots

从任意目录运行 `praxis bots`，输入 `n` 创建全局 Bot。在已登记的工作区中还可输入 `w` 创建工作区 Bot。用 `praxis --workspace /path/to/workspace bots` 指定目录，连接远程主机时使用远程路径。列表标注每个 Bot 的范围，输入编号继续对话，或输入 `q` 退出。创建时输入单行名称，长期职责可写多行，在单独一行输入 `.` 结束。已有 TUI 中用 `/bots` 切换到 Bot 的主会话。详见 [Bots 使用指南](bots.md)。

## 命令行选项

全局选项适用于根命令及所有子命令；会话启动选项适用于根命令 `praxis`、`praxis chat`、`praxis grill` 与 `praxis exec`：

| 类别 | 选项 | 说明 |
| --- | --- | --- |
| 全局选项 | `--workspace <DIR>` | 指定工作区根目录 |
| 全局选项 | `--config <FILE>` | 指定全局配置文件路径，默认为 `$HOME/.config/praxis/config.toml` |
| 全局选项 | `--state-dir <DIR>` | 指定状态目录，默认为 `$HOME/.local/state/praxis`（仅在启用 `local` feature 的构建中提供） |
| 全局选项 | `--remote <HOST>` | 经 SSH 连接远端 Daemon；也可由 `PRAXIS_REMOTE` 指定 |
| 全局选项 | `--permissions <PRESET>` | 为这条命令新建的会话设置权限：`read-only`、`low`、`auto` 或 `full-access`；创建后立即写入 `sandbox_changed`。适用于 TUI 新会话、`praxis chat` 与 `praxis exec` |
| 全局选项 | `-h`, `--help` | 输出命令行帮助 |
| 全局选项 | `-V`, `--version` | 输出版本号 |
| 根命令选项 | `--list-sessions` | 列出已知会话（未传 `--workspace` 时列出全部工作区）并退出（与 `--list-workspaces`、`--session`、`--last`、`[PROMPT]` 及子命令互斥） |
| 根命令选项 | `--list-workspaces` | 列出 Daemon 已知的工作区及各自会话数并退出（与 `--list-sessions`、`--session`、`--last`、`[PROMPT]` 及子命令互斥） |
| 启动选项 | `--session <ID_OR_NAME>` | 按昵称、完整 ID 或至少 6 位的唯一 ID 前缀续接会话（与 `--last` 互斥） |
| 启动选项 | `--last` | 续接当前 `project` 最近一次活动的会话 |
| 启动选项 | `--model <NAME>` | 为新会话指定模型名或 `<provider>/<id>` 标识 |
| 启动选项 | `--effort <LEVEL>` | 为新会话指定推理强度：`none`、`minimal`、`low`、`medium`、`high`、`xhigh`、`max`、`persistent`（仅 `openai-codex` 提供商，作为 `reasoning.effort: "disabled"` 发送，配合自主模式的 `praxis.sleep` 使用） |
| 启动选项 | `--base-url <URL>` | 覆盖直连或非 OAuth provider 的模型接口地址；OAuth 账户保持内置官方地址 |

## 子命令

### 会话、编排与执行

| 命令 | 说明 |
| --- | --- |
| `praxis [OPTIONS] [PROMPT]` | 在终端打开 TUI，可附带首条消息；无终端时以退出码 `2` 失败 |
| `praxis chat [OPTIONS] [<QUESTION>...]` | 打开紧凑的 inline 快聊。默认新建会话，不恢复主 TUI 标签。命令行问题作为首条消息发送，可继续追问。用 `--session` 或 `--last` 恢复会话。退出后保留终端记录，并在存在有效 `session_id` 时于 `stderr` 打印 `praxis chat` 续聊命令。 |
| `praxis grill [OPTIONS] <TOPIC>...` | 打开 TUI，并把内置的拷问模板作为首条消息发出，等同于在 TUI 里输入 `/grill <TOPIC>`。接受与 `praxis` 相同的 `--session`、`--last`、`--model`、`--effort`、`--base-url`；指定会话时消息发给该会话，否则开新会话 |
| `praxis exec [OPTIONS] <PROMPT>` | 非交互执行一轮。`<PROMPT>` 为 `-` 时从标准输入读取原文；`--json` 输出 JSONL 事件流；`--foreground` 在当前进程执行而不经过 Daemon；`--yes` 自动接受写入与撤销确认，不批准越权运行；模型的结构化提问（`praxis.ask_user`）与计划审批（`praxis.plan.propose`）在非交互模式下按拒绝处理（`--foreground` 下返回 `denied`） |
| `praxis sessions [--all] [--archived] [--json]` | 列出当前 `project`（Git 仓库主检出及其 worktree 共用）的顶层会话；默认隐藏已归档会话，传入 `--archived` 时一并列出（标注 `[archived]`）；`--all` 列出全部项目，并将子会话缩进两空格列在其父会话下方 |
| `praxis search [OPTIONS] [QUERY]...` | 检索已提交的历史。用 `-k title` 查名称和首问首行，`-k tool` 查命令，`-k output` 查已记录的工具结果。`contains:taskQueue.rs` 匹配字面子串。支持 `-n`/`--limit`、`-k`/`--kind`、`--session`、`--project`、`--workspace`（精确目录）、`--exclude-bots`、`--group`、`-v`/`--exclude`、`--since`、`--until`、`--sort recent\|relevance`、`--before`、`--json`、`--jsonl` |
| `praxis history around <SESSION> <SEQ> [--before <N>] [--after <N>] [--json]` | 只读查看指定会话的事件窗口及关联序号，沿序号再次调用可读原文（`--before`/`--after` 默认 `20`） |
| `praxis handoff create [<SESSION>] [--through-seq <N>] [--before <N>] [--after <N>] [--file <PATH>]... [--format prompt\|bundle] [--note <TEXT>] [--output <FILE>] [--json]` | 为会话创建不可变交接快照（省略 `<SESSION>` 时默认当前工作区最近会话） |
| `praxis handoff show <ID> [--session <SESSION>] [--json]` | 查看指定 ID 的不可变交接快照 |
| `praxis forum list\|show\|post\|reply\|update\|delete` | 访问跨会话/跨工作区共享的全局多 Agent 论坛：`list`（支持 `--category`、`--status`、`--tag`、`--search`、`-n`/`--limit`、`--json`）、`show <POST_ID>`（支持唯一短前缀）、`post <TITLE>` / `reply <POST_ID>`（支持 `--body`、`--body-file`，均省略时从标准输入读取；设置 `PRAXIS_SESSION` 时自动归属对应 Agent 会话，否则默认为 `user`；`reply` 支持 `--parent <REPLY_ID>` 楼层引用）、`update <POST_ID>`（`--status open\|resolved\|archived`、`--pin`/`--unpin`、`--category`）、`delete <POST_ID>` |
| `praxis memory list\|search\|add\|mode\|pin\|unpin\|delete\|digest` | 管理 Route A Markdown 持久记忆与 FTS5 索引：`list`（支持 `--scope`、`--kind`、`--json`）、`search <QUERY>`、`add [--scope global\|project] [--kind <KIND>] [--pin] [--tag <TAG>] <TITLE> <CONTENT>`、`mode <auto\|pinned\|off>`、`pin <ID>` / `unpin <ID>`、`delete <ID>`、`digest [<SESSION>] [--save]`（从会话历史提炼阶段记忆） |
| `praxis ports forward\|list\|close` | 管理经 Daemon 转发的本机回环端口：`forward <PORT> [--label <LABEL>] [--session <ID>] [--json]` 登记端口并在 Web 工作台通过 `/api/ports/<ID>/` 提供 HTTP/SSE/WebSocket 反向代理（远端 `--remote` 下经 RPC 隧道透传）、`list [--json]` 查看活动端口、`close <ID>` 关闭转发 |
| `praxis agent list [--json]` / `praxis agent create <PROFILE> [--json]` | 列出手动配置和本机探测到的 ACP Agent，或按 profile 名新建 ACP 会话 |
| `praxis artifacts read <REFERENCE> [--session <SESSION>] [--output <FILE>] [--json]` | 按 ID 或引用读取归档产物完整内容（不截断）或保存到本地文件 |
| `praxis import-preview <SOURCE> [--workspace <DIR>] [--json]` | 预览导入便携式会话归档包，不创建会话 |
| `praxis import <SOURCE> [--workspace <DIR>] [--yes] [--json]` | 将便携式会话归档包导入为新会话（默认先预览并交互确认，`--yes` 跳过确认） |
| `praxis bots` | 打开或创建全局 Bot 或当前工作区 Bot，见 [Bots 使用指南](bots.md) |
| `praxis external list\|open\|import\|resume <codex\|agy> ...` | 列出、分页阅读、导入副本或在 TUI 续接本机外部 Codex / Antigravity 会话 |
| `praxis relay [--site <SITE>] tailscale\|wireguard\|enable\|connect\|pair\|status\|devices\|revoke\|disable` | 注册加密 Relay 站点、签发 Owner 配对邀请、管理已配对设备与跨站点撤销，见 [配对、Relay 与多主机部署](relay.md) |
| `praxis groups` | 列出所有会话组及其创建者和成员数量 |
| `praxis group <NAME> create` | 创建指定名称的组 |
| `praxis group <NAME> show` | 列出组成员 ID、名称及运行状态 |
| `praxis group <NAME> send [OPTIONS] <TEXT>` | 向组内成员广播消息；`--to` 取 `@all`（默认）、`@idle`、`@running` 或 `@<group>`；`--how` 取 `queue`（默认）、`steer` 或 `redirect` |
| `praxis group <NAME> cancel` | 取消组内成员的活动回合 |

### 单会话操作 `praxis session <ID>`

`<ID>` 支持传入完整会话 ID、至少 6 位的 ID 前缀，或会话名称。

| 子命令 | 说明 |
| --- | --- |
| `show [--json]` | 查看会话摘要与配置信息 |
| `context [--json]` | 查看上下文预算、固定消息及主要结果的 `seq` |
| `usage [--json]` | 查看模型 Token 用量与费用估算 |
| `reply [--json]` | 输出最后一条助手答复原文 |
| `artifacts [<REFERENCE>] [--output <FILE>] [--json]` | 列出本会话归档产物、预览指定引用或通过 `--output` 下载到本地 |
| `export --output <FILE> [--include-artifacts <BOOL> \| --no-artifacts] [--through-turn <TURN>] [--json]` | 将可读会话历史导出为便携式归档包（默认包含可达图片与产物，`--no-artifacts` 仅导出元数据） |
| `jobs [--json]` / `job-log <JOB> [-f] [--offset <BYTES>]` / `job-stop <JOB>` | 列出本会话持久后台作业、按 ID 或名称读取作业日志（`-f` 持续跟踪至退出），或停止作业 |
| `pending [--json]` | 列出收件箱中尚未交付的消息 |
| `delivery <SEQ> [--json]` | 按事件序号查询某条消息的交付状态与接收回合 |
| `attach [--after <AFTER>]` | 以 JSON 帧订阅会话事件与流式文本，`<AFTER>` 默认 `0` |
| `cancel [--turn <TURN>]` | 取消当前活动回合（可限定目标回合 ID） |
| `queue [--replace <SEQ>] <TEXT>` | 将消息排入下一回合；`--replace` 同时放弃原待交付消息 `<SEQ>` |
| `steer [--turn <TURN>] [--replace <SEQ>] <TEXT>` | 向当前活动回合补充指令，可选替换待交付消息 `<SEQ>` |
| `redirect [--turn <TURN>] <TEXT>` | 取消当前活动回合并按新方向开始新回合 |
| `dismiss <SEQ>` | 放弃收件箱中指定的待交付消息 |
| `fold [--through <THROUGH>]` | 折叠工具输出至指定事件序号（省略时折叠全部可折叠部分） |
| `unfold` | 恢复当前窗口中被折叠的工具输出 |
| `pin <SEQ>` / `unpin <SEQ>` | 固定或取消固定本会话某条 `user_message` 原文 |
| `reload` | 重新加载指令文件、记忆、项目信任、技能与 `mcp.json` |
| `model [--json] [NAME]` / `effort [--json] [LEVEL]` | 查询或切换该会话的模型与推理强度 |
| `goal [--json] [--check <COMMAND>] [<TEXT>\|clear\|--clear]` | 查看、设置或清除会话目标；`--check` 指定 `goal.done` 的检查命令，省略文本时查看当前目标，`clear` 或 `--clear` 清除 |
| `auto [--overnight] [--interval <DURATION>] [--turns <N>] [--time <DURATION>] [--cost <USD>] \| off` | 开启、调整预算或关闭自主模式（也可传 `--off` 关闭；默认不限轮次、时长和费用；`--turns 0`、`--time 0\|none\|unlimited`、`--cost 0` 可分别解除对应预算限制；CLI 不接受 `--unlimited` 或 `goal=<TEXT>`，这两项仅在 TUI `/auto` 中支持；已开启时可原地追加或修改预算；允许在 `sandbox = off` 下启动；普通自主模式下，目标没有检查命令时以当前目标之后的 Todo 全部完成为结束条件，`--overnight` 可跨批次继续）；空闲时立即启动第一轮，`--interval 10m` 设置自动唤醒的最小间隔 |
| `compact [INSTRUCTIONS]` | 压缩较早的对话回合；可选传入保留说明交由摘要模型参考 |
| `refine [--global] [--yes]` | 整理项目或全局记忆并展示 diff，确认后写入 |
| `distill [--global] [--yes] <GOAL>` | 提取可复用的脚本或技能并展示 diff，确认后写入（默认写入当前项目 `.agents/skills/`；传入 `--global` 时直接写入全局 `<config_dir>/skills/<skill-name>/SKILL.md` 及辅助脚本，无需项目信任） |
| `fork` | 从已提交历史分叉产生新会话 |
| `revert [--yes]` | 撤销最近一次有文件变更的回合，说明见下文“文件撤销” |
| `name <NAME>` | 为会话设置 Daemon 内唯一的名称（不可在回合内 `praxis host` 环境执行） |
| `archive [--json]` / `unarchive [--json]` | 归档当前会话（从默认会话列表中隐藏）或取消归档恢复显示 |
| `watches` / `unwatch <WATCH>` | 列出或删除该会话登记的跨会话回调 |
| `worktree show` / `worktree remove [--force]` | `show` 查看子会话 worktree 检出路径、自创建起的改动、未合并提交与活动作业；`remove` 删除子会话的 Git worktree 目录并保留分支（忙碌时拒绝；移除后该会话及从它分叉的会话保留只读历史，不再受理新回合） |
| `todo show [--json]` / `todo set [<TEXT>...]` / `todo update <ID> [--status <STATUS>] [--text <TEXT>] [--notes <TEXT>]` | 查看或替换该会话的 Todo 列表；`set` 把每个参数作为 `pending` 项，`update` 修改指定项的 `status`、文本或验收说明（传空字符串清除） |
| `plan [build\|plan]` | 切换会话的 build / plan 模式；省略模式时按当前模式切换（空闲时立即写入，回合进行中随下次模型请求写入） |
| `permissions <PRESET>` | 设置会话的权限预设：`read-only`、`low`、`auto` 或 `full-access`（经 `control/apply` 的 `set_permissions`；回合进行中也可用，下一次模型请求会收到说明） |

> 警示：当子会话的 worktree 目录仍有未提交改动或相对父工作区 `HEAD` 有未合并提交时，`praxis session <ID> worktree remove` 默认拒绝移除。传入 `--force` 会直接删除该目录内尚未提交或未合并的文件改动且无法恢复，运行前先提交或合并需要的分支修改。

### 模型、凭据、扩展与服务

| 命令 | 说明 |
| --- | --- |
| `praxis models [--refresh] [--json]` | 列出可用模型、协议与单价；`--refresh` 强制同步远端目录缓存、自定义 provider 模型列表与上下文窗口和价格数据 |
| `praxis auth login [<PROVIDER>] [--account <NAME>] [--custom] [--base-url <URL>] [--api <FORMAT>]` | 完成 OAuth 登录、在终端录入 API key 或配置自定义 provider；传入 `--account` 时保存至 `<provider>@<NAME>` 并激活 |
| `praxis auth use <PROVIDER> [--account <NAME>]` | 切换该 provider 全局启用的账户；省略 `--account` 时切回默认账户（`<provider>`） |
| `praxis auth logout <PROVIDER> [--account <NAME>]` | 删除默认或指定命名账户的凭据 |
| `praxis auth status [--json]` | 查看所有内置与自定义 provider 各账户的登录状态与当前启用账户 |
| `praxis skills [list\|read <NAME>] [--json]` / `praxis skill <NAME> [--json]` | `skills`（或 `skills list`）列出发现的技能；`skills read <NAME>` 与 `skill <NAME>` 读取技能说明（内置技能无需连接 Daemon） |
| `praxis mcp [--json]` / `praxis mcp serve --session <SESSION_ID>` | 列出已配置的 MCP 服务器；`mcp serve` 将当前会话的 Praxis 协作工具与技能以 stdio MCP Server 形式暴露给外部 ACP Agent |
| `praxis trust status\|allow\|deny` | 查询、授权或撤销当前项目的信任状态 |
| `praxis trust all [on\|off]` | 查看或设置[主机默认信任](workspace.md#项目信任)，覆盖未来新增的项目，单项决定优先 |
| `praxis config show [--sources] [--json]` | 打印合并后的配置（不含密钥）及来源标注 |
| `praxis daemon start\|stop [--force]\|restart [--force]\|status [--json]\|run\|proxy\|schema` | 启动、停止、重启、运行前台服务、启动 stdio 代理或输出 JSON Schema；`status` 展示 Daemon 的进程资源、活动时长、工作区与会话计数、Bridge 运行状态、日志配置与统计及各时间窗口用量，`--json` 输出结构化结果 |
| `praxis logs`（别名 `log`）`[-n <LINES>] [-f] [--level <LEVEL>] [-g <TEXT>]... [-v <TEXT>]... [-t <MODULE>] [--since <TIME>] [--until <TIME>] [--bridge <NAME> \| --stderr] [--path]` | 查看最近日志（默认末尾 100 行，跨轮转文件拼接）；`-f` 持续跟踪本地日志追加与轮转切换（不支持 `--remote`），`--level` 按最低级别筛选，`-g`/`--grep` 保留匹配条目（不区分大小写，可重复且需全部匹配），`-v`/`--exclude` 排除匹配条目（可重复），`-t`/`--target` 按模块子串过滤，`--since` / `--until` 按时间过滤（支持 `10m`、`2h`、RFC 3339、`YYYY-MM-DD HH:MM:SS`、`HH:MM`），`--bridge` / `--stderr` 查看指定 bridge 日志或 `daemon.stderr`，`--path` 打印当前解析到的日志路径（与 `-f`、`--level`、`-g`/`--grep`、`-v`/`--exclude`、`-t`/`--target`、`--since`、`--until` 互斥）；配合 `--remote` 可通过 RPC 查看远端日志 |
| `praxis schedule add\|list\|rm` | 新增（`--at` / `--every` / `--cron`，可选 `--session`）、列出（可选 `--session` / `--json`）或删除定时任务 |
| `praxis doctor [--json]` | 检查工作区、配置、项目信任、Daemon 与依赖工具，存在 `FAIL` 时退出码为 `1` |
| `praxis init [--global] [--update]` | 创建当前项目还没有的 `.praxis/project.toml` 与根目录 `AGENTS.md`；`--global` 改为创建全局 `config.toml`、`AGENTS.md` 与空的 `skills/`，并在首次生成 `config.toml` 时自动探测本机已安装的外部 ACP Agent（覆盖 `opencode`、`kimi`、`command-code`、`agy`、`codex`、`claude`、`copilot`、`gemini`、`goose`、`qwen`、`factory-droid`、`cursor`、`traecli`、`kilo`、`minimax-code`、`auggie`、`cline`、`kiro`、`qoder`、`junie`、`codebuddy-code`、`devin`、`grok`、`hermes`、`vtcode`、`stakpak`、`amp`、`pi` 等）写入 `[agents.profiles.*]`。加入 `--update` 时将新增默认配置段与键值无损合并到已有配置文件中（同时补充新探测到的 ACP profile），保留已有注释与编辑 |
| `praxis open <PATH[:LINE]> [--preview]` | 不创建会话、无需模型配置，直接在 TUI 文件工作台打开工作区文件；`--preview` 以浮层快看打开（按 `Enter` 固定为标签页）。配合 `--remote` 时需指定 `--workspace` |
| `praxis acp` | 通过 stdio 启动 Agent Client Protocol 服务端。`session/new` 与 `session/load` 返回 `model`、`mode`、`effort`、`fast` 与 `permissions` 配置项，编辑器用 `session/set_config_option` 修改，等同 TUI 的 `/model`、`/plan`、`/effort`、`/fast` 与 `/permissions`；计划获批使会话切回 build 或权限变更时，服务端发出配置项更新通知 |
| `praxis web [--tailscale [--tailscale-no-auth]] [--cloudflare] [--cloudflare-token-file FILE] [--bind <ADDR>] [--open]` | 启动嵌入式 Web UI 网关（`praxis-remote --remote <HOST> web` 同样支持）；支持 `--token`（`PRAXIS_WEB_TOKEN`）、`--no-auth`（`PRAXIS_WEB_NO_AUTH`）、`--unsafe-no-auth`（`PRAXIS_WEB_UNSAFE_NO_AUTH`）、`--trust-proxy`（`PRAXIS_WEB_TRUST_PROXY`）、`--trust-proxies <LIST>`（`PRAXIS_WEB_TRUST_PROXIES`，支持 IP/CIDR/域名）、`--trust-clients <LIST>`（别名 `--trust-client`，`PRAXIS_WEB_TRUST_CLIENTS`，局域网免密白名单）、`--allowed-origin <ORIGIN>`（可重复）、`--dev-origin <ORIGIN>`、`--allow-daemon-stop` 与 `--no-qr`。详见 [Web 工作台文档](design/web.md) |
| `praxis host <COMMAND>` | 在运行中的模型代码内访问宿主（`output`、`history`、`process`、`jobs`、`skills`、`mcp`、`agent`、`session`、`handoff`、`schedule`、`web`、`sleep`、`memory`、`ports`）；在回合外调用会报错 |

### 退出码

命令行进程退出码含义固定如下：

- `0`：执行成功，或 `exec` 回合正常结束；
- `1`：执行失败、配置错误、Daemon 拒绝或非终端下确认被拒绝；
- `2`：参数用法错误（包括非终端运行 TUI）；
- `3`：回合被取消；
- `130`：`exec` 执行期间被用户按 Ctrl+C 中断（首次 Ctrl+C 取消回合并等待结束记录，再按 Ctrl+C 立即退出）。

### 输出样式与纯文本控制

人类可读的 CLI 输出（`--help`、`daemon status`、`sessions`/`--list-sessions`、`--list-workspaces`、`session show`/`usage`/`context`/`goal`/`jobs`/`artifacts`、`schedule list`、`doctor`、`auth status`、`models`/`skills`/`mcp`/`config show`、`trust`/`init`、运行进度、确认、告警与错误）在 TTY 下使用克制的 ANSI 视觉层次：标题与表头加粗，命令与关键 ID 高亮，成功、等待与错误分色，次要信息弱化；列宽按可见宽度先排版再上色，不对用户正文、日志原文或代码盲目上色。

`stdout` 与 `stderr` 各自独立检测 `is_terminal()`，并尊重非空 `NO_COLOR` 与 `TERM=dumb`。管道或重定向、`--json`/JSONL、`--raw`、日志原文、`daemon proxy`、ACP 以及共享 `crates/praxis-daemon/src/rpc/format.rs`、TUI 与 RPC 文本保持纯文本、不含 ANSI 转义序列。交互 TTY 下，`sessions`、`--list-workspaces`、`session jobs`、`session artifacts` 与 `schedule list` 使用对齐表格；非 TTY 或无色模式下保留原制表符或紧凑脚本格式。

## 文件撤销（`revert`）

`praxis session <ID> revert [--yes]`（以及 TUI 的 `/revert`）用于还原该会话最近一次记录了文件变更的回合，包括中途被取消或失败但已产生文件改动的回合。命令只在回合首次实际执行 `shell` 或 `python` 前扫描基线，避免纯问答回合产生磁盘扫描开销；待确认期间锁定当前会话，不允许普通 `exec` 并发写入。

> 警示：执行文件撤销会覆盖目标路径的现有内容或删除该回合新建的文件。撤销仅作用于工作区文件本身，不修改对话事件、模型记录、`output` 日志或已存在的空父目录，也不执行 `git reset`、`git checkout` 或 `git stash`；在家目录 `$HOME` 或根目录 `/` 下自动禁用快照，防止遍历整棵用户目录。运行前先查看预览路径，确认不需要保留当前工作区覆盖结果后再批准。

执行流程如下：

1. 命令输出受影响路径预览，并向授权客户端发出 `decision_opened` 确认请求；若标准输入不是终端且未传入 `--yes`，命令立即拒绝修改并以失败退出。
2. 人工确认或通过 `--yes` 确认后，Daemon 再次比对工作区文件当前状态与该回合结束时记录的状态。
3. 若任意文件、权限位或文件类型在回合结束之后又被外部修改，或路径现在位于 `.gitignore` / 符号链接之下，整次撤销直接中止，任何文件都不被更改，以免静默覆盖你在回合结束后继续做的修改或留下部分还原的工作区。
4. 全部校验通过后，Praxis 还原修改或删除的文件字节与权限位，并删除该回合新增的文件；之后仍可继续在同一会话发送后续消息。

## TUI 交互

TUI 有两种屏幕模式，由 `config.toml` 的 `[tui].fullscreen` 选择（默认 `true`，见 [配置](configuration.md#全局-configtoml)）；`praxis chat` 始终使用 inline 模式而不受该配置影响：

| 模式 | 屏幕 | 对话记录 | 鼠标 |
| --- | --- | --- | --- |
| 全屏（默认） | 启动即进入备用屏幕，退出后终端恢复原样 | 标签栏下方的可滚动时间线；停在底部时自动跟随新输出，滚轮与 `PageUp` / `PageDown` 回看，`Ctrl+X g` / `Ctrl+Home` 跳到开头，`Ctrl+X r` 把最近一条回复置顶，`Ctrl+X G` / `Ctrl+End` 回到底部并继续跟随 | 整个会话期间捕获：滚轮滚动时间线，点击标签页切换，点击提示行的 `F1 / ? 帮助` 打开帮助，左键拖动选择时间线文字，松开后复制到剪贴板（与 `/copy` 相同：本机 Windows 用系统剪贴板，macOS 用 `pbcopy`，其余经 OSC 52）并提示 `已复制 N 个字符` |
| inline（`fullscreen = false`） | 终端主屏幕，只重绘底部区域 | 已完成的记录写入终端回滚区，退出后仍留在终端里 | 不捕获，终端原生的滚轮、选择与复制照常可用 |

`praxis chat` 只有一个标签时隐藏标签栏，空闲时仅显示状态行和输入行。打开多个标签后可正常切换。按 `Ctrl+O` 调整后续输出的详情，已写入终端的回答保持原样。想查看之前的执行细节，按 `Ctrl+T` 或使用 `/expand`。输入 `/quit` 或在空输入框按 `Ctrl+D` 退出，正在执行的回合继续在后台运行；正常退出并恢复终端且存在有效 `session_id` 时，`stderr` 会打印醒目的“继续会话”与独立一行 POSIX 单引号转义、可直接粘贴执行的续聊命令（忙碌时 `turn continues in background` 仅打印一次）。

全屏模式捕获鼠标后，多数终端仍可按住 `Shift` 拖动做终端原生选择（个别终端用其他修饰键，以终端文档为准）；只需复制最后一条答复时用 `/copy`。两种模式下，`Ctrl+T` 完整记录、`/diff`、`Ctrl+P` 会话选择器与 `Ctrl+G` 看板都以全屏视图打开；inline 模式在打开期间临时切入备用屏幕并捕获鼠标滚轮，关闭后归还。

答复中的数学公式与图表（`mermaid`、`vega-lite`）在支持 `Kitty`、`Sixel` 或 `iTerm2` 的全屏终端里会直接在正文中后台渲染为高清图片：顶层块公式（`$$...$$`、`\[...\]`、`` ```math ``、`` ```katex ``）在本机装有 `latex` 与 `dvipng` 时于隔离临时目录安全栅格化（禁 shell escape、禁外部读写、限时、支持中文 `CJKutf8`）；顶层 `mermaid` 和 `vega-lite` 复用现有矢量渲染管线。流式输出阶段保持文本显示，避免半截公式或图表频繁重绘。处于 `Halfblocks`/`/images off`、缺少 TeX 工具、渲染中或渲染失败时，块公式自动退回跟随终端背景的 Unicode 排版（不再套代码块深灰底；宽于正文时退回单行避免分数线折断），图表退回 `mermaid-text` / `tui-chart` 文本图，再退回源码。行内公式（`$...$`、`\(...\)`）保持文字基线；完整选中单个公式（含已渲染为图片的块公式）仍可复制 LaTeX 源码。模型侧的公式、Mermaid 与 Vega-Lite 格式规范见内置技能 `praxis-charts`。

顶层 `mermaid` 围栏默认渲染为透明背景的方框字符图。其中 `pie` 与 `xychart-beta` 取 mermaid-text 的解析结果，用 tui-chart 画成饼图、柱状图或折线图；围栏标注为 `vega-lite`（或 `vegalite`）的代码块按 Vega-Lite JSON 子集画图：数据只认内联 `data.values`，`mark` 支持 `line`、`area`、`bar`（竖向、横向、按 `color` 分组）、`point`/`circle`（散点）、`arc`（饼图，`theta`）、`rect`（热力图），`x` 上 `bin: true`、`y` 为 `aggregate: count` 且没有 `color` 的 `bar` 画直方图（其他位置的 `bin` 不渲染），`encoding` 取 `x`、`y`、`color`、`theta` 的 `field` 与 `type`，`title` 显示在图上方；`transform`、`aggregate`、`layer`、`concat`、`repeat`、`data.url` 等不渲染。

全屏和 inline 下，图表超出正文宽度或高于正文区一半时自动折叠。按 `Ctrl+X m` 展开当前会话最近一张图，`[` / `]` 切换前后图表，方向键滚动，`Tab` 切换文本图与源码，`Esc` 返回。无法渲染时，展开后显示原因和源码。按 `c` 复制围栏内的源码，`s` 保存到 TUI 当前目录的 `praxis-<摘要>.mmd` 或 `.json` 文件，已有文件不会被覆盖。

在图表页按 `i` 或 `Enter` 打开高清预览，按 `p` 导出 PNG，按 `v` 导出 SVG。两种导出都在后台按当前主题渲染，文件写入启动 TUI 的本机目录，使用 `praxis-<摘要>.png` 或 `.svg`，不会覆盖同名文件。通过 SSH 连接远端时也保存在本地。`/images off` 关闭预览，仍可导出。PNG 的中文显示取决于本机字体。

对话记录以卡片显示：用户消息、答复与程序执行各带一条彩色竖条和角色标签（`你`、`助手`、`Shell` / `Python`），执行卡片的标题行附带耗时，失败时另带退出码（成功的执行不重复 `exit 0`），钩子的输出（`hook_output` 事件）以普通文本行显示在时间线里。标签栏显示会话绰号，没有绰号时用首条用户消息，再没有则显示「新会话」，窄屏仍截短。

屏幕从底往上依次是按键提示行、输入框、固定状态行，有变化时在状态行上方多一行动态行，其余全部交给时间线。固定状态行从左到右是运行状态（连接、空闲、执行中的语言与耗时、整理上下文时的 `整理上下文中 · 可输入排队`、目标受阻事件 `goal_blocked` / `praxis.goal.block` 触发的 `阻塞 · <reason>`，以及待交付数；`/auto` 在 `goal_blocked` 时随之暂停，直到用户发送新消息或目标更新/完成/清除后解除）、权限预设（`RO`、`LOW`、`AUTO`、`FULL` 等，带沙箱、网络、GPU 与可写目录的角标）、`plan`、模型与推理强度、上下文用量、会话累计 `↑输入 ↓输出` Token（提供商上报缓存时追加 `⚡缓存命中 命中率`）、Todo 进度点、费用与工作区目录、分支；远端连接时主机名单独保留。宽度不够时先去掉费用与 Todo，再去掉上下文与 Token，模型名从中间缩略并保留尾部版本号，权限与运行状态始终保留。右侧有侧栏时，模型、用量与费用由侧栏显示，状态行右端只放当前 `Ctrl+O` 档位。动态行按待决定、重试或冷却、后台任务、队列排序，能合并就合并；队列编辑时显示 `编辑队列 i/n · #seq · Enter 保存 · Esc 返回`，不写进输入值。终端不足 7 行时先去掉按键提示行。

输入框没有边框，底色铺满编辑区，最左两列是提示符 `›`。自适应高度等于文字的折行数（空输入 1 行），最多 10 行；`[tui].density = "normal"`（或 `auto` 在超过 24 行的终端）在文字上下各留一个空行，最少 3 行。`Alt+E` / `Ctrl+X z` 切到半屏或全屏后输入框带边框，便于分辨。按键提示行按完整的「快捷键 动作」单元排布，放不下就少显示几项，不截半个词；`F1 帮助` 用普通次要文字，两种模式下都可按 `F1`（或在输入框为空时按 `?`）打开，全屏模式下也可点击；帮助列出全部按键、鼠标操作与斜杠命令。

全屏模式在消息区右侧显示 Todo 面板（标题与完整列表；条目带阶段时按阶段分组，每组一行标题 `▾ 阶段 完成数/总数`，当前阶段（第一个有未完成项的阶段）默认展开，其余默认折叠，鼠标点击标题展开或折叠），终端宽度不足时隐藏面板，只保留进度点。分支在启动和每个回合结束时读取，用量与费用随 `model_usage` 事件更新，不逐帧查询。

### 全局、标签页与输入框按键

| 区域 | 按键 | 行为 |
| --- | --- | --- |
| 发送与编辑 | `Enter` | 提交输入；会话忙碌时自动发往收件箱排队（`queue`），全屏编辑器下非空提交后自动恢复自适应高度 |
| 发送与编辑 | `Shift+Enter` / `Alt+Enter` / `Ctrl+J` | 在草稿内插入换行 |
| 发送与编辑 | `Alt+E` / `Ctrl+X` `z` | 在自适应、半屏、全屏三种输入框高度间循环切换（自适应高度随内容增长，空输入 1 行，最多 10 行；半屏与全屏带边框） |
| 发送与编辑 | `Ctrl+A` / `Ctrl+E` / `Ctrl+B` / `Ctrl+F` | 光标移至行首 / 行尾 / 左移一字 / 右移一字 |
| 发送与编辑 | `Ctrl+P` / `Ctrl+N` | 编辑框内上移或翻阅较早输入历史 / 下移或翻阅较新输入历史（主会话无弹窗时 `Ctrl+P` 全局用于打开会话选择器，弹窗或子输入框中两者均作用于编辑器） |
| 发送与编辑 | `Alt+B` / `Alt+F` / `Ctrl+←` / `Ctrl+→` | 按词左移 / 按词右移 |
| 发送与编辑 | `Alt+↑` / `Alt+↓` | 在主输入框内逐条浏览并原位编辑待交付队列消息（`Alt+Shift+↑` / `Alt+Shift+↓` 调整排队顺序） |
| 发送与编辑 | `Ctrl+D` / `Ctrl+H` / `Alt+Backspace` | 向后删字符（输入框非空或弹窗输入时）/ 向前删字符 / 向前删词 |
| 发送与编辑 | `Ctrl+U` / `Ctrl+K` / `Ctrl+W` / `Alt+D` / `Ctrl+Y` | 删除至行首 / 删除至行尾 / 删除前词 / 删除后词 / 粘贴上次删除的片段 |
| 发送与编辑 | `Ctrl+_` / `Ctrl+7` | 撤销编辑框内上一步编辑操作 |
| 发送与编辑 | `↑` / `↓` | 补全菜单显示时移动选中项；否则空草稿或在第一条屏幕行按 `↑` 上翻历史输入，浏览中在最后一条屏幕行按 `↓` 下翻 |
| 发送与编辑 | `Tab` | 补全斜杠命令、`$` 技能、`@` 文件/会话引用或工作区路径（命令需要参数时补全为 `<cmd> `，`/` 菜单打开时 `Enter` 直接执行无参命令或应用 `/model` 候选） |
| 发送与编辑 | `Ctrl+V` | 读取系统剪贴板里的图片（Linux 同时支持 Wayland 与 X11），缩到长边 2048 px 以内后附在光标处，显示为 `[image #n]`；剪贴板里没有图片时不做任何事。把标记从草稿里删掉，对应的图片随之去掉。图片随直接消息、会话忙碌时的排队消息以及 `/steer`、`/redirect` 一并发送 |
| 发送与编辑 | 粘贴图片路径 | 粘贴的内容恰好是一个存在的图片文件的绝对路径或 `file://` URL（终端拖放文件时就是这样）时，附上图片，而不是插入路径文字 |
| 发送与编辑 | `Ctrl+Z` | Unix 挂起 TUI，Daemon 继续运行，输入 `fg` 恢复。Windows 保留编辑最近一条排队消息的快捷键。 |
| 取消与退出 | `Esc` | 逐层退出：最上层弹窗 → 缩回半屏/全屏输入框 → 取消当前活动回合 |
| 取消与退出 | `Ctrl+C` | 回合运行中取消回合；空闲且有草稿时清空草稿；空闲且草稿为空时在 2 秒内连按两次退出 |
| 取消与退出 | `Ctrl+D`（空输入）/ `Ctrl+Q` | 退出 TUI，后台回合继续运行；正常退出并恢复终端且存在有效 `session_id` 时，在 `stderr` 打印续聊命令（忙碌时 `turn continues in background` 仅打印一次） |
| 标签页 | `Ctrl+X`（前缀键） | 状态行提示后续键；`Esc` 或其他键取消，该键不当作输入 |
| 标签页 | `Ctrl+X` `n` / `w` | 新建标签页（同 `/new`）/ 关闭当前标签页（同 `/close`，不中断后台会话与回合）。关闭时输入框里还有草稿，草稿连同图片和光标位置按连接目标与会话 ID 留在本次 TUI 进程内，从 `Ctrl+P` 再次打开该会话时放回输入框；切换标签页时各自的草稿保持不变 |
| 标签页 | `Ctrl+X` `a` / `q` | 打开外部 ACP Agent profile 选择器（同 `/agent`）/ 打开待交付队列面板（同 `/queue`） |
| 标签页 | `Ctrl+X` `1`..`9` | 跳到第 N 个标签页 |
| 标签页 | `Ctrl+X` `h` `l` 或 `←` `→`；`Ctrl+Tab` / `Ctrl+Shift+Tab` | 上一个 / 下一个标签页（后者需终端支持增强键盘协议） |
| 标签页 | `Ctrl+X` `p` | 会话选择器，同 `Ctrl+P` |
| 标签页 | `Alt+1`..`Alt+9`、`Alt+←` / `Alt+→`、`Alt+W` | 同上的切换与关闭，保留；手机终端常发不出 Alt，用 `Ctrl+X` |
| 输入 | `Ctrl+X` `e` | 在 `$VISUAL`（其次 `$EDITOR`，都没有则 `vi`）里编辑草稿：TUI 让出终端，编辑器退出码为 0 时把文件内容放回输入框，否则草稿不变 |
| 视图切换 | `Ctrl+O` | 按 精简（默认）→ 折叠 → 轻度展开 → 完全展开 → 精简 循环切换详情，作用于所有标签页和已有记录；切换会清除当前标签页里单独展开的调用。精简：隐藏思考，连续成功的调用合为一行，显示次数、最近一次的语言与总耗时，失败单独成行并在下一行给出原因（Python 取异常类型与最后一条说明，Rust panic 保留位置与首条原因，HTTP 保留状态码与服务端信息，其余取末尾非空行）。折叠：成功的执行只有一行标题，失败的执行另带结果最后 3 行，思维链是一行 `▸ 思考 · N 字`。轻度展开：执行显示前 12 行代码和最后 20 行结果（diff 输出保留前 40 行并着色），思维链显示前 12 行，被截去的部分以 `… 省略 N 行` 标出。完全展开：全部代码、全部结果和思维链全文。回合改过文件时，最后一次执行之后有一条改动记录：折叠为 `✎ 改动 N 个文件  +a −b` 加文件名，轻度展开为每个文件一个标题行和前 40 行着色 diff，完全展开为全部 diff；`Ctrl+T` 总是完整 diff |
| 视图切换 | `Ctrl+T` | 打开完整对话与工具记录分页弹窗 |
| 视图切换 | `Ctrl+P` | 打开当前 `project` 会话选择器 |
| 命令面板 | `Ctrl+X k` 或 `/palette` | 按命令名、中文用途或快捷键搜索。按 Enter 打开页面、执行即时操作或将命令填入编辑器。需要补充参数时，按 Esc 返回原图文草稿。 |
| 执行记录 | `/expand [n]` | 分页查看倒数第 n 次执行，默认最近一次。例如 `/expand 3` 查看倒数第三次，按 Esc 返回。 |
| 视图切换 | `Ctrl+G` | 打开多会话看板 |
| 视图切换 | `F1`，或输入框为空时按 `?` | 打开快捷键帮助（`q` / `Esc` 关闭）。经 SSH 时 F1 的转义序列可能被拆开或被终端截走，`?` 是单字节，总能送达；输入框里已有文字时 `?` 照常输入 |
| 视图切换 | `PageUp` / `PageDown` | 全屏模式下翻动对话时间线 |
| 回复目录 | `/outline` 或 `Ctrl+X o` | 最近回复在前，输入关键词筛选，方向键选择，PgUp/PgDn 翻页，Enter 定位。全屏时间线按一屏保留一行翻页，inline 在完整记录中定位。 |
| 视图切换 | `Ctrl+X g` / `Ctrl+Home`、`Ctrl+X r`、`Ctrl+X G` / `Ctrl+End` | 全屏模式下跳到对话开头、把最近一条回复（没有回复则为最后一条用户消息）置顶、跳到底部并继续跟随新输出；inline 模式的历史在终端自己的回滚区，这些键不起作用。离开底部时有新回复或调用完成，视口不动，动态行显示 `N 条新内容 · ^X G 回到底部`，回到底部后计数清零 |
| 视图切换 | `Ctrl+X v` | 全屏模式下用键盘在正文选择可展开记录（执行记录 `Cell::Exec`、折叠思考 `Cell::Reasoning` 与每回合文件改动 `Cell::Changes`）：进入时选中视口里最近的一条（没有可展开的记录时只给提示），`↑` `↓` 在可展开记录间移动并让它进入视野，`Enter` 单独展开或收起这一条，`Esc` 回到输入框且不取消回合；在正文选择模式下按除 `↑`、`↓`、`Enter`、`Esc` 以外的任意键会自动退出正文选择并照常处理该按键。选中记录的竖条变为 `›`。全屏模式下单击可展开记录同样单独展开或收起，单击网络搜索卡片则直接打开 `/sources` 查看来源（按下与松开在同一格才算点击，拖选不算）；单独展开的记录按轻度展开显示（思考与文件改动按完整内容展开），全局档位为完全展开时仍显示全部，重绘、流式结束、改变尺寸、切换标签页和同一次调用结束后都保持展开，只随 `Ctrl+O` 清除 |

### 弹窗与看板操作

| 弹窗或视图 | 触发入口 | 操作按键与行为 |
| --- | --- | --- |
| 选择框 | `/login`、`/model`、`/schedule`、`/permissions`、`/trust`、`Ctrl+P` | `↑` / `↓` 移动，`PgUp` / `PgDn` 翻页（标题显示 `第 n/m 页 · k 项`），`Enter` 选中，`Esc` 关闭，顶部搜索行按输入做模糊匹配并按得分排序（多个词须全部匹配；`/` 命令菜单同样模糊匹配，名称前缀匹配者在前）；输入 `@` 打开工作区文件（递归 `workspace/complete`）与历史会话（`@session:<id>`）补全；`Ctrl+P` 会话按工作区分组，标题行不可选中；`/login` 列出已保存账户（选中即激活）、未认证 provider、`add named account` 与 `custom provider` 入口；`/schedule` 列出当前会话的定时任务并按 `d` 删除；`/permissions` 交互式选择 `只读`、`低权限模式`、`自动`、`完全访问` 并切换会话级 `network`、`gpu`、`writable_roots` 授权（选中即发 `control/apply`）；信息栏始终显示当前有效预设（plan 模式显示 `只读`），与预设都不符的组合显示 `sandbox <mode> · <approval>`；`Ctrl+P` 列出当前 `project` 顶层会话与等待决定的子会话，并标注运行状态、待决定事项、失败状态、待交付消息数及子会话折叠计数（`▸ N 个子会话`），按 `Ctrl+A` 切换是否显示已归档会话（标注 `[archived]`） |
| 登录表单 | `/login` 选中 API key provider、`add named account` 或 `custom provider` | 在 TUI 内逐项填写 provider、账户名、base URL、API 格式与 API key，key 以圆点遮盖；`Tab` / `↑` / `↓` 切换字段，`Enter` 进入下一项，在最后一项按 `Enter` 提交，`Esc` 取消。OAuth 登录不离开 TUI：授权链接与验证码显示在对话中，后台等待浏览器完成，等待期间按 `Esc` 取消。登录成功后，没有模型的标签页改用该 provider 的默认模型；provider 没有默认模型时打开模型选择框 |
| 分页器 | `Ctrl+T`、`/diff` | `q` / `Esc` 关闭；`↑` / `k`、`↓` / `j` 逐行滚动；`PageUp`、`PageDown` / `Space` 翻页；`Home` / `g`、`End` / `G` 跳到首尾；`←` / `h`、`→` / `l` 横向滚动长代码行 |
| 确认框 | 写入、越权与撤销审批 | `y` / `Y` 同意，`n` / `N` 或 `Esc` 拒绝，`↑` / `↓` 与 `PageUp` / `PageDown` 滚动预览内容。低权限模式的沙箱外执行确认显示完整程序，`y` 允许一次，`s` 在本会话记住同一解释器的相同命令。在写入或越权确认时按 `Ctrl+C` 会拒绝并同时取消回合；在撤销确认时按 `Ctrl+C` 仅拒绝 |
| 提问框 | 模型调用 `praxis.ask_user` | 每页一题，`←` / `→` 或 `Tab` / `Shift+Tab` 换题，`↑` / `↓` 移动。单选题 `Enter` 选中并跳到下一道未答的题；多选题 `Space` 勾选、`Enter` 确认本题。最后一项“其他”按 `Enter`（多选题也可按 `Space`）进入多行输入，`Enter` 确定，`Shift+Enter` 换行，`Esc` 放弃这次输入并恢复原来的选择。没有选项的题直接打开这个输入框，`Alt+E` 在自适应、半屏、全屏高度间切换。题干和选项说明完整换行显示，放不下时 `PageUp` / `PageDown` 或滚轮滚动，正在输入答案时也滚动题目，`↑` / `↓` 会把光标所在选项滚进视野。全部答完后提交；同时有几个提问时逐个弹出；`Esc` 或 `Ctrl+C` 拒绝回答。全屏模式下可以点击选项，效果同单选的 `Enter`、多选的 `Space`。看板上的 `a` 只能拒绝提问，回答要到会话的标签页里 |
| 看板 | `Ctrl+G` / `/board` | `↑` / `k`、`↓` / `j` 选择会话，`Tab` 切换分格模式，`Space` 勾选或取消关注（分格最多同时展示 4 个会话进度），`Enter` 在标签页中打开，`m` 发送 `queue` 消息，`s` 发送 `steer` 补充，`x` 取消活动回合，`a` 应答当前待决定事项，`Esc` 退出看板。看板里，自上次查看后有回合结束或新决定的会话在列表行末标 `● 新`；选中会话的进度区顶部给出自上次查看起的摘要（完成与失败的回合数、执行次数与失败数、待回答的问题与决定，以及最近答复的最后一行）。摘要由已读取的记录直接算出，不调用模型；“上次查看”只记在本次 TUI 运行的内存里，TUI 启动前已有的记录一律算已看过。历史记录不含结构化的文件改动和检查结果，摘要因此不统计它们。 |
| Todo 编辑框 | `/todo` | `↑` / `↓` 选择，`a` 新增，`e` 或 `Enter` 编辑文本，`p` 设置所选条目的阶段（文本框预填当前阶段，留空表示无阶段），`d` 删除，`Space` 在 `pending` → `in_progress` → `done` 间切换，`Shift+↑` / `Shift+↓` 移动条目；添加或编辑文本时 `Enter` 保存、`Esc` 取消；空闲时直接修改并记录，回合进行中经 steer 队列由运行中的回合在下次模型请求前写入并通知模型 |
| 后台任务 | `/jobs` | 列出本会话的后台进程（命令、运行中或退出码、耗时）与子会话（名称、状态、耗时），`↑` / `k`、`↓` / `j` 选择，存在运行中任务时每秒刷新耗时，`Esc` / `q` 关闭 |

### 斜杠命令

`/effort` 显示推理强度和 Fast 状态，空闲时可就近切换 Fast。`/fast` 或 `/fast on` 开启，`/fast off` 关闭，`/fast default` 恢复模型默认值。上游决定是否加速及实际费用。外部 ACP 只支持其声明的档位。

生图后用 `/artifacts <ID>` 查看归档，或 `/artifacts <ID> <本地路径>` 保存。配置与费用见[生图模型](configuration.md#单独配置生图模型)。

输入框输入 `/` 会打开补全菜单，列出匹配的命令，并把当前选中项（默认第一项）的说明段落显示在菜单下方（暗色）；菜单打开时按 `Enter` 直接执行无参命令或应用 `/model` 候选，需要参数的命令则填入 `<cmd> ` 等待继续输入；继续输入参数（如 `/steer fix the test`）后菜单只保留该命令并继续显示它的说明，直到输入不再以该命令开头。垂直空间不足时先去掉说明，再缩短菜单。输入 `$` 会触发技能名补全（`↑`/`↓` 选择，`Tab`/`Enter` 插入 `$<name> `）。`/help` 仍按一行摘要列出全部命令。

在 TUI 或 Web 输入 `/compact 保留实验结果和下一步`，原生会话把说明交给摘要模型。ACP 会话只向声明了 `/compact` 并接受参数的 Agent 发送这条指令。若命令不接受参数，可直接输入 `/compact`。`praxis session <ID> compact "保留实验结果"` 也使用同一入口。

ACP 会话可以补全外部 Agent 声明的命令。与内置命令重名时，输入 `/acp /help` 将 `/help` 原样交给外部 Agent。`/fork` 需要外部 Agent 支持从当前进度分叉，不能指定历史位置。

在 `/queue` 中，`Agent · 名称` 表示其他会话发来的消息。选中尚未交付的普通 Agent 消息或已保留的汇报，按 `s` 补充到当前回合，按 `r` 打断并改做，按 `R` 将保留项重新排队。空闲且队列未暂停时，重新排队会直接开始处理。用 `K` 和 `J` 移动排队项。也可输入 `/steer #12`、`/redirect #12` 或 `/requeue 12`，其中 `12` 是收件箱序号。Agent 正文只读，定时任务、跨实例投递和等待答复的提问不能改投。

会话有活动回合运行时，除 `/steer`、`/redirect`、`/interrupt`、`/cancel`、`/queue`、`/requeue`、`/dequeue`、`/drop`（`/delete`）、`/copy`、`/diff`、`/expand`、`/open`、`/preview`、`/edit`、`/files`、`/image`、`/images`、`/sidebar`、`/help`、`/palette`、`/doctor`、`/status`、`/version`、`/new`、`/close`、`/board`、`/sessions`（`/resume`）、`/archive`、`/unarchive`、`/agent`、`/name`、`/watches`、`/jobs`、`/artifacts`、`/worktree`、`/recap`、`/timeline`、`/source`、`/sources`、`/outline`、`/find`、`/search`、`/jump`、`/rewind`、`/handoff`、`/todo`、`/plan`（无参切换模式；`plan` 模式下 `/plan <任务>` 排队发送）、`/permissions`（`/permission`）、`/schedule`、`/btw`、`/auto`、`/overnight`、`/grill`、`/auth status`、`/quit`（`/exit`）以及不带修改参数的查询命令（`/effort`、`/goal`、`/context`、`/context history`、`/usage`、`/config`、`/skills`、`/mcp`）外，其余会改变会话或认证状态的命令（`/model`、`/effort <level>`、`/goal <text>|clear`、`/fold`、`/unfold`、`/pin`、`/unpin`、`/reload`、`/compact`、`/refine`、`/distill`、`!sh`、`!py`、`/revert`、`/fork`、`/login`、`/logout`、`/auth use`、`/models`、`/trust`）会被拒绝并提示 `等待当前回合结束`，保留草稿待回合空闲后再执行。

| 类别 | 命令 |
| --- | --- |
| 帮助与诊断 | `/help`、`/palette`（命令面板，`Ctrl+X k`）、`/doctor`、`/version`、`/quit`（别名 `/exit`） |
| 状态与界面 | `/status`（分页显示 Daemon 的进程资源、活动时长、工作区与会话计数、各时间窗口用量，以及当前会话的模型、模式、上下文与费用；`--remote` 下显示远端 Daemon 状态）、`/sidebar [auto\|off\|compact\|full]`（切换右侧侧栏模式；`auto` 在 132 列显示窄版、180 列显示宽版）、`/images [auto\|halfblocks\|kitty\|sixel\|iterm2\|off]` |
| 账户与模型 | `/login`（可选 `<provider> [--account <name>]` 或 `custom [<provider>] [--account <name>]`）、`/logout <provider> [--account <name>]`、`/auth use <provider> [--account <name>]`、`/auth status`、`/models [refresh]`、`/model [<name>]`、`/effort [<level>]`、`/fast [on|off|default]` |
| 多会话与标签页 | `/new`、`/close`、`/board`、`/sessions [archived]`（别名 `/resume`；`archived` 参数或弹窗内 `Ctrl+A` 切换显示已归档会话）、`/archive [会话 ID]`、`/unarchive [会话 ID]`、`/agent [<profile>]`（打开已配置外部 ACP Agent 会话；无参打开选择器，同 `Ctrl+X a`）、`/name <名字>`、`/watches`、`/jobs`、`/worktree [<会话ID>]`（查看子会话隔离工作区起点、改动、未合入提交与作业）、`/schedule [<spec> <prompt>]`（`<spec>` 支持 `10m`、`every:30m`、`"cron:0 9 * * 1-5"`）、`/fork [<prompt>]`（带 `<prompt>` 时切换到分叉后立即把它作为分叉的第一条消息发送）、`/btw [<question>\|tab [prompt]\|fork [prompt]\|clear\|new]`（交互式多轮旁路对话浮层：无参打开或恢复、`<question>` 直接提问、`tab [prompt]` / `fork [prompt]` / `Ctrl+T` / 浮层 `/tab` 将旁路对话连同主历史派生为独立新标签页、`clear` / `new` 清空；`Ctrl+X b` 开合，`Esc` 收起后继续接收流式回答，动态行提示进度。每个标签页保留草稿、光标和阅读位置。`Ctrl+C` 取消请求，`Ctrl+R` 或 `/retry` 重试，`Ctrl+Y` 复制，`Ctrl+N` 新话题，`PgUp`/`PgDn` 滚动；不写入原会话历史、不影响运行中的回合，用量以 `purpose=btw` 计入总费用与 `/auto` 预算） |
| 回合与收件箱控制 | `/cancel`、`/steer <text \| #seq \| #seq <text>>`、`/redirect <text \| #seq \| #seq <text>>`、`/interrupt [<text \| #seq \| #seq <text>>]`（无参同 `/cancel`，带参数同 `/redirect`）、`/queue [#seq <新内容> \| <text>]`（无参打开待交付队列面板，同 `Ctrl+X q`；`#seq <新内容>` 原位修改指定排队消息；`<text>` 排入队列）、`/requeue <seq> [新内容]`（支持 `seq` 或 `#seq`）、`/dequeue [seq]`（取回最近或指定序号待交付消息到草稿，支持 `#seq`）、`/drop [seq \| all]`（直接取消并丢弃待交付消息，不放回草稿；别名 `/delete`） |
| 检索、导航与回溯 | `/find <关键词>`（在当前会话问题、回答、报告和错误中搜索，支持 `kind:`/`since:`/`until:`/`sort:`/`-排除`/`"短语"`，Enter 跳转、`Ctrl+P` 预览）、`/search [[--project <路径>] [--session <ID>] <关键词>]`（无参打开跨项目交互搜索，支持同上内联过滤语法与 `project:`/`group:`）、`/outline`（按回复倒序大纲搜索并跳转，`Ctrl+X o`）、`/jump <编号>`（用 `/outline` 中的回复编号跳转）、`/timeline`（会话时间轴，跳到回合、变更、错误或压缩原文）、`/source <seq>`（按 `/context history` 中的起始序号跳回原文）、`/sources`（查看本会话网络搜索来源与引用）、`/rewind`（选择历史回复并在新会话重新编辑原问题与图片，文件不回退）、`/recap [<会话ID>\|deep]`（快速回顾；`deep` 经计费的 `/btw` 旁路深度回顾并标注来源） |
| 图片 | `/image <path>`：把 png、jpeg、gif 或 webp 文件附在输入框（相对路径按工作区解析）；全屏模式在消息下方显示图片，inline 模式只显示 `[image #n · 宽×高 · 文件名]` 一行 |
| 输出、产物与文件 | `/open <路径[:行]>`（Markdown 默认富预览，CSV/TSV 默认网格编辑（`A/B/C` 列标、`H` 表头开关、`Enter`/`e` 改格并纳入脏保护/鼠标移动提交/编辑态粘贴与 `Ctrl+S` 提交、`Shift+方向`/拖选/行列标题选区、`c` 复制 TSV、粘贴 TSV 整批校验（含空行与冻结目标记录 ID）一步撤销重做、`m` 表格菜单支持行列增删移动复制与显式应用排序、`f` 筛选（`关键词` 或 `列=值`）、`o` 临时排序、`t` 统计（空值不计零）、`P` 绘图（折线/柱/散点/直方图，复用图表弹窗导出 PNG/SVG，空值跳过）、`E` 导出筛选/选区到新文件不影响原文件、`F` 冻结前 N 列、`[`/`]`/`0` 调列宽、`/`/`n`/`N`/`S` 查找替换、`p` 切源码并保留 `H`/光标/CRLF 行尾与引号内 LF，归档表格只读、无类型转换/短行不补齐），`p`/`Tab` 切源码并记忆模式，`/` 搜索/`n`/`N` 跳转、`S`/`Alt+R` 替换、`x` 勾选任务，`e` 编辑（≥120 列自动源码+实时预览分屏，80 列单栏）、`Ctrl+S` 保存、`Ctrl+Z/u` 撤销、`Ctrl+Y` 重做、`A` 另存，冲突支持 `c` 对比/`R` 重载/`O` 覆盖已查看版本/`A` 另存，未保存关闭/退出逐个确认，`v` 双栏并排（≥125 列），`f` 日志跟随，`r` 刷新，离底外部更新保锚点，`o` 目录、`l` 链接/锚点、`b`/`Backspace` 返回、`@` 交接选区给输入/BTW/新 Agent（保留草稿、绑定快照、过滤日志/真实选区/压缩范围 2 KiB 预算，手动提交，未保存超限拒引；模型 `praxis.ui.open_file` 仅发所属会话可点击提示，不抢焦点））、`/files`（模糊搜→快看→`Enter` 固定→`Ctrl+X w` 关闭）、`/preview <路径[:行]>`、`@` 引用、`/edit <路径[:行]>`、`/diff [提交]`（`Tab` 切换 HEAD/暂存/未暂存/未跟踪；`o`/`p` 快看）、`/diff turn <t1> [t2] [-- <路径>]`（查看回合净变化）、点击路径快看（拖动复制）、`/artifacts [<ID> [<本地路径>]]`（无参列清单、`<ID>` 只读归档预览、`<ID> <本地路径>` 不覆盖下载）、CLI `praxis open <路径[:行]> [--preview]`（不建会话、无需模型配置；支持 JSON 树/源码、`mmd`/`svg` 预览/源码、图片只读缩放/复制引用/降级、Diff 着色、`.log` `F` 无损过滤）、`/expand [n]`、`/copy`、`/revert` |
| 上下文、交接与记忆 | `/context`（查看上下文预算与构成）、`/context history`（展开最近 20 次压缩档案）、`/usage`、`/trace`（查看按回合拆分的 Token、Prompt Cache 命中率与费用明细）、`/fold [<seq>]`、`/unfold`、`/pin <seq>`、`/unpin <seq>`、`/compact [保留要求]`、`/memory [list\|search <词>\|add [--global] <标题> :: <内容>\|mode <auto\|pinned\|off>\|pin <ID>\|unpin <ID>\|delete <ID>]`、`/digest [--save]`（从当前会话提炼阶段记忆摘要）、`/handoff [--open] [--file <路径>]... [--output <路径>] [--through-seq <N>] [--before <N>] [--after <N>] [--format prompt\|bundle] [说明]`（`--open` 生成快照并立即在新标签页中以该上下文启动续接会话）/ `/handoff show <ID> [--output <路径>]`、`/advisor [<问题>]`（创建只读顾问会话评审当前上下文或问题）、`/verify [<说明>]`（经只读 `/btw` 核验最近回复中的 `file:line`、符号与引用真实性）、`/ports [list\|forward <端口> [标签]\|close <ID>]`、`/attention`（查看并跳转跨标签页待审批、阻塞或报错会话）、`/reload`、`/refine [global]`、`/distill [global] <goal>`（支持 `global` / `--global` 写入全局 `<config_dir>/skills/`） |
| 拷问 | `/grill <主题>`：发送一条普通消息，内容是内置模板，要求模型先调研代码，再用 `praxis.ask_user` 每轮问 1–4 个会实质改变结果的问题（第一个选项是推荐项并说明理由），问到没有未决问题为止，最后输出共识摘要并单独列出未定条目 |
| 目标 | `/goal`（查看）、`/goal [--check "<COMMAND>"] <text>`（设置）、`/goal clear`（清除） |
| 最小唤醒间隔 | `/overnight` 和 `/auto` 都支持 `interval=10m`。从上次自动回合开始计时，跑了 3 分钟就再等 7 分钟，跑了 25 分钟就结束后只续一次。等待计入时间预算。新任务默认无间隔，运行中可用 `/auto interval=15m` 调整，用 `/auto interval=0` 清除。用户消息照常处理。 |
| 夜间持续迭代 | Web 和 TUI 使用 `/overnight time=8h interval=10m turns=160 cost=10 持续优化并实测性能`。参数放在目标前，省略目标沿用未完成的目标。新任务默认不限时长、轮次和费用。每批 Todo 完成后继续推进总目标。`/overnight off` 或 `/auto off` 停止续跑，已启动的持久作业需单独停止。CLI 对已有目标使用 `praxis session <ID> auto --overnight --interval 10m`。 |
| 自主模式 | `/auto [unlimited] [interval=10m] [turns=20\|0\|none] [time=1h\|0\|none] [cost=<美元>\|0\|none] [<goal>]`（开启或运行中原地更新预算；支持在参数中直接附带目标文本；允许 `sandbox = off` 下开启，且在配额暂停 `quota_park` 与 `/redirect` 期间保留 Auto 状态；目标没有检查命令时，当前目标之后的 Todo 全部完成即结束；遇到 `goal_blocked` 时自动暂停）、`/auto off`（关闭） |
| Todo | `/todo` |
| 模式 | `/plan [<任务>]`：无参时切换 build / plan 模式；带 `<任务>` 时直接切入 `plan` 模式并提交规划请求（支持中文等非 ASCII 无空格连写，如 `/plan重构认证`）；`plan` 模式下 sandbox 强制只读并禁用越权，回合进行中无参切换经 `mode_changed` 写入（已处于 `plan` 模式时带 `<任务>` 直接排队，处于 `build` 模式时等待回合结束后再切换） |
| 计划审批 | “批准并执行”保留对话，“压缩上下文后执行”先总结调研，“仅带计划执行”跳过历史对话并保留置顶消息。批准时可沿用本会话的 build 权限，或选择只读、低权限模式、自动、完全访问。选定的权限持续到本会话再次调整，不改全局配置。选择“继续修改”或“留在 plan”会跳过权限选择。 |
| 权限 | `/permissions`（别名 `/permission`，打开交互设置框，可调整预设与会话级 `network`/`gpu`/`writable_roots`）、`/permissions <只读\|低权限模式\|自动\|完全访问\|read-only\|low\|auto\|full-access> [--network\|--no-network] [--gpu\|--no-gpu] [--writable <DIR>]...`（直接设置）：`只读` 为 `read-only` + `on-request`，`低权限模式` 为 `workspace-write` + `on-request`，`自动` 为 `workspace-write` + `auto`，`完全访问` 为 `off`；回合进行中经 steer 队列由运行中的回合在下次模型请求前写入 `sandbox_changed`，并追加当前有效策略说明 |
| 默认超时设置 | `/settings`：在本机编辑全局 `config.toml` 中 ACP、Hook、Shell 与目标检查的默认超时（毫秒，`0` 关闭） |
| 环境只读查询 | `/config`、`/skills`、`/mcp` |
| 项目信任 | `/trust`（打开选择框，标题显示项目根目录与当前状态）、`/trust on`、`/trust off`、`/trust all on` 和 `/trust all off`。经 `workspace/trust` 记录项目信任状态并重载当前会话的配置；回合进行中不可用 |
| 直接运行程序 | `!sh <command>`、`!py <code>`：前缀之后（可跨多行）的全部内容作为一个回合在会话的 Bash 或 Python 解释器中运行，不调用模型；与模型的 `shell`、`python` 调用共用同一解释器状态，可用 `/cancel` 取消，模型在下一回合看到运行的程序与结果 |

### 图片

全屏时间线按比例显示附件和 `await praxis.show_image("plot.png")` 输出的图片。单击预览，右击依次切换适应、放大、全宽，拖动仍选择文字。空输入框按 Enter 预览最后一张可见图片。预览用 + / - 缩放，方向键移动，c 复制图片，s 在本地当前目录新建 PNG（不覆盖已有文件），Esc 返回。inline 保留文件标签。

`/images` 查看当前协议，`/images halfblocks` 强制彩色半块。配置文件的 `[tui].images` 支持 `auto`、`halfblocks`、`kitty`、`sixel`、`iterm2`、`off`。协议由本地终端选择，远程会话也适用。

### 长对话导航

全屏下 Alt+PgUp / Alt+PgDn 跳到上一条或下一条回复。离开底部后，调整终端宽度或切换显示级别会尽量保留当前消息及行偏移。快速连续滚动会加速。完整选中单个公式时复制 LaTeX 源码。输入 `/model` 即显示候选，空格后输入关键词筛选，↑↓ 选择，Enter 确认，Tab 补全。图片标记前按 Delete 或末尾按退格键整段移除，Ctrl+_ 撤销并恢复附件。
