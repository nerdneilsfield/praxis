# Core · 让模型能改变做法

[设计哲学](SPEC.md) · [CLI](cli.md) · [TUI](tui.md) · [Daemon](daemon.md)

Core 提供模型与真实环境之间的接口。用户可以指定一套做法，也可以只说“让发布快一点”。两种请求都经过同一个 Rust 会话，区别在于用户给了模型多少选择。

## 从用户消息到下一次推理

一次用户输入开启一个回合。模型可以直接回答，也可以提交程序。Rust 记录模型给出的调用，交给会话中的 Bash 或 Python 执行，再把退出状态、输出和日志引用交给模型。直接运行与后台 Daemon 托管共用这条路径。

假设用户想缩短发布耗时。模型先在 Python 中构建并提取编译记录。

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

用户追问哪些依赖与网络有关。下一次调用直接执行 `print(sorted(c for c in crates if "http" in c))`。原始输出仍在 `build.stdout` 里，进入对话的只有两次打印的结果。

### Core 接收的操作

Core 不解析文本命令。斜杠命令属于 [TUI](tui.md) 输入框的语法，[CLI](cli.md) 用子命令表达同样的意图，两者都翻译成下面的结构化操作或只读查询：

| 类别 | 操作 | 由谁执行 |
| --- | --- | --- |
| 回合 (`TurnOp`) | `Message`、`Compact`、`Refine`、`Distill`（含 `global` 开关）、`Execute`（用户直接运行的程序，不调用模型） | 会话写入者，持锁执行并产生 `turn_id` |
| 控制 (`ControlOp`) | `SetModel`、`SetEffort`、`SetGoal`、`ClearGoal`、`StartAuto`、`StopAuto`、`Fold`、`Unfold`、`Pin`、`Unpin`、`Reload`、`SetTodo`、`SetMode`、`SetAcpConfig`、`SetPermissions` | 会话写入者，持锁修改状态或写事件，不产生 `turn_id` |
| 查询 | `show`、`context`、`usage`、`reply`、`pending`、`diff`、`recap`、`compactions`、`search`、`worktree`、`artifacts`、`panels`、`schedule/runs` | 通过 SQLite WAL 只读连接直接返回，不等待写入者 |
| 分叉 (`fork`) | 复制已提交事件流创建新会话（支持按 `turn_id` 与 `before`/`after` 边界分叉） | 独立写入新会话记录，排除未结束回合、收件箱待办、用量与运行态作业/进程事件 |

用户消息的文本原样交给模型，首行缩进和末尾换行都保留；全是空白的消息在解析阶段被拒绝。

### 执行与回合的结束方式

| 发生了什么 | 哪一部分停止 | 接下来能做什么 |
| --- | --- | --- |
| 命令退出或 Python 抛错 | 当前命令或程序 | 模型读取退出码、异常和输出，自己决定下一步 |
| 非法函数名、缺参数或参数 JSON 无效 | 该次调用未进入执行 | 记录带 `error` 的 `execution_finished`；参数可序列化成对象时按原 `call_id` 返回错误输出，否则跳过并向模型追加改正提示，回合继续 |
| 单次执行超时 | 当前解释器和它等待的子调用 | 模型收到 `timedOut`、`elapsedMs` 和 `outputId`，可以读取已有输出并继续 |
| 输出达到上限或空响应 | 单次模型响应 | `output_limit` 时仍执行本响应中有效调用，再附续写提示继续回合；空响应附提示继续。`compact` 同样把截断、工具调用和空回复连同原因还给模型重写摘要 |
| 模型请求遇到 HTTP 408、425、429、5xx（含 `overloaded_error` 等瞬态 SSE 错误）、OAuth 401 或非连接被拒绝的瞬态传输错误（响应超时 `RESPONSE_TIMEOUT = 120s`、流空闲超时 `STREAM_IDLE_TIMEOUT = 120s`） | 单次模型请求与候选调度 | 自动重试、流中途回滚、协议降级与多候选故障切换：无可用备用候选时最多重试 `RETRIES = 5` 次，存在多账户或 `[model].fallback` 候选时每候选最多 `RETRIES_WITH_FALLBACK = 3` 次；单候选累计等待上限 `RETRY_WAIT = 120s`（优先采信 `Retry-After`、`retry-after-ms`、`x-ratelimit-*` 重置头或响应体延迟，否则指数退避加抖动）。流中途断连或超时仍可重试；若已向订阅者流出文本或思维链，Daemon 在 `model_retry` 中附带 `rollback: true`、`text_bytes` 与 `reasoning_bytes` 供客户端回滚。检测到 HTTP/2 协议或流错误时降级为 HTTP/1.1（`http1: true`）；OAuth 路线遇到 401 时强制刷新凭据重试一次（非 OAuth 401 与 403 按账户认证失败冷却并切换候选）。`cooldown.rs` 按冷却时长与连续失败阶梯管理路由与账户冷却，切换时写入带 `failover` 的 `model_retry`；`quota.rs` 被动解析响应头中的配额与限流窗口写入内存缓存，所有候选均进入可停放限流或配额耗尽且重置等待 `<= 24h`（`MAX_PARK_WAIT = 86_400s`）时由 Daemon 登记一次性 `quota-park` 定时唤醒（`depth = 0`，连续最多 8 次 `MAX_CONSECUTIVE_PARKS = 8`）并写入 `quota_parked` 事件；超过 24h 则直接失败。上下文超长（`ContextOverflow` / HTTP 413）触发三阶段恢复（模型摘要 → 全量折叠后摘要 → 紧急本地摘要），全部失败才结束回合。连接被拒绝（`ConnectionRefused`）与 `invalid_request_error` 等永久错误不重试；`x-should-retry: false` 跳过快速重试（429 直接记冷却并切换，408/425/5xx 视为永久失败）。等待期间取消立即生效 |
| 用户或父会话取消 | 当前回合、待执行调用及所属后台进程 | 接着上次现场发新消息，查看已经发生的变更，或撤销文件修改；原因记入下一回合输入 |
| 终端断开或服务退出 | 客户端订阅或本地过程 | Daemon 继续托管回合；若服务进程异常退出，下次恢复把未完结调用记为 `unknown` |

模型可用 `timeout_ms` 选择本次等待时间。用户设置了 `[execution].timeout_ms` 时，两者取较短者。两者都省略时，Shell 和 Python 均不限时。单独启动的 `process.start` 进程属于回合，可以跨多次调用读取，回合结束或取消时回收。

取消或失败后，已完成的操作及结果进入后续上下文，缺少结果的调用记为中断或未知。再次开启后续回合重放历史时，先前回合的 `turn_cancelled` 与 `turn_failed` 会一并重放为包含原因的提示项，让新回合里的模型知道上次任务为何中断。服务进程本身退出时，磁盘可能已经改变，内存中的撤销基线也可能丢失。恢复依据已提交事件，不自动重跑命令。

## 工作区里的程序

模型用 `shell(command, timeout_ms, reset)` 执行 Bash，用 `python(code, timeout_ms, reset)` 执行 Python 3。首次调用时启动对应进程。Bash 保留变量、函数和导出环境，Python 保留对象、导入和函数（支持顶层 `await`）。两个解释器共享工作区文件，各自维护当前目录。

Daemon 按会话保留解释器，断开终端后重新连接可以继续使用；`exec --foreground` 模式下解释器随命令进程结束。新会话、分叉会话和子会话各自启动解释器，Daemon 重启后从历史恢复对话，解释器从空环境开始。传递 `reset=true` 会先重启选定解释器。Bash 的 `exit`、触发退出的 `set -e` 或单次执行超时会结束该进程，结果中的 `stateReset` 标明这次退出；取消正在执行的程序也会回收对应的进程组。普通 Python 异常保留已定义的变量。

例如对比打包前后的体积，程序在本地完成两次测量和差值计算，只将结果写到标准输出。下次要重复测量，可以直接把这段程序放进仓库。

```sh
before=$(wc -c < dist/app)
./scripts/package.sh || exit $?
after=$(wc -c < dist/app)
printf 'bytes before=%d after=%d delta=%d\n' "$before" "$after" "$((after-before))"
```

### 哪些能力仍然需要宿主

命令可以自行读写工作区；文件检索、脚本运行、编译和 Git 读写都不经过宿主。只有 Praxis 持有的会话状态、长期运行的进程、外部连接和子会话通信需要回到 Rust。这些能力暴露在 `praxis host` 命名空间下，脚本通过子命令读取数据，用标准输出串联下一步：

| 宿主接口 (`praxis host`) | 返回什么 | 谁持有状态 |
| --- | --- | --- |
| `output lines <ID> [--offset N] [--contains TEXT] [--limit N]` | 匹配行、下一字节位置 `nextOffset`、`eof` | 产物存储 |
| `history read [--after N] [--limit N]` | 带 `seq` 的事件与结果引用 | 会话历史 (SQLite WAL) |
| `process start \| read \| stop` | 任务 ID、输出引用、读取位置与退出状态 | 父回合 |
| `skills [list \| read <NAME>]` | 技能列表与按需加载的正文 | 技能目录 |
| `mcp list \| tools <SERVER> \| call <SERVER> <TOOL> [ARGS]` | 服务名、工具参数结构或调用结果 | 会话 MCP 连接池 |
| `agent spawn \| list \| status \| wait \| events \| send \| cancel` | 派生、等待、流式观测、投递与取消当前回合派生的子会话 | Daemon 子会话 |
| `session context \| fold \| unfold \| compact \| pin \| unpin` | 上下文占用估算与工作视图调整结果 | 会话写入者 |
| `schedule add \| list \| runs \| rm` | 定时任务增删查与投递运行记录（仅 Daemon 托管可用） | Daemon SQLite |
| `jobs start \| list \| get \| read \| stop` | 跨回合持久作业启停、查询与日志读取（仅 Daemon 托管可用） | Daemon SQLite 与产物目录 |
| `sleep <SECONDS>` | 休息至多 12 小时，期间不消耗模型 Token；本会话收到新消息时提前返回，结果含 `elapsed` 与 `woken`（仅 Daemon 托管可用） | Daemon 会话事件 |
| `web fetch <URL> [--raw]` | 状态码、最终地址、转换后的正文与产物 `outputId` | 宿主发起的 HTTP 请求 |
| `web scrape / map / crawl / search` | 结构化抓取、同源站点地图、MCP 多页爬取与统一搜索结果（`ok`/`error`） | 宿主 HTTP / MCP（CRW/Firecrawl/Magpie） |
| `handoff create \| show <ID>` | 回合内可选补充接口，经 Daemon 创建或只读查询不可变交接快照（独立接手方无需 Python，优先使用 CLI `praxis handoff show`、`praxis history around`、`praxis search`、`praxis artifacts read` 与内置技能 `praxis-handoff`） | Daemon SQLite `handoffs`（v22）与产物目录 |

内部请求枚举还包含用于跨会话协作与组编排的 `session.list`、`session.status`、`session.history`、`session.callOutput`、`session.events`、`session.send`、`session.ask`、`session.reply`、`session.inbox`、`session.delivery`、`session.control`、`session.cancel`、`session.watch`（支持 `source_id`、`prompt`、`inject` 及 `job_exited`、`agent_report`、`result_published`）、`session.unwatch`、`session.watches` 与 `group.get`、`group.add`、`group.members`、`group.send`、`group.wait`、`group.cancel`，目标的 `goal.get`、`goal.set`、`goal.done`、`goal.block`，Todo 的 `todo.get`、`todo.set`、`todo.update`，模式与计划审批的 `mode.get`、`plan.propose`，全局多智能体论坛的 `forum.list`、`forum.get`、`forum.post`、`forum.reply`、`forum.update`，定时任务 `schedule.add`、`schedule.list`、`schedule.runs`、`schedule.remove`，持久作业 `jobs.start`、`jobs.list`、`jobs.get`、`jobs.read`、`jobs.stop`，命名产物与结果发布的 `artifacts.add`、`artifacts.list`、`artifacts.get`、`artifacts.read`、`publish`，报告/进度/通知/面板/文件提示/图片展示的 `report.submit`、`progress`、`notify`、`ui.table`、`ui.panel`、`ui.open_file`、`image.show`，能力探测与模型列表的 `capabilities`、`models.list`，以及只读检索 `history.search`（仅检索已提交的用户可见字段，不触发对端完成确认）与 `history.around`，语义见 [Agents](agents.md)、[Orchestration](orchestration.md)、[Daemon](daemon.md) 与 [Python 库](python.md)。`user.ask {questions}` 向用户提结构化问题（含 `type="form"` 表单字段校验：`text`、`number`、`select`）：Daemon 托管时打开 `kind="question"` 的待决定事项，在独立线程上等待回答，不阻塞同一执行的其他宿主请求；本地 foreground 回合返回 `denied`。`plan.propose` 用同一套问题机制提交计划：只在 plan 模式可用，三个选项为“批准并执行”“继续修改”“留在 plan”；选“批准并执行”时立即写入切回 build 的 `mode_changed` 并返回“已批准，开始执行”，同一回合继续执行，下一次执行按新 sandbox 策略重建解释器，其他选择返回用户选择与自由文本。

面向模型的会话命令复用上述宿主路径：`session.control` 以 `session="self"` 定向自己的会话时由当前回合写入者直接更新保存的模型或推理强度（与用户 `/model`、`/effort` 同一配置路径），下一次模型请求前重配模型客户端；`models.list` 返回带价格、可用账户与当前标记的模型目录；`mode.set {mode}` 只允许进入 `plan`（写 `mode_changed`），离开仍需 `plan.propose` 批准；`session.name {name}` 走 `history::rename_session`；`session.reload` 重新读取配置、信任、入口快照与技能并更新保存的 sandbox，下一次模型请求和执行即采用；当前回合不会加载新的项目级 `mcp.json` 与钩子，它们在会话下一次从空闲开始回合时按项目配置重新加载（同一批排队回合沿用已加载的钩子，用户 `/reload` 立即生效）。`session.fork {prompt?, name?}` 通过 Daemon 的 `session/fork` 复制已提交历史（与 `/fork` 相同），可选命名并把 `prompt` 作为分叉的第一条消息启动回合；分叉仍是顶层会话；只有模型发起的分叉才另记父子关系（`session_forks`），供调用方用 `agent.*` 等待和控制，用户 `/fork` 不记。模型发起的分叉一律检查子会话不可嵌套；带 `prompt` 时再应用与 `agent.spawn` 相同的 `max_running`（运行中的模型分叉也计入）与 `max_wake_depth`，再经跨会话投递路径排队，第一条消息保留发送者与深度。`session.refine {global}`、`session.distill {goal, global}` 把对应 `TurnOp` 排入 Daemon 会话写者队列，在当前回合正常结束后按顺序运行；`auto.start` 在检查目标、sandbox 与预算后打开 `kind="auto"` 决定（受 `[decisions.auto]` 约束），仅用户接受后写 `goal_set`（如有覆盖）与 `auto_started`（`started_at` 在批准之后取，并为活动回合挂上时间预算截止计时器），有效 sandbox 按最新会话模式、sandbox 覆盖与保存配置计算，`auto.stop` 无需批准直接写 `auto_stopped`；`session.revert` 在当前回合内经 `kind="undo"` 决定（受 `[decisions.undo]` 约束）调用现有 `undo::undo`。这些需要人工决定的命令在 `exec --foreground` 下返回 `denied`。

网页抓取由宿主直接发出 HTTP 请求：只发 GET，跟随重定向，30 秒超时，只接受 http 和 https。请求不经过解释器所在的进程，所以不受解释器的网络限制。正文最多读取 `[execution].result_bytes` 的 256 倍（默认 4 MiB），余下部分丢弃；`Content-Type` 不是文本类（`text/*`、JSON、XML、JavaScript、YAML）时返回 `invalid`，不做有损解码。HTML 用 htmd 转成 Markdown，正文写入产物存储；返回值里的 `text` 只带前 `[execution].result_bytes` 字节，完整内容用 `output lines <outputId>` 读取，页面被截断或被丢弃时 `truncated` 为真。

宿主所有网页请求共用统一的 HTTP 请求头画像（`crates/praxis-tools/src/web.rs`）：`User-Agent` 默认为 `Mozilla/5.0 (compatible; Praxis/<version>)`，可在 `[web].user_agent` 中覆盖；`Accept` 按请求类型选用 `PAGE_ACCEPT`（HTML/文档抓取）或 `API_ACCEPT`（JSON/文本搜索后端）；`Accept-Language` 默认为 `en-US,en;q=0.9,zh-CN;q=0.8,zh;q=0.7`。接口不接受模型传入自定义 HTTP 请求头。

统一网络搜索按 `RouteKey`（provider、endpoint、API、model、auth kind）缓存能力，而非只按模型名。`[web].mode` 取 `auto | hosted | mcp | praxis | off`（默认 `auto`）：兼容 Responses 协议且能力未被标为 `Unsupported` 时声明 Provider Hosted `web_search`（失败即按该 route 缓存 `Unsupported`，不在同一请求内静默替换工具集重放），Provider 执行的调用标记 `provider_executed=true` 且不进入本地 runtime；其余情况通过宿主 `web.search` 按 MCP/Magpie -> Praxis 配置后端（`serper`、`tavily`、`brave`、`github` 或自定义 HTTP endpoint，含 SearXNG）执行，密钥经 `web.api_key_env` 读取并受 `env_references` 保护。MCP 工具发现（`discover_mcp_tool`）同时支持直连工具（如 `web_search`、`search_web`、`crw_search`、`firecrawl_search`、`crw_scrape`、`firecrawl_scrape`、`crw_map`、`firecrawl_map`、`crw_crawl`、`firecrawl_crawl` 及对应状态查询工具）以及经 `call_tool` 网关暴露的嵌套工具（如 Magpie，从 schema 的 `const`/`enum`/`oneOf`/`anyOf`/`properties` 或 description 解析目标工具名与 `name_param`/`args_param`）。`parse_search_results` 统一归一化 MCP `CallToolResult`、Serper、Tavily、Brave、Firecrawl/CRW、SearXNG 与 GitHub（`html_url`/`full_name`/`description`）的返回结构。`web.mode="off"` 拒绝 `backend` 覆盖。结构化结果与引用持久化为 `web_search_started`、`web_search_call`、`web_search_result`、`web_search_finished` 与 `web_search_failed`。

本地 `web.scrape` 与 `web.map` 在宿主进程内完成 HTML 抓取、正文与元数据提取、绝对化去重链接收集及 `output_id` 归档（复用 `history` 产物存储）；`web.scrape` 与 `web.map` 可通过 `backend="mcp" | "crw" | "firecrawl" | "auto"` 显式路由到已配置的 CRW/Firecrawl MCP 服务，`web.crawl` 则仅作为 MCP 透传接口。所有网页后端遵循显式边界：不做自动重试、不做跨后端静默回退、不内置 Chromium、不绕过 CAPTCHA、不接入代理池、不向解释器暴露任何 API 凭据或自定义请求头。

`PRAXIS_HOST` 只提供回连通道，不改变 CLI 命令解析，回合内运行 `praxis exec` 与在终端中含义相同，见 [CLI 宿主命令](cli.md#宿主命令)；sandbox 开启时这类命令连不上 Daemon，见下文“Sandbox 与越权”。模型启动的程序继承会话和回合引用，外部终端仍显式指定会话。

`output lines` 遇到日志末尾尚无换行符的一段时，若写入方仍在写，这一段暂不返回，`nextOffset` 停在它之前，`eof` 为 `true` 表示已读到当前完整末尾；写入方结束后，这一段作为最后一行返回。本次执行的日志在执行返回前视作仍在写，`process start` 的日志在其首进程退出前视作仍在写，其余产物均已写完。

宿主回连按连接独立处理。一个已连接但尚未发完请求的连接，不阻塞其他连接、取消和期限检查；客户端关闭写端即表示请求发完。

宿主启动解释器时创建一对数据报 socket，自己留一端，另一端由解释器在固定描述符 99 上继承；每次执行通过 `PRAXIS_HOST=fd:99` 与 `PRAXIS_CALL_TOKEN` 把通道和调用凭据交给程序。客户端每发一个请求，先新建一对流式 socket，把其中一端经 `SCM_RIGHTS` 发到通道上，再在留下的一端收发；宿主在执行期间从通道收取描述符，每收到一个就当作一条新连接。这样程序不必自己打开 Unix socket，sandbox 可以一律禁止。每次执行新建两个同名目录：程序正文和输出日志放在状态目录下的 `<state_dir>/exec/prx-*`，sandbox 内的程序写不到那里，一个会话的程序就无法替换另一个会话要跑的程序，包括用户批准后越权运行的那一个；退出状态由解释器写入，留在 `/tmp/prx-*`。子命令和 Python 库通过这套独立于 `daemon.sock` 的单行 JSON 协议（请求 `[token, Request]`，响应 `{"result": ...}` 或 `{"error":{"code","message"}}`，凭据不符时直接关闭连接）连回当前宿主，并在等待程序返回期间继续响应其他请求；如果让子命令直接去抢父会话写锁，就会与等待它退出的父进程互相死锁。直接运行与 Daemon 托管共用这套处理函数，本次执行结束后不再收取请求，上一次执行遗留的请求因凭据不符被关闭；异步后台任务由宿主在独立进程组启动并由所属回合托管。通道是继承的描述符，Bash 启动的子进程会自动带上；Python 的 `subprocess` 默认关闭继承的描述符，要在子进程里运行 `praxis host`，需要传 `pass_fds=[99]`。

### Sandbox 与越权

常驻解释器、`praxis host process start` 启动的后台进程、用户的 `!sh`、`!py`、目标检查命令和钩子（命令钩子与 Python 钩子）都在 sandbox 里运行，策略来自全局配置的 `[sandbox]`（见 [配置参考](../configuration.md)）与会话级覆盖。默认 `workspace-write`：程序可以读任何文件，只能写工作区、`/tmp`、`$TMPDIR` 和 `writable_roots`；默认允许联网和使用 GPU，自动模式可连接 Unix socket。工作区是主仓库登记过的链接 worktree 时，公共目录同样可写，这样子会话能直接 `git commit`：git 目录须位于公共目录的 `worktrees/` 之下，且那里的记录指回本工作区的 `.git`。只凭工作区里的 `.git` 文件不算，模型写得动它。`read-only` 只保留 `/tmp` 和 `$TMPDIR` 可写。两种模式下，会话输出归档目录 `<state_dir>/artifacts` 都可写，因为程序的输出经这里落盘；状态目录的其余部分（会话历史、项目信任）不可写。

有效权限（sandbox 模式加 `approval`）按以下顺序计算：plan 模式强制 `read-only` 并禁用越权（`approval = "never"`）；否则会话若通过 `ControlOp::SetPermissions` 设置了 `sandbox_changed` 事件就用它的 `mode` 与 `approval`，以及可选覆盖的 `network`、`gpu` 与 `writable_roots`（未传则沿用配置里的 `[sandbox]`）；否则全部使用配置里的 `[sandbox]`。策略变化后（配置 reload、plan 模式切换或会话设置变化），下一次执行重建解释器，结果带 `stateReset`。fork 复制 `sandbox_changed`，派生子会话继承父会话的设置。用户设置 sandbox 后，下一次模型请求末尾追加一条说明当前有效模式的 note。带 `origin` 的远程渠道需要 `control` 权限才能调用 `SetPermissions`，本地 `--remote` 客户端与终端一样可以设置；模型自身通过 `session.control` / `session/peerControl` 也无法修改任何会话的 sandbox。自主模式在有效 `sandbox = off` 时同样允许开启。

宿主不在自身进程里施加限制，而是经隐藏子命令 `praxis sandbox [--mode M] [--network] [--unix-sockets] [--gpu] [--writable PATH]... -- 程序` 启动解释器：子命令先限制自己，再 `exec` 目标程序，此后程序派生的所有子进程都继承同一限制。Linux 用 Landlock 限制写入（读取不受限），未启用 `--unix-sockets` 时用 seccomp 限制 Unix socket 和 io_uring，禁网时也限制其他协议族；`socketpair` 不受影响，宿主通道依赖它。macOS 调用 `/usr/bin/sandbox-exec`，Seatbelt 规则改编自 OpenAI Codex（Apache-2.0，见 `crates/praxis-execution/src/sandbox/`）。内核不支持 Landlock 时，解释器拒绝启动并提示可以把 `mode` 设为 `"off"`，不静默降级。这个子命令也可以直接在终端里用来检查策略，例如 `praxis sandbox -- sh -c 'touch ~/x'` 会失败。

`auto` 在开启网络时允许访问 Unix socket，支持连接本机 Daemon 和开发工具。低权限和只读模式仍限制 Unix socket。能连接 `daemon.sock` 的程序可调用 `decision/answer`，自行批准正在等待用户确认的命令。

解释器启动时绑定当时的策略。`/reload` 改变策略后，下一次执行会重建解释器，结果带 `stateReset`。子会话按父会话配置启动并继承相同的 `[sandbox]` 策略；父会话处于 `plan` 模式时，派生的子会话同样以 `plan` 模式启动。

模型需要越出 sandbox 时（例如联网安装依赖、写工作区外的缓存），在 `shell` 或 `python` 调用里加 `escalate: true` 和一句 `justification`。`approval = "auto"` 时直接在沙箱外执行。`approval = "on-request"` 时，宿主打开一个 `kind = "escalate"` 的决定，摘要是理由，正文是完整程序；这个决定不受 `[decisions.*]` 超时规则影响，一直等到用户回答或回合取消。批准后，宿主用与常驻解释器相同的引导脚本起一个一次性进程，在 sandbox 外运行这段程序：Python 仍支持顶层 `await` 和 `praxis` 库，Bash 仍可调用 `praxis host`。这个进程不共享常驻解释器的变量、导入和当前目录，结束后即回收。它经 `process.start` 启动的后台进程仍按会话的 sandbox 策略运行：批准的只是这一个程序。拒绝时调用结果为 `{"error": "user denied escalation"}`；`approval = "never"` 时直接返回 `{"error": "escalation disabled by approval = never"}`。`mode = "off"` 时没有 sandbox，`escalate` 被忽略，程序照常在常驻解释器里运行。

`praxis exec`（包括 `--foreground`）在终端上直接询问；只有需要询问时才要求交互终端。输入 `y` 允许一次，`s` 记住当前会话中同一解释器和完整命令。未获批准的非交互请求会被拒绝，模型收到上面的拒绝错误，回合照常继续。`--yes` 只接受写入和撤销确认，从不批准越权。本地派生的子会话等无人应答的场合同样按拒绝处理。

### 并发与结果归属

普通程序用管道、后台作业、`wait` 或语言自带的并发库表达依赖。Rust 并发服务各个宿主子调用，独立读取、委派和外部请求可以先后完成，由程序等待自己需要的结果。模型同一响应中的多个 Bash 或 Python 调用按给出的顺序运行，避免宿主去猜测任意 shell 文本是否会同时修改相同文件。需要前一步成功才继续时，程序用 `&&` 表达；单条命令非零退出或超时后，同批后续调用照常执行。只有收到用户取消时才停止后续调用，并为尚未执行的调用补上带原 `call_id` 的中断结果。

会话写入者按实际发生顺序提交事件，模型请求按原 `call_id` 配对。一个程序启动多个子任务时，每项都有自己的任务或子会话编号；父调用的结果可以只是一行汇总，用户仍能从执行记录追到原命令和输出。

命令结果带 `exitCode`、`outputId` 和可直接阅读的输出；超出用户配置 `[execution].result_bytes` 上限时，交付截断预览和原文引用。`output lines` 的游标指向已扫描的原始字节，未匹配过滤条件的行也推进游标；读到当前末尾与进程退出分别报告，读取结果本身可以直接交给下游脚本处理。

### 钩子

钩子是用户要求在会话固定位置运行的程序，定义方式见[配置参考](../configuration.md#钩子)。一次事件先运行命令钩子，再按路径顺序运行 Python 钩子；每个钩子在工作区于 sandbox 内启动，环境变量过滤与模型程序相同，各占一个进程组，遵守配置的执行超时，取消回合同时停止正在运行的钩子。

| 写法 | 进程 |
| --- | --- |
| 命令钩子（`[[hooks]]`） | `[execution].shell -c COMMAND`，事件 JSON 在标准输入 |
| Python 钩子（与事件同名的函数） | `before_execution`、`after_execution` 在会话常驻的 `hook_kernels` Python 解释器里复用运行（首次调用惰性启动，每次事件使用独立的 `_ns` 字典并在结束后关闭其事件循环与恢复工作目录；超时、非零退出、执行错误或策略变化时丢弃重建），与模型程序共用同一套宿主连接，可用 `praxis`；`turn_end` 每次在独立的 `python3` 进程里运行，没有宿主连接 |

| 时机 | 钩子的结论 | 会话的做法 |
| --- | --- | --- |
| `before_execution` | 退出码 2，或返回 `{"block": reason}` | 程序不运行。记一条带 `error` 与 `output` 的 `execution_finished`，模型在输出位置读到原因 |
| `before_execution`、`after_execution` | 其余有输出的结束方式 | 以 note 紧跟这次程序输出进入下一次模型请求 |
| `turn_end` | 退出码 2，或返回 `{"block": reason}` | 回合不结束：原因作为 note 交给模型，模型继续当前回合 |
| `turn_end` | 其余有输出的结束方式 | 写成 `hook_output` 事件展示给用户，不进入模型上下文 |

`after_execution` 的退出码 2 与 `{"block": reason}` 不阻止任何事（程序已经运行），只把 stderr 或 reason 作为 note。用户用 `!sh`、`!py` 直接运行程序的回合没有模型读取 note，钩子的输出同样写成 `hook_output` 事件。事件 JSON 的字段见配置参考；钩子需要本轮改动过的文件时自行运行 `git diff --name-only`，撤销快照按回合而非按执行计算，不提供给钩子。

## 任务进行中改变方向

以“缩短发布耗时”为例，构建已经开始。用户的下一句话有几种完全不同的含义：

| 用户原话 | 操作 | 当前工作 | 消息去向 |
| --- | --- | --- | --- |
| “做好后再构建 ARM 包” | `queue` | 继续 | 当前回合正常结束后，作为下一回合 |
| “保留调试符号” | `steer` | 继续 | 当前回合下一次推理 |
| 后台监控或外部脚本补充事实（`how = "inject"`） | `inject` | 若忙且可接收则内联；否则不唤醒 | 当前回合忙且处于可接收 steer 窗口时作为内联 `steer` 在下次请求前交付；否则持久化并暂存至 `injected` 缓冲且不开启新回合，待下一次回合启动时排在主用户消息前一同交付 |
| “先停下” | `cancel` | 停止 | 保留现场，原有的排队消息留在收件箱 |
| “停，先查重复打包” | `redirect` | 停止 | 暂停原有排队任务，立即以新方向开启下一回合 |

排队、补充与改向消息也可以带图片，图片在 Daemon 侧解码、缩放并按内容哈希存储，收件箱事件与历史重建记录引用，交付为 `user_message` 时把引用带进对话并随请求发送给模型。Core 通过会话收件箱读取补充消息。工具调用和结果全部配对后，组装下一次模型请求前取出待交付的 `steer` 原文。模型给出最终文本时，在关闭回合前也会查看一次；若有新要求，保留这段文本作为中间回答，追加带 `source_seq` 的 `user_message` 并继续当前回合。这样，恰好赶在回答末尾的纠正也能生效。

提交最终结果与关闭收件箱由同一写入者排序。已经关闭的回合收到的 `steer` 保留为 `retained` 状态供用户 `/requeue`。取消或失败时，未发送的排队消息仍然可取回；`redirect` 只启动用户指定的新任务，旧队列保持暂停，直到用户重新安排。

## 能力发现、派生与复用

新会话、`reload` 和 `compact` 形成更新目录的时机。目录为空时省略；非空时注入可按需调用的技能名称和一句话简介，以及已启用 MCP 服务的名称。内置技能（随二进制发布，固定排在最前）之后才是全局和项目技能。技能目录按估算超过上下文窗口的 2% 时，只有非内置技能退化为名称，并提示用 `praxis.skills.list()` 查看简介；内置技能保留简介。具体技能正文和 MCP 工具 JSON Schema 仅在模型请求 `skills.read` 或 `mcp.tools` 时按需读取。会话窗口内观察到增删时，在下一轮输入尾部告知变化，历史前缀保持原样以维持缓存稳定。

派生子会话时沿用父会话的模型、推理强度（调用方可分别覆盖）、`[sandbox]` 策略与模式（父会话为 `plan` 时子会话同样以 `plan` 启动），认证沿用对应账户。子会话继承父会话的工作区、显式 `--config` 配置文件路径与入口快照，拥有独立的事件历史与解释器；传入 `worktree=true` 时可分配独立的 Git worktree，未传入时共享同一工作区文件系统。父回合启动委派时即写入 `agent_spawned` 并记录 `childSessionId`，即使父调用提前结束，用户也能找到子会话已经完成的工作。

父任务的总用量可以展开到各个子会话，按产生请求的会话分别记账；并行委派的费用相加，墙钟时间从父任务起止时间计算。是否委派、交给谁、如何使用答复由调用方决定。

`refine` 整理经验，`distill` 把本次工作中值得复用的程序提取为独立脚本或技能。二者复用当前会话，在写入前展示 diff 预览并等待用户选择。用户可以只留下打包测量脚本，下一次在 CI 中直接调用；需要说明适用场景时再附上 `SKILL.md`。`distill` 传入 `global = true`（CLI `--global`、TUI/Web `/distill global`、Python `global_=True`）时写入全局 `<config_dir>/skills/<skill-name>/SKILL.md` 及辅助脚本，无需项目信任即可被 `Skills::from_config` 自动发现。普通回合结束时不产生额外推理，脚本的版本与维护沿用仓库本身。

## 同一份工作，三种视图

同一份工作由三种独立维护的视图支撑，各自承担不同的持久化职责。

**事件和产物**保存当时发生的事情。SQLite 与产物目录按 `seq` 不可变追加原始输入、模型响应、执行代码、输出和用量记录。模型的假设可能被推翻，原测量仍然可用；用户恢复会话时可以看到原文和调用结果。

**工作上下文**是下一次模型请求需要的材料。系统提示、工具声明和入口快照构成稳定前缀，会话消息按序追加，大输出可通过 `outputId` 取回。

Native 请求先写本次会话的角色和任务指引。Bot 在开头读到名称、职责和工作范围。运行中的 Praxis 提供通用指引，重开会话时沿用快照里的沙箱、技能目录、MCP 服务和项目文件。Daemon 托管的会话还会收到记忆、持久作业、定时任务与自动模式的用法。外部 ACP 客户端从 MCP 初始化响应读取工具指引。

本机 Web 会话通过 `PRAXIS_WEB_URL` 给 shell 和 Python 提供运行地址。系统指令只说明何时使用这个变量。远端和终端会话切换时刷新指引，客户端信息不会追加为用户消息。模型可按主题调用 `await praxis.capabilities("history")`，再按命中记录回读原始事件和关联序号。

**长期知识**由用户控制。新会话固定当时的全局指令（`~/.agents/AGENTS.md`、`<config_dir>/AGENTS.md`）、受信任项目的 `AGENTS.md` 与 `AGENTS.local.md`，以及对应的 `MEMORY.md`；重新连接沿用原快照，显式 `reload` 才采纳磁盘变化。整理记忆时模型只提出差异，由用户决定是否应用，不修改行为规范。

### 折叠、压缩与用户原话

本地预算不把工具调用的 `thought_signatures` 当作可见文本计数。历史与后续请求仍保留供应商需要的签名。正常回合的 `model_usage` 记录模型标识、上下文版本与发送时估算，用于会话重开后的校准。折叠或压缩改变上下文版本，更换模型会改变可用的测量基准。压缩请求本身的用量计入累计统计，不会替代下一次正常请求的输入测量。

![当前上下文占用与整棵会话树累计用量关系图](../assets/session-lifecycle.svg)

*Native 会话依据本会话最近有效的输入实测与新增估算判断是否触发压缩，ACP 上下文占用由外部后端单独报告；累计用量按请求记录并包含子代理。*

用户通过 TUI 的 `/fold [seq]` 或 CLI 的 `praxis session <ID> fold`、模型通过 `praxis host session fold --through SEQ` 将指定序号及之前的工具结果换成紧凑引用；展开使用 `/unfold`、`praxis session <ID> unfold` 或 `praxis host session unfold`。`session context` 分开列出稳定前缀、对话和工具输出占用，并列出占用较大的结果及 `seq`，方便用户与模型据此选择折叠范围。用量统计来自正常请求，折叠本身没有模型调用。

模型调用 `praxis.context.compact(instructions=None)`（或 `praxis host session compact [--instructions TEXT]`）时，程序运行中不能改写上下文，Core 只写入 `context_compact_requested`，在同一回合下一次模型请求前执行压缩：回合之前已结算的回合换成摘要，当前回合原样保留，`instructions` 附在交接请求末尾；同一边界前多次调用以最后一次为准。模型也可调用只读 `praxis.context.status()`（或 `praxis host session context-status`）查询窗口、估算/实测输入、自动阈值、剩余空间、配置最大输出、当前动态输出预算与上次压缩。此外，`[context].auto_compact` 按总上下文窗口计算主动压缩阈值（`crates/praxis-context/src/budget.rs`）：预留空间取 `round(context_window * auto_compact)` 与最小保留下限 `min(16384, context_window / 4)` 中的较大值（默认 `0.1`，如 400K 窗口约 360K，小窗口按四分之一窗口封顶），输入达到 `context_window - 预留空间` 时触发；设为 `0` 时关闭主动阈值压缩，但 ContextOverflow 恢复仍有效。触发主动阈值前优先参考本会话实测输入：仅当同一模型且上下文 `epoch` 未变时，取 `measured_input + delta`（上次上游实测输入 tokens 加上新增估算差值），其中 `delta == 0` 视为实测、`delta > 0` 或基准失效视为估算；达到阈值后，Core 先调用 `fold_older_unfolded_outputs` 尝试折叠更早回合及当前回合最近一次模型输出之前的未折叠工具输出，仅当折叠后仍高于阈值时才执行摘要压缩。遇到上游上下文超长（`ContextOverflow` / HTTP 413）时执行三阶段恢复：第 1 阶段直接调用模型生成摘要；第 2 阶段先折叠全部未折叠工具输出再尝试模型摘要；第 3 阶段执行紧急本地摘要并关闭本回合后续主动压缩。`reserve_output_tokens` 兼容既有配置，语义是单次请求最大输出上限；支持 `max_tokens` 的 API 按 `min(configured_max_output, max(4096, context_window - input - headroom))` 动态收缩输出（其中使用估算输入或 `delta > 0` 时额外扣除 `input / 20` 即 5% 估算余量，收缩下限 `OUTPUT_MIN = 4096` 受已配置最大值约束，compact 摘要请求独立封顶 `SUMMARY_MAX_OUTPUT_TOKENS = 32768`），不支持 `max_tokens` 的 API（如 Codex Responses）保持原请求形状。模型返回空回复且未超主动阈值时按连续 3 次空回复上限追加提示重试；若此时已超过 `auto_compact_threshold`，仍先调用 `compact_or_fold_on_overflow` 压缩上下文后再重试。每次模型请求动态附加短 `context_status`（不写历史、不进 compact 输入、不伪造 `measured_input`）。压缩事件 `reason` 区分 `threshold`、`model_request`、`context_overflow`、`manual`，TUI 按原因显示不同文案。

显式 `compact` 使用当时可见的工作视图，把交接请求附到历史末尾，保留最近完整回合，不会改写原始历史。若压缩响应因输出上限被截断、意外发出工具调用或仅返回空白内容，Core 把原因写回输入让模型继续重写，直到产出可用摘要。交接摘要保留已折叠部分的来源范围；新检查点生效后，摘要覆盖区内的旧折叠边界随旧窗口结束，最近保留的完整回合按原文恢复。例如折叠到 20，压缩覆盖 1–10、保留 11–20 时，新视图中 1–10 由摘要表示，11–20 恢复原始结果；后续展开只作用于新窗口，早期原文仍可按 `seq` 查询。

用户在 TUI 用 `/pin <seq>`、在 CLI 用 `praxis session <ID> pin <seq>` 固定一条自己的 `user_message`，用 `unpin` 解除（`seq` 不指向本会话 `user_message` 时报错）。这两个命令不开回合、不调用模型，各自写入一条引用原消息 `source_seq` 的事件。固定的原话还在保留区时只展示一次且位置不变；若来源落入压缩摘要覆盖范围，工作视图会在摘要之后补入一条带来源 `seq` 的用户消息。解除固定只影响之后的视图，历史不变。`session context` 逐条列出当前固定的消息及 `seq`，使模型无需从长对话里猜测哪些要求属于永久约束。

## 模型、凭据与成本

Responses（`openai-responses`）、Chat Completions（`openai-completions`）、OpenAI Codex Responses（`openai-codex-responses`）、Anthropic Messages（`anthropic-messages`）、Google Generative AI（`google-generative-ai`）与 Google Interactions（`google-interactions`）六类协议共用同一套会话语义，适配器负责转换协议与用量统计。用户消息带图片时，请求时按 `sha256` 从 `<state_dir>/blobs` 读出字节，按协议转成对应的图片内容块（Responses 与 Codex 使用 data URL、Chat Completions 使用 `image_url`、Anthropic 与 Google 使用 base64/binary source）；重放历史时每次请求都会带上这些图片，上下文估算每张图片按固定 1500 token 计。压缩请求里的图片只留 `[image #n · 宽×高 · 文件名]` 文本引用，摘要不含图片字节。模型由 `<provider>/<id>` 唯一标识，选择结果随会话保存，切换模型后仍可继续同一份工作。更新 provider 模型目录与更新运行时是两件独立的事；`praxis auth login --custom` 接入的自定义 provider 将 API key 存入 `auth.json`、endpoint 与模型条目存入 `models.json`，后续 `praxis models --refresh` 会从其 `/models` 端点重拉模型列表并保留手工设置的名称、上下文窗口与单价。

`/models` 端点通常只返回模型 `id`，没有上下文窗口和价格，导致上下文预算按 `128000` 默认值估算、费用显示为未知。为此目录在合并完内置目录、`catalog.cache` 与 `models.json` 之后，用 models.dev 与 LiteLLM 两份公开数据补齐仍然缺失的字段，已配置的值一律不动。名称按小写、去路由前缀、版本号 `.` 与 `-` 等同、去日期与 `:free` 等后缀逐层匹配，同名候选优先取模型厂商的原价。provider 的 `/models` 自己报告了上下文窗口时直接采用。公开数据由 daemon 在后台下载，结果写入状态目录的 `model-metadata.json`，超过 24 小时才更新；同一个后台循环也按期刷新内置目录，并每天同步一次自定义 provider 的模型列表。加载配置只读这个文件，因此离线和首次启动都不会阻塞，只是暂时没有补齐的数据；TUI 接入自定义 provider 时会先补下载，手动刷新也会重新下载。

多账户凭据保存在 `auth.json`（默认使用 `<provider>` 键，命名账户使用 `<provider>@<NAME>`），全局当前启用账户记录在同目录下的 `active-accounts.json`（两者权限均为 `0600`）。不在 `auth.json` 内部附加活跃标记字段，可使 `auth.json` 始终保持纯 Pi 兼容格式，外部工具读写同一凭据文件也不会受额外字段干扰；OAuth 刷新令牌时也会写回最初读出的那个条目键，避免覆盖其他账户。

各 provider 所需的会话或回合关联请求头直接在 `builtin-models.json` 与用户 `models.json` 的 `headers` 模板中声明 `{session_id}` 与 `{turn_id}`（例如 `command-code` 发送 `CommandCode-Session-Id: "{session_id}"`，`opencode-go` 发送 `x-opencode-session`、`x-opencode-request` 与 `x-opencode-client: "praxis"`，`minimax-code` 与 `minimax-code-global` 发送 `x-mavis-session-id`），由核心在构建客户端与发起每次请求时统一展开，不在 Rust 代码里按 provider 名称硬编码分支，第三方兼容网关也能用同样配置接入。如果用户在 `models.json` 中为某内置 provider 设置了非空 `headers`，它会整表替换该 provider 的内置映射，因此需要同时保留其中原有的会话头。

每个完成的模型响应记录 `purpose`、总输入 `input_tokens`、`cached_input_tokens`、`cache_creation_tokens`、`output_tokens`、`cost_usd` 与首字延迟 `first_token_ms`。总输入包含缓存读取命中，未命中量等于总输入减去缓存读取量，其中缓存写入按供应商价格单独计算。上游明确报告为 0 的统计记为 0，没有报告的保留缺失或 `null`，不伪造为 0。压缩前后的账单都要对照查看，历史变短与实际费用降低可能发生在不同时间。

## 工作区撤销快照

撤销系统只在有文件写入风险的回合提供保护，避免纯问答回合承担不必要的磁盘扫描开销。回合开始时不预先扫描工作区；仅在回合内第一次真实执行 `shell` 或 `python` 调用前，在内存中生成工作区基线。没有执行代码的回合不产生撤销记录。回合结束（含中途取消或出错失败）时将终态与基线对比，仅把内容、存在性或权限位发生变化的条目写入 `history.db` 的 `workspace_turns` 与 `workspace_files` 表，存储开销只随改动量而非整个工作区大小增长，临时基线本身不落盘。

单次快照设定明确的资源与安全上限：单文件上限 `1 MiB`、可扫描路径上限 `4096`、基线有效文件内容总上限 `64 MiB`、单回合变更总留存上限 `16 MiB`、每会话最多保留 `16` 个有变更的回合。超过任一限制或工作区为 `$HOME` / `/`（防止扫描整棵用户目录或根文件系统）时，系统写入 `workspace_snapshot_unavailable` 事件并放弃本回合快照，将其视为辅助证据而非强阻断，普通模型回合继续完成。扫描始终留在工作区内部，自动排除状态目录、所有 `.git` 路径段、Git 忽略路径（Git 仓库下用禁用全局配置的 `git ls-files` 与 `git check-ignore` 确定）、符号链接、硬链接（`nlink != 1`）与特殊文件；只要基线或终态任一侧被排除，该路径即不纳入记录，以免从大文件变小或从被忽略变为可见的文件被误判为“本回合新建”。

执行还原时，每次读写与复查都通过 `lstat` 逐级检验父目录；在发出人工确认前以及用户确认之后，系统两次将磁盘现状与记录的 `after` 状态比对。只要任一路径的内容、权限或文件类型在回合结束后被外部改动，或如今已落入忽略列表与符号链接之下，整次撤销直接在写入前全部中止，避免静默覆盖用户的后续编辑或留下一半被还原的工作区。校验全部通过后，Praxis 通过同目录临时文件写入与原子重命名还原字节和权限位，并删除本回合新建文件，从不改动历史事件、产物日志或调用 `git reset`/`git checkout`。

G2 变更对比与冲突预览（`crates/praxis-daemon/src/undo.rs`，服务于 `session/diff` 与 `session/peerHistory` 的 `diff` 参数）按 `min(seq)` 排列回合，计算 `from_turn..=to_turn`（可选 `path` 过滤）的净变更：缺少 `workspace_changed` 的回合或快照侧与 `status`（`added`/`deleted`）不符的路径写入 `missing`（同时记录逐文件 `summaries` 并从净变更中剔除，避免把后续保留版本误当成被淘汰区间的起点），前后版本不连续处写入 `gaps`。随后在不改动磁盘的前提下复用撤销同一套 `conflicts` 检查（符号链接、硬链接、大小、忽略规则、状态目录与当前内容比对），返回 `turns`、`complete`、`missing`、`gaps`、`source: "unknown"`、`conflicts`、`can_revert`、`files`（字段为 `kind` 而非 `status`）与 `summaries`。仅当 `complete` 为真、`conflicts` 为空、单回合且未指定 `path`，同时该回合正是最近一个有完整快照的可撤销回合时，`can_revert` 才为真。

## 交付给其他模块的事实

### 会话事件种类

会话历史库持续追加以下事件。`inbox_queued`、`inbox_dismissed`、`inbox_order`、`inbox_pause`、`group_changed`、`unattended_limit` 以及未绑定具体回合的 `question_answered` 使用固定 `turn_id = "inbox"`；折叠与展开使用 `context-fold`；固定与解除固定使用 `context-pin`；用户在回合外设置或清除目标使用 `goal`；自主模式起停使用 `auto`；撤销待决与结算使用 `undo`；空闲时用户直接修改的 Todo 使用 `todo`；用户在回合外切换模式使用 `mode`；用户在回合外设置 sandbox 使用 `sandbox`；notify-only scoped watch 通知使用 `watch`。其中 `LIFECYCLE` 定义的 34 种生命周期事件同时通过 `events/watch` 向看板和远程 Bridge 广播。

用户修改 Todo、切换模式或设置 sandbox 时，会话空闲则直接写 `todo_updated`、`mode_changed` 或 `sandbox_changed`；回合进行中则作为内建 steer 条目进入收件箱，由运行中的回合在下一次模型请求前写入对应事件，并在输入末尾追加当前完整 Todo 列表、模式切换提示或有效 sandbox 说明的 note（不改写历史前缀，用户空闲修改后也会在下一次请求末尾追加同样 note）。`plan` 模式下 sandbox 强制为只读并禁用越权，plan 规则同样作为请求末尾的 note 注入而不放进系统提示。

| kind | 所属分类 | 关键 payload 字段 |
| --- | --- | --- |
| `turn_started` | 生命周期 | `kind`（`message`、`compact`、`refine`、`distill`、`execute`）、`depth`、`unattended`，可选 `origin`、`from`、`from_name` |
| `turn_finished` | 生命周期 | `text` |
| `turn_cancelled` | 生命周期 | `reason` |
| `turn_failed` | 生命周期 | `reason`（失败原因说明） |
| `question_asked` | 生命周期 | `question_id`、`from`、`text` |
| `question_answered` | 生命周期 | `question_id`、`text` |
| `inbox_order` | 生命周期 | `{seq: order_seq}` 排队顺序映射（`inbox/move` 写入） |
| `inbox_pause` | 生命周期 | `paused`（布尔值，`inbox/pause`、`inbox/resume` 写入） |
| `inbox_queued` | 生命周期 | `text`，可选 `images`（图片引用，格式同 `user_message`）、`origin`、`from`、`from_name`、`question_id`、`replaces`、`order_seq`、`paused`、`sender_managed` |
| `inbox_steered` | 生命周期 | `text`、`target_turn`，可选 `images`（图片引用，格式同 `user_message`）、`origin`、`from`、`from_name`、`replaces` |
| `inbox_redirected` | 生命周期 | `text`、`target_turn`，可选 `images`（图片引用，格式同 `user_message`）、`origin`、`from`、`from_name` |
| `inbox_dismissed` | 生命周期 | `source_seq`，可选 `replaced_by`、`origin` |
| `decision_opened` | 生命周期 | `decision_id`、`kind`（`write`、`undo`、`auto`、`question` 或 `escalate`）、`summary`、`paths`、`diff`（`escalate` 时 `paths` 为空、`diff` 为程序正文；`auto` 时 `paths` 为空、`diff` 为目标、预算与可选检查命令），`question` 另带 `questions`（支持 `type="form"` 表单），配置了超时时含 `expires_at`、`on_timeout` |
| `decision_resolved` | 生命周期 | `decision_id`、`accepted`，可选 `answers`、`origin`（超时自动应答时为 `{"channel": "timeout"}`） |
| `agent_spawned` | 生命周期 | `childSessionId`、`name`、`detached` |
| `group_changed` | 生命周期 | `session_id`、`group` |
| `unattended_limit` | 生命周期 | `text`（`"已达无人值守上限"`） |
| `goal_set` | 生命周期 | `text`，用户设置时可选 `check`（模型调用不写检查命令） |
| `goal_done` | 生命周期 | `summary` |
| `goal_cleared` | 生命周期 | 无 |
| `goal_blocked` | 生命周期 | `reason`，可选 `category`（`goal.block` 写入，停止 `/auto` 续跑并保持待用户或目标重置解除） |
| `auto_started` | 生命周期 | `budget`（可选 `turns`、`time_ms`、`cost_usd`、`overnight`、`interval_ms`）与 `started_at`。原地调整时可保留 `last_wake_at`、`base_turns` 和 `base_spent_usd`。分叉时不复制 |
| `auto_stopped` | 生命周期 | `reason`（分叉时不复制） |
| `quota_parked` | 生命周期 | `resume_at`、`reason`、`schedule_id`、`park_count`（限流停放并登记一次性 `quota-park` 定时唤醒） |
| `mode_changed` | 生命周期 | `mode`（`build` 或 `plan`） |
| `sandbox_changed` | 生命周期 | `mode`（`workspace-write`、`read-only` 或 `off`）、`approval`（`auto`、`on-request` 或 `never`），可选 `network`、`gpu`、`writable_roots`；plan 模式强制 `read-only` 与 `approval = never` |
| `process_started` | 生命周期 | `id`（产物编号）、`command`、`started_at`（Unix 毫秒时间戳）；`process.start` 启动后台进程时写入（分叉时不复制） |
| `process_exited` | 生命周期 | `id`、`exitCode`（整数或 `null`）、`ended_at`（Unix 毫秒时间戳），可选 `unknown`（崩溃恢复补写为 `true`）；后台进程退出、被停止或回合结束清理时写入（分叉时不复制） |
| `job_started` | 生命周期 | `id`、`name`、`command`、`cwd`、`pid`、`outputId`、`wake`、`started_at`；`jobs.start` 启动跨回合持久作业时写入（分叉时不复制） |
| `job_exited` | 生命周期 | `id`、`name`、`state`（`succeeded`、`failed`、`stopped` 或 `interrupted`）、`exitCode`、`reason`、`stoppedBy`、`wake`、`wakeStatus`、`ended_at`（分叉时不复制） |
| `session_notice` | 生命周期 | `text`、`level`（`info`/`warn`/`error`），程序通知含 `execution_id`、`created_at`；notify-only scoped watch 通知另含 `from`（`watch:<id>`）、`source_session`、`source_kind`、`source_turn`、`source_cursor`、`source_id` |
| `result_published` | 生命周期 | `id`、`session_id`、`turn_id`、`title`、`text`、`artifacts`、`created_at`，可选结构化 `data`（同步写入 `published_results` 表） |
| `ui_panel` | 生命周期 | `id`、`session_id`、`turn_id`、`key`、`title`、`body`、`actions`、`revision`、`updated_at`（`ui/panels` 按 `id` 聚合最新状态） |
| `agent_report` | 生命周期 | `summary`、`validation`、`blockers`，可选结构化 `data`（`report.submit` 写入，供 `recap`、`search`、`agent/wait` 与自动完成通知摘要使用） |
| `user_message` | 对话内容 | `role`、`content`，可选 `source_seq`、`origin`、`from`、`from_name`、`depth`、`kind`、`question_id`、`images`（`[{sha256, mime, width, height, name?}]`，图片内容在 `<state_dir>/blobs/<sha256>.<扩展名>`，同一内容只存一份） |
| `tool_images` | 对话内容 | `images`（`image.show` 写入，引用格式同 `user_message`） |
| `model_output` | 对话内容 | 模型输出项 JSON 数组 |
| `model_usage` | 对话计量 | `at`（写入时刻的 Unix 毫秒时间戳）、`model`、`purpose`、`input_tokens`、`cached_input_tokens`、`cache_creation_tokens`、`output_tokens`、`cost_usd`、`first_token_ms`。`at` 之前写入的旧记录没有该字段：按时间窗口统计时只计入带 `at` 的事件，全量统计计入所有记录 |
| `execution_started` | 程序执行 | 模型调用为 `execution_id`、`call_id`、`tool`；用户运行的程序（`Execute` 回合）以 `python`、`command` 代替 `call_id` |
| `execution_finished` | 程序执行 | `call_id`、`output`，可选 `execution_id`、`operations`、`duration_ms`、`exit_code`、`timed_out`、`error`、`unknown`（执行前拒绝不含前三项；崩溃恢复沿用 `execution_started` 的字段并加 `unknown`、`output`）。带 `command` 的记录在恢复上下文时变为一条用户侧说明，内容为所运行的程序与结果 |
| `context_fold` | 工作视图 | `through` |
| `message_pinned` | 工作视图 | `source_seq` |
| `message_unpinned` | 工作视图 | `source_seq` |
| `context_compact` | 检查点 | `from_seq`、`to_seq`、`summary`、`tail_start_seq`、`reason`、`auto`、`emergency`、`start_seq`、`estimated_before`、`estimated_after`、`duration_ms` |
| `context_compact_requested` | 工作视图 | 可选 `instructions`（模型调用 `praxis.context.compact()` 的登记，下一次模型请求前由 Core 执行） |
| `compact_started` | 检查点 | `reason`（`threshold`/`model_request`/`context_overflow`/`manual`）、`auto`、`emergency` |
| `compact_failed` | 检查点 | 同 `compact_started` 并带 `start_seq`、可选 `estimated_before`/`estimated_after`、`duration_ms`、`error` |
| `compact_skipped` | 检查点 | 同 `compact_started` 并带 `start_seq`、`estimated_before`、`estimated_after`、`duration_ms`（摘要未变小时写入） |
| `artifact_added` | 产物视图 | `id`、`session_id`、`turn_id`、`name`、`mime`、`size`、`sha256`、`created_at` |
| `ui_table` | 展示 | `id`、`session_id`、`turn_id`、`title`、`columns`、`rows`、`execution_id`、`created_at` |
| `progress_updated` | 展示 | `key`、`label`、`current`、`total`、`execution_id`、`updated_at`（分叉时不复制） |
| `model_retry` | 通知 | `attempt`、`max_attempts`、`delay_ms`、`retry_at`（Unix 毫秒，有延迟时写入）、`error`，可选 `failover`、`http1`（HTTP/2 降级为 HTTP/1.1 时为 `true`）；若已向订阅流输出过部分内容，Daemon 转发时附加 `rollback: true`、`text_bytes` 与 `reasoning_bytes` |
| `todo_updated` | 工作视图 | `items`（每项 `id`、`text`、`status`，`status` 为 `pending`、`in_progress` 或 `done`；每次替换整个列表） |
| `workspace_changed` | 撤销异常 | `turn_id`、`files`（每项 `path`、`status`：`added`、`deleted`、`modified` 或 `mode`，`added`、`removed` 行数，`binary`，`diff` 为带 3 行上下文的统一 diff 或 `null`，`truncated`）；回合结束、工作区快照完成且有文件变化时写入一条，没有变化不写。一条事件的 diff 文本总计最多 256 KB，超出的文件只留行数并置 `truncated`；二进制或非 UTF-8 文件置 `binary` 且无 diff |
| `workspace_snapshot_unavailable` | 撤销异常 | `error` |
| `hook_output` | 钩子 | `event`、`text`；回合结束时钩子的输出，或没有模型读取的钩子输出，只展示给用户 |

### 状态库结构（v38）

`history::connect` 将 `history.db` 经 `migrations/001.sql`–`036.sql` 迁移至 `PRAGMA user_version = 38`，并在连接期幂等补齐运行期扩展列（如 `watches.inject`）。近期迁移 `migrations/012.sql`–`036.sql` 对应的表与列变更如下：

| 版本 | 迁移文件 | 变更 |
| --- | --- | --- |
| 14 | `012.sql` | `notifies` 增加 `automatic`（默认 `0`）；自动完成回调按 holder 去重并发送截断摘要（优先使用 `agent_report` 摘要，保留 `worktree` 后缀） |
| 15 | `013.sql` | 新增 `jobs` 表及 `jobs_session_created` 索引，记录跨回合持久作业状态、日志路径与唤醒状态（`none`/`pending`/`delivered`/`skipped`） |
| 16 | `014.sql` | `artifacts` 扩展 `name`、`mime`、`turn_id`、`sha256`、`created_at` 与 `artifacts_session_turn` 索引；新增 `published_results` 表及 `published_results_session` 索引 |
| 17 | `015.sql` | 新增 `schedule_runs` 表及 `schedule_runs_plan`、`schedule_runs_target` 索引，并在 `events` 上新增 `schedule_delivery`、`schedule_turn` 索引 |
| 18 | `016.sql` | `sessions` 增加 `read_through`（迁移时回填为各会话 `MAX(seq)`；分叉与导入时初始化为新会话 `MAX(seq)`），未读统计排除 `compact-*` 回合 |
| 19 | `017.sql` | 移除 `watches_pair` 唯一索引，`watches` 增加 `source_id`、`prompt`、`last_cursor`、`created_at`、`scoped` 与 `watches_target` 索引；不建 `watch_deliveries` 表，投递去重复用 `events` 中的 `inbox_queued`（`payload.from`）与 `session_notice`（`payload.from` + `payload.source_cursor`） |
| 20 | `018.sql` | 新增热路径局部与复合索引：`events_session_kind_seq`、`events_model_usage`、`jobs_pending_wake`、`watches_scoped`、`watches_holder`、`questions_unresolved`、`sessions_parent`、`sessions_group`、`sessions_project`、`artifacts_id` |
| 21 | `019.sql` | 新增 FTS5 虚拟表 `events_fts`（`tokenize='unicode61 remove_diacritics 2'`）与删除触发器 `events_fts_ad`，迁移时回填历史可检索事件 |
| 22 | `020.sql` | 新增 `handoffs` 表及 `idx_handoffs_session_created` 索引，保存不可变交接快照 |
| 23 | `021.sql` | `sessions` 新增 `backend`（默认 `'native'`）、`backend_profile` 与 `acp_session_id` 列；`history::connect` 另经 `ensure_watches_inject_column` 在运行期按需为 `watches` 幂等补齐 `inject` 列（`INTEGER NOT NULL DEFAULT 0`） |
| 24 | `022.sql` | `sessions` 新增 `archived_at` 列（可空 Unix 秒时间戳），用于会话归档并在默认 `sessions/list` 中隐藏 |
| 25 | `023.sql` | 新增全局多智能体论坛表 `forum_posts` 与 `forum_replies`（含 `parent_reply_id` 级联删除及 `idx_forum_posts_updated`、`idx_forum_posts_category`、`idx_forum_replies_post` 索引） |
| 26 | `024.sql` | 新增 Route A 持久记忆表 `memories`、`memories_fts` 与设置表 |
| 27 | `025.sql` | 新增 `workspace_redo` 表保存可重做工作区状态 |
| 28 | `026.sql` | `sessions` 新增 `bot_instructions` 列（非 `NULL` 标识 Bot 会话） |
| 29 | `027.sql` | `sessions` 新增 `workspace_bot` 列区分工作区 Bot 与全局 Bot |
| 30 | `028.sql` | 新增 `decision_receipt` 唯一索引与 `decision_request` 索引，固化待决定事项的终态回执 |
| 31 | `029.sql` | 新增文件恢复状态表，支持识别和恢复中断的工作区文件还原 |
| 32 | `030.sql` | 新增跨机 Bot 投递密钥与账本表：`delivery_keys`、`delivery_grants`、`delivery_targets`、`delivery_outbox`、`delivery_inbox` |
| 33 | `031.sql` | `schedules` 新增 `purpose`（分离 `'user'` 计划与 `'quota-park'` 系统恢复唤醒）、`version` 与 `claimed_at` |
| 34 | `032.sql` | `delivery_*` 表新增 `target_version` 列，校验跨机目标版本一致性 |
| 35 | `033.sql` | `delivery_grants` / `delivery_targets` / `delivery_outbox` 新增 `scopes`、`parent_grant`、`op` 与 `parent_id`，支持跨机引导、停止、审阅与子授权级联撤销 |
| 36 | `034.sql` | 搜索迁移通过 Rust 回填历史 `execution_started` 的工具名和命令，不索引标准输出 |
| 37 | `035.sql` | `tasks` 记录任务树、创建者、负责人、日期、状态和版本 |
| 38 | `036.sql` | `sessions.manual_name` 区分手动名称与自动昵称，迁移时旧记录暂为 `NULL` |

`crates/praxis-daemon/src/forum.rs` 提供跨会话、跨工作区共享的全局论坛存储层：支持 `open` / `resolved` / `archived` 状态流转、置顶、分类与标签过滤、关键词检索、唯一短前缀 ID 解析及楼层引用回复（`parent_reply_id`），作者类型区分 `user`、`agent` 与 `system`。`crates/praxis-daemon/src/history/recap.rs` 提供只读视图 `recap`（目标、Todo、各关键事件最新一条与最近活动时间）与 `compactions`（按 `seq < before` 取最近 `limit` 条 `context_compact`、`compact_failed`、`compact_skipped` 并按正序返回，`limit` 限 `1..=100`）；`crates/praxis-store/src/store/` 与 `crates/praxis-daemon/src/history.rs` 基于 `events_fts`（`unicode61 remove_diacritics 2` + `tokenize_for_fts`）在 `user_message`（`question`）、`turn_finished`（`answer`）、`agent_report`（`report`）、`turn_failed` 与 `execution_finished` 错误前 512 字符（`error`）上做全文检索，支持多词/短语/`-exclude`/行内过滤、BM25 相关性排序（`relevance`）与时间倒序（`recent`）及命中片段高亮，排除 `compact-*`，且不触发对端完成确认。

### 标识约定

| 标识 | 作用域与语义 |
| --- | --- |
| `session_id` | 会话标识（连同快照、产物、作业、发布结果、回调、通知、问题与待决定事项编号均使用小写连字符 UUID v4） |
| `turn_id` | 回合标识（顺序号 `t1`、`t2`…，或固定/专用回合 `inbox`、`undo`、`context-fold`、`context-pin`、`goal`、`auto`、`mode`、`sandbox`、`watch`、`compact-...`） |
| `seq`、`cursor` | 单会话内已提交事件的递增序号，以及跨全部会话的全局存储顺序号 |
| `at` | 事件写入时间，RFC 3339 本地时间字符串（如 `2026-12-16T20:46:03-05:00`）；迁移前写入的事件为空串。TUI 用它在用户消息和每轮回复的第一个「助手」标题后显示时间 |
| `call_id`、`execution_id` | 模型发出的调用标识与宿主生成的执行顺序标识（如 `e1`） |
| `outputId` | 后续可经 `praxis host output lines` 重新分页读取的产物文件索引 |

直接运行和后台托管共用这些含义。同一份发布日志可以被模型筛选、被终端展开，也可以被下一次会话提炼成脚本。是否值得把脚本长期留下，由用户根据后续工作决定。
