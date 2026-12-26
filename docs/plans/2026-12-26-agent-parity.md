# Praxis 原生 Agent 与 ACP 行为对照及验收

## 范围与基线

从一条用户指令开始，沿客户端、RPC、daemon、模型或外部进程、事件存储、回放和父代理通知逐段验收。原生会话由 Praxis 维护模型输入，外部会话由 ACP 服务端维护。相同操作应让用户看到一致的结果，同时保留协议能表达的差异。本文的表格列出设计与验收目标，文末单列实际交付结果。

基线为 Praxis `1f03331`。参考 Paseo `098471e7e` 的 `acp-internal/connection.ts`，按会话过滤通知并保持消息顺序。T3 Code `40c5771b` 的 `provider-acp/src/server/adapter.ts` 区分异常终止，激活会话后等待命令列表，`AcpSessionRuntime.ts` 按能力选择 load 或 resume。Orca `7e38aac2` 的 `acp-compaction-turn.ts`、`acp-conversation-copy.ts` 和 `acp-pending-steers.ts` 分别处理压缩结果、分叉能力和插话差异。专用 Codex RPC、终端输入和通用 ACP 的能力要分开验证。

## 第一组　任务结果与归属

| 场景 | 原生与 ACP 的问题 | 验收条件 |
|---|---|---|
| 模型中断 | 原生 `provider/chat.rs` 只传递 MaxTokens，ACP `daemon.rs` 将非取消结果归入完成 | 原生截断继续，过滤和明确异常有原因。ACP refusal、max_tokens、max_turn_requests 保留部分文本，父代理与队列不会收到成功信号 |
| 并发会话 | ACP 通知和审批使用当前监听者，未比较外部会话 ID | 同一连接交错发送两个会话的文本、同名工具和选项，只更新所属会话。未知会话的权限请求不能代答 |
| 统计 | `model_usage` 用窗口占用代填输入，再跨轮相加 | 仅收到 used=10k、12k 时窗口为 12k，不能产生 22k 输入统计。保留实际 token、缓存与费用 |
| 取消 | ACP 超时、断线和用户取消可能返回相同结果 | 取消不推进队列，连接失效有可见原因，下一轮重连。长任务取消后不留孤儿工具 |
| 普通任务 | 未标阶段的进展可能被当作最终答复 | 明确 commentary、工具结果和 steer 可以继续。普通问答能结束。使用 Goal、Auto、Job 的显式状态判断是否续跑，避免关键词猜测和无界重试 |

## 第二组　压缩与原生命令

用户通过 `/compact [保留要求]`、CLI、`Agent.compact()` 或 `reuse(compact="always")` 发起压缩。原生将说明仅交给当前压缩请求。ACP 在原 Session 上根据最新 `available_commands_update` 判断能力，区分尚未收到、已明确为空、支持但无参数。只向已声明支持的会话单独发送命令。禁止拼入待处理消息或图片。`session.compaction` 声明表示能接收状态，不能据此推断存在手动命令。

- Web 与 TUI 支持参数，更新命令列表后移除失效项，宿主命令保留优先级。通过 `/acp /命令 参数` 显式指定外部命令。保留参数大小写和换行。
- 外部 Agent 可自行压缩，记录其进度和结果。命令返回与明确报告的压缩完成要区分。取消、失败、不支持时不得把压缩后续派的任务发给外部代理。
- `auto` 由各自后端管理。`never` 仅控制 Praxis 的主动阈值压缩，不承诺禁用外部 Agent 自己的压缩。
- 使用模拟服务分别测试空列表、延迟声明、成功、拒绝、压缩后续派。检查外部实际收到的 prompt、会话 ID 与调用次数。

## 第三组　会话与协作

| 场景 | 验收条件 |
|---|---|
| 恢复 | 已有 ID 走 load，只有 resume 能力时走 resume。两者都缺失时给出可操作的错误，不静默创建空会话 |
| 分叉 | 原生模型 fork 和 spawn 在父代理重启后都能通过 agents 找回。普通用户 fork 不计入模型子代理。ACP 按 fork 能力分派，外部返回独立 ID 后再关联本地会话 |
| 复用 | 按原所有权、暂停、并发和归档约束执行，压缩与续派不被其他请求插入。结果按 turn ID 匹配 |
| 插话与调度 | 原生 steer 在模型请求之间交付。外部仅在协议支持时插话，其余使用显式排队。重启、取消及预算耗尽后不得重复执行已完成副作用 |
| 资源 | 重复创建、复用、取消和超时后分别观测进程、文件描述符、线程与 RSS。持久 Job 保持独立，避免以单次峰值判断泄漏 |

## 第四组　流式输出、附件和客户端

- 用 A → 工具 → Plan → B 验证历史顺序。工具中间输出应更新原行，完成后保留一份终态。前台命令应能在结束前观察到部分输出，限制展示大小，不增加模型输入。
- 原生模型二进制输出与 ACP 图片或资源不能静默消失。图片输入按能力发送，拒绝时说明原因。区分文件引用、实际文件内容和仅本机可读的路径。
- ACP 的现代配置优先，旧模型列表作为兼容入口。TUI、Web 与 Desktop 根据会话显示当前模型和可选项，原生模型目录不污染外部会话。
- 自动审批与人工选择分开。保留选择器和原始选项 ID，在两种允许项同时存在时优先单次自动允许，避免改变外部会话未来的授权策略。Plan 继续沿用现有约束。
- 文件系统、终端、音频、远端 MCP 按实际实现声明，不能因为本机能执行命令就向外部 Agent 声明宿主提供对应的 RPC。

## 验证边界

使用隔离 daemon 和本地模型、ACP fixture，先构建调试二进制，再运行 Rust、Python、Web 回归和静态检查。Web 复用 `127.0.0.1:39100`，在隔离浏览器中拦截写入和订阅，候选静态资源与当前部署版本分开记录。真实供应商、长时稳定性与跨设备表现单列。测试不操作公司环境或重启用户服务。

## 实施记录

### 已接入的路径

| 入口与位置 | 当前行为 | 查验方式 |
|---|---|---|
| `src/provider/chat.rs` | 保留原有 MaxTokens 续写，显式过滤或已识别的异常停止返回错误。二进制内容提供描述 | Provider 单测、Responses 和重连测试 |
| `src/daemon.rs` 的 `drive_acp_turn` 与 `drive_acp_prompt` | 把压缩与普通任务拆成独立 prompt。仅正常结束进入成功分支。失败保留已记录的片段，未结束的工具得到终态。窗口用量和计费输入分开 | `tests/rpc.rs` 的 `rpc_acp_root_session_lifecycle_permissions_control_cancel_and_reconnect` |
| `src/acp_client.rs` | 按外部 ID 筛选通知和授权，缓存命令与旧模型选项，声明可接收压缩事件，按能力发送图片。自动允许优先单次，人工选项按外部 ID 回传 | `tests/fixtures/acp_echo.py` 发送另一会话的文本、空命令和权限请求。检查原会话仍能压缩 |
| `/compact` 与父代理 `agent/reuse` | 原生说明通过 `TurnOp::Compact` 传至摘要模型。ACP 等待会话声明命令，最长 2 秒。无参数能力时拒绝附带说明。外部先处理压缩，再处理续派 | `rpc_acp_child_agent_spawn_and_queue_communication` 验证失败、成功、随后正文共三次新请求，回显编号从第二次到第五次 |
| `src/history/fork.rs` 与 `src/rpc/handlers.rs` | 当前进度的 ACP 用户分叉绑定独立远端 ID，外部拒绝时不创建本地副本。恢复先选 load，再选 resume。原生 `children_of` 同时查询模型 fork 和 spawn | `tests/agents.rs`、协议 fixture 与 RPC 负例 |
| `src/daemon.rs` 的 `reap_owned` | 只跟踪非 detached 的原始子回合，以弱引用取消，避免按会话 ID 误停后续回合。父回合结束移除对应记录 | `tests/agents.rs` 中父子生命周期、复用和 detached 回归 |
| `src/runtime.rs`、TUI、Web | 普通前台工具提供最多 4096 字节的累计预览，每秒最多写入一次，完成后仍使用原结果。ACP 按工具和 Plan 分段写入，结束事件的汇总不重复展示 | `progress_is_cumulative_and_skips_unchanged_or_partial_text`、TUI 单测与 Web 检查 |
| `tests/context.rs`、`tests/turn_smoke.rs` | 摘要提示要求继续保留有效目标和未解除的限制。两次压缩和恢复后检查 Goal、Todo 和用户约束 | 断言模拟模型实际收到的请求，不用事件数代替内容检查 |

### 如何复验

在 macOS 仓库根目录依次执行下列命令。Rust 测试使用隔离的状态目录、模拟模型和 ACP 进程。

```bash
scripts/cargo-slot-macos.sh build --offline --bin praxis
scripts/cargo-slot-macos.sh test --offline --no-fail-fast -- --test-threads=4
scripts/cargo-slot-macos.sh fmt --all -- --check
scripts/cargo-slot-macos.sh clippy --offline --lib --tests
python3 -m unittest discover -s tests/python -p test_praxis.py
(cd web && bun scripts/gen-types.ts && bun run typecheck && bun test && bun run build)
git diff --check
```

Web 在现有 `http://127.0.0.1:39100` 上使用隔离 Chromium 页面。先检查服务器返回 200 和 Praxis 页面，再替换为候选 Composer 资源并拦截 RPC 与 WebSocket。1280 和 390 像素宽下输入 `/insp` 出现外部命令提示，`/inspectTest FooBar` 保持大小写，`/acp /help test` 发出 `/help test`，`/compact Keep API IDs` 发出带 `instructions` 的压缩操作。该验证只覆盖候选组件构造请求的过程，不代表运行中的服务已升级。

### 能力边界与后续验收

1. 只有 `/compact` 命令，没有压缩事件的外部实现，正常返回时只能确认命令执行结束。无法据此证明远端 token 减少。有状态事件时，失败、取消、未完成均阻止续派。显式 `/acp` 透传走普通消息通道，不提供组合续派保证。
2. ACP 分叉限空闲会话当前进度，不支持指定历史边界、合并 BTW 或模型自我分叉。需用真实适配器核实跨进程 fork 是否可用。受外部协议能力限制的 steer 仍走原有排队逻辑。
3. 二进制、图片和音频输出可见类型或资源引用，尚未实现统一的媒体附件存储和原图回放。未新增通用文件系统、终端或 URL MCP 宿主协议。
4. 前台输出达到上限后不再更新预览。长时间高频日志仍用 Job。没有修改未标阶段的纯文本结束规则。普通问答、明确完成与需要继续的任务要结合独立工作流验证。
5. 本次没有真实供应商压缩率、满并发长期资源曲线、连续 8 小时无人值守或独立 Desktop 真机数据。后续按同一任务链采样启动、预热、12 路活动、全部空闲、复用后的 FD、RSS、线程与子进程，记录每次停止原因和残留作业。

### 本轮结果

2026-12-26 在 macOS 上两次全量 Rust 回归均为 943 通过、0 失败、1 忽略。另加的 `fork_and_resume_without_load_use_external_child_id` 单独运行通过，确认仅支持 resume 的模拟服务收到了 fork 后的新 ID。Python 44 通过，Web 57 通过。Rust 格式、Clippy、Web 类型检查、候选生产构建和差异空白检查通过。调试构建时 macOS 链接器报告 `__eh_frame` 超过 16 MB 的 compact unwind 提示，未阻止构建或测试。服务端没有部署变更。

## 第二轮对抗审阅（2026-12-26）

本节更新第一轮记录。基线为 `fc1b540` 加第一轮未提交的改动。12 个独立专项覆盖原生工具、ACP 握手、普通回合、Provider、Web 命令、Web 回放、TUI、子回合归属、Auto、压缩与队列、分叉与权限、Job 与 Watch。四个专项由原审阅者继续修复，共享路径由主代理集成。

### 源码对照与选择

| 对照位置 | 本轮采用的行为 | 适用范围 |
|---|---|---|
| Paseo `acp-internal/connection.ts`，T3 Code `provider-acp/src/server/adapter.ts` | 按外部会话 ID 处理命令和配置，按压缩 ID 跟踪状态 | 新建和分叉返回 ID 前只暂存状态通知。收到 ID 后只重放匹配项 |
| Orca `acp-compaction-turn.ts`、`acp-turn-failure-evidence.ts`，OpenCode `4617210` 的 `packages/cli/src/acp/{catalog,turn}.ts` | 单独判断命令结束、压缩状态和异常停止。OpenCode 将 compact 映射到专用会话操作 | 从当前声明判断命令和参数。没有事件时不声称上下文已经缩小 |
| jcode `jcode-provider-openai/src/stream.rs`，Codex `core/src/session/turn.rs` | 以末条助手消息阶段判断是否需要继续 | 保留现有连续空答上限，不猜测无阶段文本的意图 |
| Codex `core/src/codex_thread.rs`，Paseo `providers/opencode-agent.ts` | 用具体回合对象跟踪取消归属 | 父回合只管理自己派发且未 detached 的子回合 |
| Paseo `terminal/terminal.ts`，Codex `utils/string/src/truncate.rs` | 显示最新日志并在字符边界截断 | 直接定位现有日志文件尾部，模型仍读正式工具结果 |

### 失效场景与验收

| 触发步骤 | 修改与预期结果 | 验证入口 |
|---|---|---|
| 原生响应包含普通文本，最后一条为 `commentary` | `agent.rs` 继续请求，后续工具调用、结果回传和最终回答都能执行 | `trailing_commentary_keeps_the_tool_loop_open` |
| Responses 返回 `interrupted` 并带工具，或在部分正文后拒绝 | `provider/chat.rs` 保留异常停止语义，阻止异常响应中的工具执行和虚假完成 | `tests/responses.rs` 的 SSE 回归 |
| 父回合结束时子会话已经复用，或父回合在子任务初始化期间结束 | `daemon.rs` 的 `Turn.children` 用同一把锁登记和关闭。过期父回合不能新建绑定任务，原回合清理不会取消复用任务。空闲会话通过 RPC 独立启动时显式传 `detach=true` | `parent_end_spares_a_reused_child_turn`、`rpc_acp_child_agent_spawn_and_queue_communication` |
| `goal.done()` 或 `goal.block()` 已写入，Auto 收尾前退出 | 空闲恢复时补写 `auto_stopped`，用户 Todo 以最新 `goal_set` 为边界 | `restart_closes_auto_when_goal_event_preceded_crash`、`todo_items_ignore_todos_before_latest_goal` |
| Job 已退出，Watch 事件写入失败 | `history::settle_job` 将终态和 `job_exited` 放入同一 SQLite 事务。提交后广播。自然退出写入失败时保留进程记录供 watcher 再次结算 | `job_exit_and_watch_event_commit_together` 用触发器拒绝事件，检查回滚和再次结算 |
| 外部 `/compact` 已发 `in_progress`，先返回 `end_turn`，100 ms 后才发终态 | `acp_client.rs` 在原连接等待已开始的压缩，最长 30 秒。失败、未完成和本地取消均阻止组合续派。超时或等待中取消会丢弃连接 | `tests/fixtures/acp_echo.py` 与 `tests/rpc.rs` 验证迟到的失败、成功和下一次实际 prompt 序号 |
| `reuse(compact="always")` 已入库，在正文交付前压缩失败或进程退出 | 正文入库即带 `paused=true`。只有当前调用持有压缩前提。成功后 `user_message.source_seq` 消费该记录，恢复队列过滤未消费的保留项 | 子代理 RPC 测试检查失败后的 SQLite 标记。未在该窗口强杀正式服务 |
| ACP 新建前收到其他会话命令，或恢复时收到命令撤销 | `acp_client.rs` 绑定 ID 后重放匹配的初始状态，空列表清空命令。模型和推理强度优先匹配配置分类 | `restore_and_fork_use_advertised_methods_and_external_ids`、`acp_model_and_effort_prefer_categories_over_conflicting_ids` |
| Plan 会话 fork 返回 Build，或远端拒绝切换 | 先排除已绑定 ID，按已知选项同步权限和模式，再绑定本地会话。切换失败关闭连接，不缓存失败分叉。缺少可映射选项时仍无法证明远端执行策略 | `acp_fork_applies_plan_before_binding` 覆盖接受及拒绝 |
| 未主动取消却收到远端 `cancelled`，或工具缺少终态 | 自发取消记录失败并走父代理失败通知。本地取消保持取消语义。缺终态的工具保留最后输出并标记结果未知，普通 `end_turn` 仍可结束回合 | `rpc_acp_root_session_lifecycle_permissions_control_cancel_and_reconnect` |
| 工具日志超过 4096 字节或 UTF-8 字符跨次写入 | `runtime.rs` 每秒最多写入一次变化后的滚动尾部，取结果上限和 4096 的较小值。长时间高频输出仍会增加历史事件 | `progress_is_cumulative_and_skips_unchanged_or_partial_text` |
| 两个 TUI 工具交叉结束，或相同文字出现在计划两侧 | `tui/state.rs` 按执行 ID 保留活动工具，视图显示最近仍运行的一项。按事件去重，保留合法重复分段 | `acp_interleaved_progress_survives_either_finish_order`、`acp_replay_keeps_equal_segments_but_skips_duplicate_events_and_summary` |
| Web 重连重放旧终态、分页重开失败会话 | `rpc/sync.ts` 先核对回合再清理增量。`history::read_page` 为 ACP 时间线返回正文分段、计划和压缩状态，缺分段时 Web 显示完成汇总 | `sync.test.ts`、`Timeline.test.ts`、ACP 根会话 RPC 分页断言 |
| 忙时压缩、带附件压缩或宿主别名与补全冲突 | Web 阻止误排队并保留草稿，宿主别名优先。显式透传保留命令尾部参数 | `Composer.test.ts`、39100 浏览器检查 |

### 本机真实适配器探测

在独立临时 HOME、空工作区和无凭据环境下，使用本机已安装程序和已有 npm 缓存，通过 stdio 发送 `initialize` 和 `session/new`。收到新会话后最多再观察 2 秒。跨进程检查在相同临时目录中逐次启动新进程，请求 fork、load、resume。未发送 `session/prompt`，未使用用户的实际会话。这组探测直接检查适配器，Praxis 端的收发另由模拟协议回归覆盖。

| 适配器 | 握手声明 | 新建与命令 | 跨进程空会话 |
|---|---|---|---|
| OpenCode 2.6.4 | load、resume、fork、图片 | 成功，8 条，compact 无输入声明 | fork 返回 `-32602`，原会话 load 和 resume 均成功 |
| Claude Agent ACP 0.119.2 | load、resume、fork、图片 | 成功，36 条，compact 接受输入 | fork、原会话 load 和 resume 均返回 `-32002` |
| Pi ACP 0.0.36 | load、图片，未声明 fork 和 resume | `-32000` | 未测 |
| Kimi 2.10.1 | load、resume、fork、图片 | `-32000` | 未测 |
| MiniMax Code 0.8.9 | load、resume、fork、图片 | `-32000` | 未测 |
| Codex ACP 本地缓存 | 初始化返回 `1001` | 未测 | 未测 |

空会话可能没有持久记录。以上错误码只描述当前环境下的观察，无法证明已认证且有历史的会话也会失败。后续需要对有历史会话分别记录原 ID、独立子 ID、实际压缩终态和继续对话的可见内容。避免对可能已经创建副本的 fork 盲目重试。

### Web 复验和剩余工作

仅复用 `http://127.0.0.1:39100`。隔离 Chromium 在 1280 和 390 像素宽下对根页面执行 GET，均返回 200。浏览器请求拦截加载候选组件，阻断真实 RPC 和 WebSocket。两种宽度均验证命令撤销和恢复、忙时压缩保留草稿且不入队、参数大小写、显式透传、压缩说明，以及压缩失败、部分正文和失败原因的模拟回放。工作目录中的 `.claude/round2/ui.mjs` 与 `ui.cjs` 仅用于本机复验。未替换运行中服务的静态资源。

下一阶段仍需验证无阶段纯文本的提前停止、真实适配器异步压缩与取消、运行中 steer、只提供永久允许选项时的策略、文件与终端服务、URL MCP 注入、多媒体归档、跨设备回放、满并发资源曲线和 8 小时 Overnight。12 路审阅仅证明本轮能并行分派，未测量候选 daemon 的持续资源使用。

### 第二轮回归结果

首次全量 Rust 测试有 1 项 TUI 撤回草稿检查失败，单独复跑通过。测试改为等待同一终端画面同时出现空闲状态和撤回的草稿，保留消息顺序、正文和未发送断言。最终 `scripts/cargo-slot-macos.sh test --offline --no-fail-fast -- --test-threads=4` 共 953 通过、0 失败、1 忽略。忽略项为手动导出图表示例。调试构建、格式、Clippy 和 `git diff --check` 均通过。macOS 链接器仍提示 compact unwind 大小超限。

Python 测试夹具在取消时未关闭连接，已在 `finally` 中释放并等待任务退出。启用 tracemalloc 和资源警告复验，44 项通过。Web 类型检查、62 项测试和候选生产构建通过。Vite 仍提示部分资源超过 500 kB。结果保存在本机 `.claude/round2/`，没有部署或重启正式服务。

## 第三轮实施和验收（2026-12-26）

### 普通任务与工具恢复

原生回合最后只有纯文本时，`src/agent.rs` 检查本轮工具执行期间写入的未完 Todo。更新后若用户已改口、目标或模式已变化，就丢弃旧证据。满足条件只追加一次完成检查，允许模型说明阻塞或结束。`unfinished_tool_todos_prompt_once_and_do_not_follow_the_next_question` 覆盖追加检查与下一轮问答隔离。没有显式 Todo 时仍可能提前结束，后台 Job 或 detached 子代理存在本身不能证明用户要等待。

`src/history.rs` 在恢复中断回合时标记 `interrupted_by_restart`。在下一次成功收尾前，原生 Shell 和 Python 遇到同一调用 ID，若命令和执行选项一致就返回已落库结果。仅有启动记录时报告结果未知，参数冲突时拒绝重执行。第一版按最近成功回合划界，误伤正常运行期间复用 ID 的不同响应。现仅查询确认经历重启中断的回合，原有多 Agent 回归无需修改。新 ID、外部网络副作用、ACP 工具仍需按实际结果核对。

Python 宿主事件流原本在单行超过 64 KiB 时丢失读取能力。本轮 12 个会话中有 7 个复现，读取上限调至 16 MiB 后全部可读。`tests/python/test_praxis.py` 用 80,000 字符的历史事件回归。

### ACP 与客户端

| 路径 | 实现与限制 |
|---|---|
| Web、TUI 插话 | ACP 忙时明确排队，保留大小写。独立的取消改派操作仍需用户选择。没有通用协议依据时不并发发送第二个 Prompt。专用外部实时插话待逐个验证。 |
| `src/acp_fs.rs` | 完全访问按系统路径读写，支持工作区外路径与链接。低权限和自动模式允许工作区内写入，Plan 和只读模式禁止写入。相对路径从工作区解析。已删除单文件 8 MiB 上限。 |
| `src/acp_terminal.rs` | 完全访问且有效权限允许时提供创建、输出、等待、终止与释放。相对目录从工作区解析。无额外终端数量限制。输出按请求指定的字节数保留，未指定时不截断。终端继承启动环境，请求中的变量覆盖同名值。取消和回合结束清理。 |
| `src/acp_mcp.rs` | 开启注入且外部支持 HTTP 时发送启用的字面 HTTP(S) 地址。排除带请求头、用户信息、查询、片段、环境变量的配置和保留名。路径内也可能包含敏感值，配置时应使用无密钥端点。 |
| 多媒体 | `src/media.rs` 和 `src/daemon.rs` 将原生支持的内联媒体、ACP 消息图片、音频和嵌入二进制保存为 artifact。历史只带引用。Web 通过当前会话读取图片与音频，保留文字描述。外部链接、工具内复杂资源、所有供应商格式和真机音频播放仍未完整覆盖。 |
| 重连 | `web/src/rpc/client.ts` 将订阅和取消绑定到原 WebSocket，覆盖旧连接迟到事件和订阅 ID 复用。仅用已有 39100 根页面，拦截控制请求、RPC 和 WebSocket，替换为候选组件。1280 和 390 像素下检查动态命令、忙时压缩、`/steer KeepCase` 入队、历史与归档 PNG 解码。Desktop 已做类型检查和单测，仍缺真实桌面窗口、手机和物理弱网切换。 |

真实适配器隔离探测使用 Kilo 7.8.40 的导入命令构造两条历史，五个独立进程完成父 load、resume、fork、子与父 load。分叉 ID 独立，两边均能回放。resume 只返回命令。Kimi 要求认证。探测未使用个人登录态，未执行收费推理。带认证的压缩仍需在允许的测试账号与预算内执行，验收时核对压缩前后上下文、约束回忆、重连后新旧 ID 及父子独立续写。

### 长时间与并发

`scripts/agent-stress.py 12` 用本机隔离 daemon 与模拟 ACP，预热再复用 12 批，每批 12 路同时活动，包括正常、拒绝、取消、失败和强制压缩。集成构建首末空闲均为 93 个文件描述符、28 线程、12 个常驻适配器进程。daemon RSS 从 84,443,136 到 85,753,856 字节。关闭后 12 个进程全部退出。仅覆盖这组 ACP 负载，仍需原生 Fork、解释器超时与跨小时混合压力测试。

`tests/rpc.rs::overnight_wall_clock` 单独运行，模拟模型驱动真实 Shell、隔离 daemon 和 SQLite。每批写一次编号，在半程强制结束隔离 daemon 后重启，检查时限停止、批次数及重复写入。14 秒缩时测试通过。八小时作业已启动，尚待退出结果。本轮测试在集成修改之前启动，重启会读取当时磁盘上的调试二进制，不能据此推断单一版本连续八小时通过。真实模型、多重压缩、Job 等待和最终报告仍需综合验收。

```sh
scripts/cargo-slot-macos.sh build --offline --bin praxis
python3 scripts/agent-stress.py 12
scripts/cargo-slot-macos.sh test --offline --test rpc overnight_wall_clock -- --ignored --nocapture
```

### 复用成本与质量

`scripts/agent-reuse.py` 读取明确指定的子代理回合，按实际使用事件求和。取 12 个会话首次审阅与本轮复用执行的回合，排除中间追加任务。两组任务难度和工作量不同。

| 计量项 | 首次审阅 | 本轮复用 |
|---|---:|---:|
| 请求数 | 287 | 392 |
| 输入 Token | 6,091,417 | 16,325,156 |
| 缓存输入 | 5,590,272 | 15,650,048 |
| 未缓存输入 | 501,145 | 675,108 |
| 首请求输入合计 | 144,531 | 377,737 |
| 首请求缓存合计 | 119,424 | 241,024 |
| 输出 Token | 97,653 | 111,268 |
| 事件记录费用（美元） | 11.4816 | 20.8529 |
| 各回合首 Token 延迟中位数的中位数（毫秒） | 645 | 652 |

首请求未缓存输入从 25,107 增至 136,713。总缓存占比更高不能证明节省了费用。下一步对同一基线和同一任务做新建与复用配对，用相同模型、工具、预算，先以独立测试通过和未引入回归判定质量，再比较每个通过任务费用与耗时。未启动额外付费对照。

### 集成结果

Rust 962 通过，2 忽略（手动导出和八小时作业）。Python 44 通过。Web 68 通过，1 跳过。Desktop 30 通过。Rust 调试构建、fmt、Clippy、Web 与 Desktop 类型检查、Web 隔离生产构建均通过。本地日志位于 `.claude/round3/`，包括 `final`、`clippy`、`browser2`、`integrated`、`usage.json` 与 `overnight.log`。

## 提交后追加验收（2026-12-26）

第三轮基线由 `50e8df1`、`7d2d210`、`05db6e0`、`8dd2bd5` 组成。以下结果来自后续候选代码，日志在 `.claude/round4/`。

### 普通任务与工具恢复

父回合执行工具后，如果模型只返回无阶段标记的正文，而且仍有本回合绑定、尚未取消的子回合，Praxis 会提醒模型一次，要求收回必要结果。模型仍可以明确报告阻塞或结束。检查沿用原来绑定的子回合弱引用，排除独立运行的子代理和后续复用回合。显式 `final_answer` 和截断续写跳过检查。首次全量测试发现等待子任务超时后也会多请求一次，现已排除最近一批工具超时的情况，保留 `tests/reconnect.rs` 原有截止时间断言。

`tests/agents.rs` 分别覆盖无标记正文、显式结束、独立子代理和子会话复用。没有 Todo、绑定子任务或阶段标记的正文仍有歧义。没有按自然语言关键词强制续跑。

前台恢复可能只有 `execution_finished.unknown`，缺少 daemon 的中断标记。`History::replay_tool_call` 现在也识别这种未知结果。在成功回合关闭恢复窗口之前，同一调用 ID 即使再次重启也不会重新执行。没有启动记录的调用允许执行。更换 ID 的外部副作用仍需要业务幂等键或实际状态查询。

### ACP 服务和真实适配器

`rpc_acp_root_session_lifecycle_permissions_control_cancel_and_reconnect` 由外部夹具反向调用客户端服务，检查跨会话拒绝、UTF-8 按行读取、写入、终端截断输出、退出码 7、释放后查询失败。原连接切到 Plan 后可以继续读取，写入及启动终端均被拒绝。

Kilo 7.8.40 在独立 HOME 导入两条合成消息，用合成用量触发自动压缩。检查本机模拟模型收到的四份请求，首份包含两条原文，第二份保留摘要并移除原文，第三份在冷恢复后保留摘要与上一轮结果，第四份来自独立 Fork。再次加载父会话未出现子任务。首条任务在回放中重复出现，但模型输入只有一份。六条命令中没有 `/compact`，也未收到独立压缩状态。证据见 `adapter/verified.log` 和 `adapter/result.md`。本次只验证适配器协议与上下文传递，认证、手动压缩、真实推理和摘要质量仍待验证。

### 混合压力与持续运行

运行 `python3 scripts/agent-stress.py 100 --mixed`。每批同时启动 6 个原生代理与 6 个模拟 ACP 代理，原生代理使用本机模拟模型和真实 Shell、Python。常规配置在第 51 批触发 `max_unattended_wakes`，脚本按计划批次数设置临时上限，正式默认值仍为 50。

两次 100 批复用均通过，每次含预热共 1,212 个回合。每个复用批次各取消一个原生回合与一个 ACP 回合，还核对拒绝、压缩成功与失败、输出、唯一终态和进程退出。以下是第二次运行的空闲采样，见 `fds` 和对应的 `*.fds` 文件。

| 批次 | FD | 线程 | 子进程 | daemon RSS 字节 |
|---|---:|---:|---:|---:|
| 1 | 73 | 31 | 6 | 99,188,736 |
| 50 | 77 | 31 | 6 | 142,917,632 |
| 100 | 77 | 31 | 6 | 150,110,208 |

空闲两秒后相对首批增加的 4 个描述符均指向 `history.db`。管道、套接字和 KQUEUE 数量未变。每批原生工具进程退出，关闭隔离 daemon 后 6 个 ACP 进程退出。RSS 仍有增长，需要更长观测。

两小时任务使用固定的测试脚本、夹具和候选二进制，参数为 `240 --mixed --interval 30`，记录 `db_bytes`、RSS、FD、线程及进程，见 `mixed-2h.log`。原八小时任务单独运行，见 `.claude/round3/overnight.log`。两项均须检查最终退出状态，原八小时测试重启时会从当前构建路径取 daemon。

### 客户端与费用

复用 `http://127.0.0.1:39100`，两个视口（1280px 和 390px）均确认现有服务返回 Praxis 页面。隔离浏览器使用候选组件，拦截 RPC、认证、下载及 WebSocket。验证动态命令、忙时排队、压缩参数与失败回放、图片解码、二进制下载字节，以及模拟断线后旧订阅的取消不会影响同 ID 新订阅。详见 `reconnect`。仍需真机、真实弱网和生产令牌签发验收。

`python3 scripts/agent-reuse.py --dry-run` 生成合成配对输入和结果。将示例中的 `example` 对象保存为独立文件后可用 `--input pairs.json` 复算。新建与复用须匹配任务、基线、模型、推理强度、可用工具、权限和预算。`tools` 记录实际调用次数，`toolset` 记录可用工具。按独立测试与回归结论统计通过率，失败尝试也计入每个通过任务的总成本。双通过任务另算费用、耗时与 Token 差值。缓存占比取缓存输入总量除以输入总量。未启动付费配对实验。

### 追加回归结果

修复等待超时后重新运行 Rust 全量测试，962 通过、0 失败、2 忽略。Python 47 通过。Web 71 通过、1 跳过。Desktop 30 通过。合计 1,110 通过。Clippy、变更文件格式检查、Web 与 Desktop 类型检查、Git 空白检查均通过。Rust 链接器仍提示 `__eh_frame` 超过 16 MiB。长测单独计数。
