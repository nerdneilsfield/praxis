# Daemon · 让工作独立于窗口

[设计哲学](SPEC.md) · [Core](core.md) · [RPC](rpc.md) · [CLI](cli.md) · [TUI](tui.md)

用户从笔记本发起构建，合上屏幕，再从另一台机器经 SSH 回到开发机。构建属于开发机上的会话。新终端应当能看到刚发生的事，继续提供输入，或明确停止这次工作。

## 当前服务

Daemon 是 Core 的本地常驻宿主。CLI 可以加 `--foreground` 在前台直接运行 Core，TUI 和常规命令则按需启动或连接后台。托管方式只改变了谁持有任务与写锁，模型及工具执行仍由同一套 Core 驱动。

| 层级 | 持有的内容 | 工作结束时 |
| --- | --- | --- |
| 服务 | 本地监听、构建身份、活动会话、组、回调、持久作业与订阅关系 | 释放监听，停止持久作业并有序停止受管 bridge。历史和产物留在状态目录 |
| 会话 | 工作区、`project`、配置快照、事件序列与当前写入权 | 写入权释放，下一次可以恢复 |
| 回合 | 用户任务、取消信号、子会话归属、变更记录和回合内后台进程 | 记录结束状态，回收仍由本回合持有的后台进程（`process.*`）与未脱离子会话；持久作业（`jobs.*`）不受影响 |
| 执行 | 本次程序、宿主回连端点及输出流 | 程序退出，调用结果与 `outputId` 可供后续读取 |

客户端只持有未提交的草稿、界面焦点和订阅已读位置。关掉客户端只释放它的订阅，不会打断 Daemon 内已经受理的任务。

### 受理与交付

本机状态目录下的 `daemon.sock`（权限 `0600`）与 `praxis daemon proxy` 的标准输入输出使用同一套 JSON-RPC 2.0 协议，完整方法、参数、通知格式与业务错误码见 [RPC](rpc.md)。各操作的状态机语义如下：

| 领域 | 语义 |
| --- | --- |
| `turn/start` | 在会话中开启消息、压缩、记忆整理或提炼回合。登记回合后立即返回受理信息，事件与文本增量经订阅送达 |
| `control/apply` | 持会话写入锁执行的无回合操作：切换模型或推理强度、`set_goal`/`clear_goal`、`start_auto`/`stop_auto`、`fold`、`unfold`、`pin`、`unpin`、`reload`、`set_todo`、`set_mode`、`set_permissions`；其中 `set_todo`、`set_mode`、`set_permissions`、`start_auto` 与 `stop_auto` 在回合运行中也受理——`start_auto`/`stop_auto` 直接记录状态（设有时长预算时启动后台计时线程），`set_todo`/`set_mode`/`set_permissions` 在回合尚可接收补充时进入 steer 队列由运行中回合在下次模型请求前写入事件；远程 Bridge 须对受信任项目具备 `control` 权限，模型自身宿主调用一律不能修改 sandbox 权限 |
| `session/subscribe` | 指定会话与最后已读序号 `after`，先注册实时接收再补读已提交事件，衔接点发出 `state`（`caught_up: true`）；`model_retry` 同步附带 `retry_at`（Unix 毫秒）及回滚字节偏移，实时进度快照同步保存 `retry_at` |
| `events/watch` | 按 `project` 订阅会话生命周期事件。参数目录先解析成 `project`（git 仓库取主检出，非 git 目录为其本身），先补读 `after` 之后的事件再发 `state`（`caught_up: true`），后续事件帧附带 `workspace` 与 `project` |
| `decision/answer`、`decision/get` | 回答或查询会话的待决定事项。先到者生效并写入 `decision_resolved`（唯一索引 `decision_receipt` 保证单次回执，`question` 事项连同 `answers`），后到者返回 `already_resolved`；远程 Bridge 禁止携带 `remember = true` 写入会话免审；接受含 `type="form"` 的 `question` 事项时先按字段定义校验 `answers`，失败返回 `invalid` 且保持待决 |
| `turn/cancel` | 指向会话和具体回合。受理后立即返回，最终结果由回合结束事件给出 |
| `inbox/queue` | 会话忙时保存原文排在当前回合之后；空闲时立即开启新回合。带 `replaces` 时先放弃原待交付消息 |
| `inbox/inject` | 会话忙且处于可接收 `steer` 状态（`steerable`、`accepting_steer` 且无待决 `decision`）时内联注入活动回合；否则写入 `Entry.injected` 待注入队列，不立即唤醒新回合 |
| `inbox/steer` | 补充到活动回合的下一次推理之前；若回合收件箱已关闭则保留为 `retained`。带 `replaces` 时替换指定序号 |
| `inbox/redirect` | 取消活动回合，暂停已有排队与未交付的补充，回合结算后按新方向开始新回合 |
| `inbox/dismiss` | 按 `seq` 放弃一条待交付消息；已在交付中的消息返回 `already_resolved` |
| `inbox/pause`、`inbox/resume`、`inbox/move`、`inbox/delivery`、`session/cancelDelivery`、`session/inbox` | 队列暂停/恢复、重排未交付消息顺序、查询或撤回发送方未交付投递，以及跨会话发送方管理自身发出的待交付队列（`list`/`edit`/`move`/`remove`） |
| `session/revert` | 写入 `decision_opened`，等待授权客户端 `decision/answer` 或超时配置，校验并还原工作区文件后返回 `{text}` |
| `session/fork` | 按已提交历史分叉会话，可带 `name`、`btw_turns`、历史边界（`turn_id` + `boundary: before\|after`）与作为分叉第一条消息的 `prompt`；分叉保持顶层会话；`by_model` 为真（模型发起）时才记录供调用方控制的父子关系（`session_forks`，计入 `max_running`），`prompt` 经跨会话投递排队并遵守派生与唤醒深度限制 |
| `session/enqueue` | 在会话活动回合正常结束后排队运行一个 `refine` 或 `distill` 回合 |
| `session/arm_auto` | 模型开启自主模式、用户批准并写入 `auto_started` 后，为活动回合挂上时间预算的截止计时器 |
| `session/rewrite` | 用只读会话副本解析指定模型，供 Web 和 Desktop 的独立 BTW、Grill Me 和提示词优化器使用。输出格式由调用方指令决定，讨论记录由客户端随请求附带。根据上下文设置提供最近消息和目标，工作区模式可检索本会话、查找文件和读取工作区文本。最多 3 轮、共 6 次只读操作，最后一次请求关闭工具。每次模型用量按 `rewrite` 记录，取消操作与旁路问答共用请求编号。 |
| `session/btw`、`session/btwSubscribe`、`session/btwCancel` | 旁路多轮问答：只读打开会话（含运行中回合），不占写锁、不写入问答历史，只写 `purpose: "btw"` 的 `model_usage`。`BtwCancels` 按 `(session_id, request_id)` 隔离（同键重发会取消旧请求，省略 `request_id` 时取消该会话全部）；`session/btwSubscribe` 通过 `CancelOnDrop`（并在 `sink.closed()` 或通知发送失败时）中止断连请求，同时覆盖 `retry_sink` 改发 `Reset` 而不向主历史泄漏 `model_retry` |
| `session/worktreeRemove` | 会话有活动回合/撤销，或工作树下仍有 `starting`/`running` 持久作业（`cwd` 位于该目录内）时拒绝并返回 `busy`；删除 worktree 目录后保留分支，并把该工作树上的全部会话（所有者及分叉）的 `workspace` 指回父工作区，历史继续只读可查，再次发起回合或投递消息返回 `invalid` |
| `schedule/add`、`schedule/update`、`schedule/list`、`schedule/runs`、`schedule/remove` | 将定时任务持久化在状态库 `schedules` 表（`purpose` 区分 `'user'` 个人计划与 `'quota-park'` 系统限流恢复唤醒，`version` 校验更新冲突；`at` 支持正时长、RFC 3339 或本地时间 `YYYY-MM-DD HH:MM:SS` / `YYYY-MM-DDTHH:MM:SS`，`every` 支持正时长，`cron` 按本地时区计算）；后台线程每 **250 ms** 检查一次 `next_at`，到期时以 `from = "schedule:<id>"` 沿用跨会话投递路径排队投递（若目标会话此刻忙碌、`Limit` 或由前台持有则跳过本次，保持原触发时间并在后续周期继续重试；保留唤醒深度与无人值守唤醒计数；会话在 `user_paused` 或达上限时进入 `retained`，不自动解除暂停也不清零计数），消息标注 `origin: {"channel": "schedule:<id>"}`。`at` 任务触发后删除，`every` 与 `cron` 重新计算下一次触发时间；Daemon 停止期间错过的触发只补一次。每次非 `quota-park` 投递与 `schedules` 更新/删除在同一事务内写入 `schedule_runs`，`schedule/runs` 经 `source_seq` 关联实际回合与用量（拒绝远程 `origin`）；`quota-park` 唤醒使用 `depth=0`，不写入 `schedule_runs`，且不受 `user_paused` 保留影响 |
| `relay/manage`、`bot/delivery` | 仅限 Owner（`Principal::Owner`）：`relay/manage` 管理本机 Relay 站点列表、一次性配对邀请（绑定发起连接与确认指纹）及跨站点设备撤销；`bot/delivery` 管理跨主机 Bot 投递公钥、目标授权（`send`/`steer`/`stop`/`create`/`review`）、出站投递与级联撤销（接收端需设置 `PRAXIS_DELIVERY_LISTEN` 开启监听） |
| `session/review` | 按会话校验 `message` 权限。提交非空意见并绑定回合与差异版本，记录发起主体。远端 Bot 委派另需目标授予 `review` |
| `external/list`、`external/read`、`external/import` | 列出、分页阅读或导入外部 Codex / Antigravity 会话（CLI `external open`/`resume` 复用这两个只读与导入接口） |
| `jobs/start`、`jobs/list`、`jobs/get`、`jobs/read`、`jobs/stop` | 管理跨回合持久作业（`jobs` 表，schema v15）；`jobs/start` 拒绝远程 `origin`，仅可在当前活动回合发起，在会话 sandbox 与环境变量过滤下运行；详见下文“持久作业与 Scoped Watch” |
| `artifacts/list`、`artifacts/get`、`artifacts/read` | 按会话或 `turn_id` 查询与分片读取带元数据的命名产物（`artifacts` 表扩展列，schema v16） |
| `session/watch`、`session/unwatch`、`session/watches` | 管理传统 `(holder, target)` 监听与 W2 独立 scoped 监听（`watches` 表；支持运行时自动补列 `inject`）；支持 `source_id`、`prompt`、`inject` 与 `job_exited`、`agent_report`、`result_published` |
| `session/handoff`、`session/handoffRead`、`session/historyAround`、`session/webSearches` | 创建/读取不可变交接快照（`handoffs` 表）、按序号邻域读取历史与查询会话联网检索记录 |
| `session/diff`、`session/worktree`、`session/recap`、`session/compactions`、`session/search`、`session/markRead`、`ui/panels` | 只读查询与已读游标：`session/diff` 计算回合区间净变更与实时磁盘冲突预览（详见 [Core](core.md#工作区撤销快照)）；`session/worktree` 返回分支、未合并提交、脏状态、统计 diff 与占用该目录的持久作业；`session/recap` 与 `session/compactions` 返回摘要视图与压缩记录分页；`session/search` 基于 `events_fts` 只读检索用户可见字段（不确认对端完成）；`session/markRead` 单调推进 `sessions.read_through`（拒绝远程 `origin`）；`ui/panels` 按面板 `id` 返回最新 `ui_panel` 状态 |
| `session/export`、`session/importPreview`、`session/import` | 导出、预览与安全导入可移植会话包（`praxis-session-export` v1），三者均拒绝远程 `origin`；详见下文“可移植会话包” |
| `terminal/create`、`terminal/list`、`terminal/write`、`terminal/resize`、`terminal/close`、`terminal/subscribe` | 管理守护进程托管的交互式 PTY 终端（全组拒绝远程 `origin`）；详见下文“守护进程托管终端” |
| `workspace/list`、`workspace/trust`、`workspace/git`、`workspace/gitStatus`、`workspace/gitAction`、`workspace/diff`、`workspace/complete`、`workspace/fileRead`、`workspace/fileWrite` | 工作区目录查询、信任管理、Git 状态与操作、工作区 diff/补全及受限文件读写 |
| `web/search`、`web/fetch`、`web/scrape`、`web/map`、`web/crawl` | 宿主侧联网检索、抓取、结构化解析、站点 URL 发现与多页爬取代理 |
| `agents/profiles` | 查询用户配置中可用的外部 ACP Agent profile 列表 |
| `daemon/logs` | 读取主日志、`bridge-<name>.log` 或 `daemon.stderr` 的尾部过滤片段（拒绝远程 `origin`） |
| `daemon/status`、`daemon/stop` | `daemon/status` 接受可选 `origin`（远程需 `read`，带 `origin` 时会话、计数与用量只覆盖该来源已放行的项目），返回进程、活动、Bridge、日志统计与用量统计；`daemon/stop` 拒绝远程 `origin`，在有活动工作时返回 `busy` |

除 `praxis exec --foreground`、本机 `daemon status` 与无 Daemon 运行时的本机 `doctor` 外，只读查询也经 Daemon 在 `spawn_blocking` 中通过 SQLite WAL 只读连接（带 `busy_timeout`）直接执行，不等待会话写锁，使本机与经 SSH 远程访问得到一致视图且互不阻塞。协议与业务错误约定见 [RPC](rpc.md#错误)。

### 断开与恢复

同一会话由单一写入者按顺序写事件，多个终端可同时订阅。服务先注册实时订阅再补读 `after` 之后的持久化事件；实时流确保界面连续，持久化事件确保断开后可精确恢复。

假设用户在事件 12 后离线，回来时服务已写到 17。客户端从 12 恢复订阅，即使 17 同时出现在补读与实时通道中，客户端按 `seq` 去重也只显示一次，无需重发原任务。`exec` 在连接断开重连后从 `session/subscribe` 读到 `turn_finished` 即输出答复，读到 `turn_failed` 或 `turn_cancelled` 即报告原因并按 [CLI 退出码](cli.md#退出码) 结束。

若 Daemon 进程本身崩溃或被强杀，重启后在监听 `daemon.sock` 之前先从 SQLite 已提交记录恢复。可能已经改变磁盘的未完结执行会被标记为结果未知；处于 `starting` 或 `running` 状态的持久作业由 `recover_jobs` 标为 `interrupted`（`reason = "进程状态未知"`）并补写 `job_exited`，不自动重跑也不触发唤醒。正常停机时先停止接受新连接与调度循环，再依次执行 `shutdown_jobs`（停止所有仍在运行的持久作业进程组，标为 `stopped`、`stopped_by = "daemon"`、`reason = "daemon shutdown"`、`wake_status = "skipped"`，更新日志产物大小并写入 `job_exited`）、`pty.shutdown_all()` 关闭全部托管终端、`shutdown_sessions`（取消活动回合、等待退出、清理常驻解释器并调用 `close_all_acp` 关闭所有外部 ACP 会话），最后停止受管 bridge 并移除 socket；进程退出前由 `LogShutdownGuard` 调用 `logging::shutdown()` 刷盘关闭后台日志写入。恢复机制不自动重跑副作用命令，由用户或模型根据工作区现状决定下一步。

### 安装更新与读写分离

`daemon start` 启动或复用后台，`daemon run` 在前台运行服务，`daemon proxy` 把标准输入输出与本机 `daemon.sock` 双向转发，`sessions` 命令则通过 Daemon `sessions/list` 合并历史库与实时状态。`daemon status`（以及 TUI `/status`）展示 Daemon 的详细状态：PID、版本与构建匹配；启动时刻、运行时长、累计回合忙碌时间（已结束回合累计加进行中回合已运行时长）与最近活动时刻（最近一次回合开始或结束的实际时间）；本进程与它拥有的子进程（解释器、后台进程、bridge、MCP）各自的常驻内存、虚拟内存与累计 CPU 时间；已加载会话所属的工作区数、受信任项目数、已加载与运行中会话数、处于 `/auto` 的会话数、等待用户决定或提问的会话数、待触发定时任务数与已订阅客户端数；全部会话在 1h、2h、5h、24h、7d、31d 与 all 各时间窗口的请求数、输入 / 缓存读取 / 缓存写入 / 输出 Token 与费用；以及 `bridges` 运行状态（名称、PID、状态与 `bridge-<name>.log` 字节数）与 `logs`（`DaemonLogStats`：日志路径、`file_level`/`stderr_level`/`stdout_level`、`rotation`、`max_files`、归档文件数与总字节数、最新文件与 `daemon_stderr_bytes`，以及各级别累计计数）。忙碌时间不落盘，仅统计本次 Daemon 启动后的回合；费用在某窗口内任一请求缺少价格时为 `null`；`--json` 输出同一结构（本机 Daemon 未运行时为 `null`），远程来源经 `daemon/status` 取得受限视图。此外，`auth/status` 一并返回 `quotas`，暴露 `crates/praxis-provider/src/quota.rs` 在内存中被动缓存的各 provider/account 限流窗口与冷却截止时间（由响应头及冷却事件实时更新，供前端展示）。

构建标识在编译期由源码信息生成，本机升级后若检测到旧 Daemon 空闲且 `build_match` 为 `false`，客户端会自动替换重启后台；跨机器经 SSH 连接时只要源码构建一致即匹配，远程版本不一致则只输出警告而不擅自重启远端服务。存在活动回合或撤销时，普通 `daemon stop` 与 `daemon restart` 返回 `busy`。本机 `--force` 从当前状态目录的 Unix socket 获取对端 UID 与 PID，核对进程身份后发 `SIGTERM`，等待 12 秒仍未停止时再核对进程启动时间并强杀。远程 RPC 保留空闲检查。

同一会话始终由单一写入者提交事件，读取用量、上下文或最后答复则走独立只读连接，不需要等写锁。MCP 连接在 Daemon 内复用共享的 Tokio 运行时，连接与解释器资源严格按所属作用域管理并在结束时回收。

`session/fork` 从已提交历史创建新会话，支持按 `turn_id` 与 `boundary`（`before` 停在该回合 `turn_started` 前一条并把首条 `user_message` 作为 `draft` 返回，`after` 停在该回合结束事件处；未完结回合自动按 `before` 处理）做历史边界分叉，也支持在整段分叉后追加 `btw_turns` 对话。`boundary` 须搭配 `turn_id`，`turn_id` 不能与 `btw_turns` 同用，`before` 不能同时带 `prompt`。分叉保留已取消回合留下的现场并排除尚未结束的回合；不复制 `inbox_*`、`model_usage`、`auto_started`/`auto_stopped`、`process_started`/`process_exited`、`progress_updated` 与 `job_started`/`job_exited`，所以新会话收件箱为空且用量从零开始，Daemon 的时间窗口统计不会重复计算原会话的用量；已经交付进入对话的消息作为 `user_message` 保留在历史中，`message_pinned`/`message_unpinned` 仅保留 `source_seq` 仍在新会话中的记录。`artifacts` 元数据行同步复制（无 `turn_id` 时复制全部，带 `turn_id` 时仅复制被 `artifact_added` 或 `execution_finished` 的 `outputId` 引用的产物），并将新会话 `sessions.read_through` 设为分叉后的 `MAX(seq)`。

### 在运行中交付消息

[Core](core.md#任务进行中改变方向) 定义四种方向意图，Daemon 负责在多终端并发提交时让所有人看到完全一致的状态。未提交的输入草稿留在客户端本地，已提交的消息由 Daemon 持久化。TUI 在回合运行中提交普通消息发出 `inbox/queue`，`/steer` 和 `/redirect` 分别对应 `inbox/steer` 与 `inbox/redirect`。

| 操作 | 目标 | 会话记录 |
| --- | --- | --- |
| `inbox/queue` | 会话 | 保存原文、可选图片引用和排队顺序；开启下一回合时绑定新 `turn_id` |
| `inbox/inject` | 会话（可选当前可接收回合） | 若活动回合满足 `steerable && accepting_steer` 且无待决决定则并入 `steers` 内联注入；否则写入 `Entry.injected` 等待下次任意回合启动时一并带入，不立即开启新回合 |
| `inbox/steer` | 会话与活动回合 | 保存原文、可选图片引用和目标 `turn_id`；交付进模型输入时写入带 `source_seq` 与图片引用的 `user_message` |
| `turn/cancel` | 会话与具体回合 | 发起取消信号，等待回合写出终止事件与现场 |
| `inbox/redirect` | 会话与活动回合 | 记录带可选图片引用的新方向，暂停原有排队与未交付补充，回合结算后开启新回合 |
| `inbox/dismiss` | 待交付消息 `seq` | 写入 `inbox_dismissed`，该消息不再进入交付 |
| 编辑或重新排队 | `queue` / `steer` 带 `replaces` | 同锁下先写 `inbox_dismissed`，再写入新消息（payload 带 `replaces`） |

接收和交付刻意分成两步。Daemon 收到补充消息后立即返回事件 `seq` 作为凭证，确保长命令还在跑时终端和远程渠道也能稳定投递而不被写锁卡死；多条待交付补充按提交顺序在下次组装请求前统一进入输入，由会话写入者决定顺序。

例如，终端 A 启动构建后，终端 B 发来“保留调试符号”并离线。只要回合在结束前检查收件箱并取到这条 `steer`，Core 就继续该回合；B 重连后按 `seq` 补读交付记录就能确认已生效，无需重发。如果终端 C 先取消了任务，未交付的排队消息依然留在收件箱中，用户可继续编辑、撤回或用 `/requeue` 重新排队；如果改向启动了新回合，原队列也会继续暂停，直到用户显式重新安排。

用 `queue` 或 `steer` 携带 `replaces` 修改或重新排队时，服务在同一次锁定写入中先后落盘 `inbox_dismissed` 与新消息，并移除内存队列中的旧项；目标序号不存在、已放弃或已在交付中时拒绝请求并保持零写入。消息一旦被写入者从队列取出准备交付，就在同一把锁下被标为交付中，此后的 `inbox/dismiss` 或 `replaces` 都会得到 `already_resolved`（或已被交付错误），确保“一条消息要么被放弃，要么被交付”，不会两边落空或重复投递。同一回合尚未结算前再次发送 `redirect`，后一次覆盖前一次，前一次记为 `inbox_dismissed`。

### 待决定事项

当 `refine`、`distill`、`session/revert`、`praxis.auto.start`、`escalate` 越权、`praxis.ask_user` 或 `praxis.plan.propose` 需要人工确认时，会话写入者持久化 `decision_opened`（`decision_id` 为小写连字符 UUID，含 `kind`、`summary`、`paths`、`diff`，`question` 另带 `questions`，设定超时时另含 `expires_at` 与 `on_timeout`），订阅该会话的连接和匹配 `events/watch` 都会收到。任何有权限的客户端都可以调用 `decision/answer` 应答，先到者生效并写入 `decision_resolved`（附带回答者的 `origin`），其余客户端收到通知后关闭确认框，后到应答返回 `already_resolved`。发起请求的原终端断开连接不会关闭或拒绝待决定事项。

`praxis.ask_user` 打开 `kind="question"` 的事项，`decision_opened` 带 `questions`，回答经 `decision/answer` 的 `answers` 交回 Python；只有 `accepted` 为真且带 `answers` 才算回答，其余都按拒绝交给程序。问题包含 `type="form"` 时，`decision/answer` 在 `accepted` 为真时先按字段定义校验 `answers`（必填非空 `text`、`number` 类型、`select` 合法选项，允许匹配选项字符串、`value` 或 `label`），校验失败返回 `invalid` 且不消耗待决定事项。

`praxis.plan.propose` 复用 `question` 事项。用户批准后，Daemon 先应用所选会话权限，再写入 `mode_changed` 切到 build。规划时同批排队的后续工具调用会收到重新提交的提示。全部调用与结果配对后，`plan_approved` 单独记录计划原文、用户反馈和执行权限说明，随后再处理排队的用户消息。

直接执行保留对话。压缩执行会总结到本次审批为止的调研，计划原文留在摘要之后，摘要没有节省空间时保留原对话。仅带计划执行无需调用摘要模型，它用 `context_compact`（`reason=plan_fresh`）把回放起点移到获批计划并保留置顶消息。两种方式都保留会话 ID 和原始事件。

无人应答时，事项按 Daemon 启动时加载的用户配置处理：`[decisions.write]`、`[decisions.undo]` 与 `[decisions.auto]` 配置了 `timeout` 则到期按 `on_timeout` 自动写入 `decision_resolved`（`origin` 记为 `{"channel": "timeout"}`，让用户事后能辨识哪些改动未经人工审批；`[decisions.auto]` 默认 `on_timeout = "deny"`）；`[decisions.question]` 只有 `timeout`，默认不超时，到期一律拒绝；`escalate` 越权确认不读取超时配置，也永不因超时自动放行，始终等待人工回答或所属回合取消（取消时记为拒绝）。工作区或项目配置文件无权覆盖这些规则，避免仓库自身内容替用户批准写入或越权。

### 自主模式

`control/apply` 的 `start_auto.interval_ms` 指定两次自动唤醒的最小间隔，单位为毫秒。新任务默认立即续跑，更新时省略表示保留，传 `0` 清除。空闲会话首轮立即启动。Daemon 从 `from = "auto"` 的 `turn_started.started_at` 恢复最近一次唤醒时间，原地更新时保留 `last_wake_at`。提前结束时，调度器只保留一个到期时间。若运行时间已经超过间隔，回合结束时只续一次。等待计入时间预算，停止时撤销待唤醒记录。用户消息、作业回调和独立计划不受此间隔限制。

自主模式由 Daemon 的会话闭环驱动。开启 `auto` 前要求会话存在未完成目标（支持从 `StartAuto` 直接写入目标文本），允许在 `sandbox = off` 下开启；普通模式下，目标没有检查命令时，以最新一次 `goal_set` 之后的 Todo 全部完成为结束条件（开启时若当前目标的 Todo 已全部完成则不再投递回合）。默认不限时长、轮次和费用，也支持 `unlimited` 或将单项置 `0` 解除限制；运行中再次 `StartAuto` 可原地更新预算并保留 `started_at`、`base_turns` 与 `base_spent_usd`（若设置了 `time` 预算，计时线程触发取消前会复核最新 `auto.budget.time_ms`）。每次回合在 `close()` 结算时，Daemon 读取历史中的自主状态，统计自 `auto_started` 以来的回合数，并汇总本会话及其全部派生子会话的 `model_usage` 费用：

1. 若当前回合因限流进入 `quota_park`（等待时长不超过 `24h`、`MAX_CONSECUTIVE_PARKS = 8` 次连续停放上限未满且 Auto 预算尚未耗尽）或被用户 `/redirect`，Daemon 不停止 Auto：`/redirect` 在打断后保留 Auto 并在新方向结束后继续结算，`quota_park` 则在会话记录中写入 `quota_parked` 并创建 `QUOTA_PARK_CREATOR` 一次性 `at` 定时任务在冷却结束时自动唤醒同一会话（`depth=0`、跳过 `user_paused`/`queue_paused` 且不计入 `schedule_runs` / 无人值守计数；若用户后续主动发消息或取消，则清理未触发的 `quota_park` 定时任务）；若回合内模型调用 `praxis.goal.block` 写入了 `goal_blocked`，Auto 在当前回合结束后停止并记原因为 `"blocked: <reason>"`，直到后续收到人类用户消息（`from IS NULL`）或目标事件变更（`goal_set`/`goal_done`/`goal_cleared`）才解除阻塞；其余情况（目标已完成、普通自主模式下当前目标 Todo 全部完成、预算耗尽、被用户取消、回合失败、触发无人值守上限或 Daemon 正在停机）写入 `auto_stopped` 并记录原因。
2. 否则，若当前没有后续用户或排队消息需要立即在同一写者循环内接续且未处于 `user_paused`，Daemon 在满足最小唤醒间隔后以 `origin = {"channel": "auto"}`、`from = "auto"` 通过收件箱向该会话排队投递下一轮推进提示（`"继续推进目标（自主第 k/N 轮，或 k/∞）。目标：..."`）。提示在设置了 `time` 预算时写明截止的本地时间（RFC 3339）与剩余时长，并简短要求模型：持续推进到检查通过或预算用完，等待外部结果时用 `praxis.sleep`（`praxis host sleep`）而不是结束回合，后续动作不超出用户授权、不重复已发消息、把结果与阻塞告知用户；若因暂停或无人值守计数被保留为 `retained`，同样写入 `auto_stopped`。

### 幂等与来源

`turn/start`、`inbox/queue`、`inbox/steer` 与 `inbox/redirect` 支持可选的 `client_msg_id`。Daemon 在状态库的 `client_messages` 表中按可信主体作用域（`Principal::message_scope()`：本机 Owner 为空串、已配对设备为 `owner:<device_id>`、Bridge 为 `{"channel":...,"user":...}`、Agent 为 `agent:<session>`）与 `client_msg_id` 保存首次受理的返回结果；同一作用域的同一 `client_msg_id` 再次到达时直接返回原结果并标记 `duplicate: true`，避免渠道重试投递导致同一任务重复执行，同时也避免不同设备使用同名消息 ID 互相覆盖。未受理成功的请求不保留记录，且 Daemon 启动时会清理上次遗留的未完成占位记录。重复的 `turn/start` 只返回受理结果，订阅进展仍使用 `session/subscribe`。

上述写操作与查询均支持可选 `origin`（`{"channel": ..., "user": ...}`），用于标识飞书等远程渠道来源。`origin` 必须匹配用户配置 `[[remote]]`，其权限模型详见 [Bridge 信任模型](bridge.md#信任模型)。远程来源可访问本机所有受信任且目录仍存在的项目（可经 `workspace/list` 查询）；Daemon 在检查权限前先把目标工作区或会话路径解析为 `project`，再校验它是否受信任；未配置来源、权限不够或所在项目未信任，一律拒绝并返回 `denied`。没有 `origin` 的连接来自本机同用户客户端，权限不受限制；而经由宿主代理给模型程序的内部方法则启用 `deny_unknown_fields`，禁止伪造 `origin`。所有带 `origin` 的操作都会把来源记入对应历史事件（`turn_started`、收件箱事件、`user_message`、`decision_resolved`）。

### 启动与配置

Daemon 启动时读取指定用户配置文件（来自 `--config`、`PRAXIS_CONFIG` 或默认 `$HOME/.config/praxis/config.toml`；`daemon start` 会把调用方指定的 `--config` 传递给后台进程），从中加载 `[[bridge]]`、`[[remote]]`、`[decisions]` 与 `[agents]`。修改 `[[bridge]]` 需要重启 Daemon。`[[remote]]`、`[decisions]` 和 `[agents]` 使用最近一次成功发布的用户配置。Bridge 连接保持渠道绑定，每次请求以及历史回放和实时推送前都重新检查用户授权。撤销 `read` 或移除用户后，Daemon 在下一次发送前终止相关订阅。通过 `agent/spawn` 派生的子会话也会继承父会话创建时记录的显式 `--config` 路径（`config_path`），不会在子会话中意外退回默认配置文件。`daemon start` 拉起后台进程时以追加模式（权限 `0600`）打开 `<state_dir>/daemon.stderr`，保留重启前的崩溃或 panic 现场；主日志由 `logging::shutdown()` 在进程退出前刷新并释放 `FILE_GUARD`。

配置中的每个 `[[bridge]]`（`name`、`command`、`args`）在监听 socket 就绪后拉起，标准输出与标准错误以追加模式（权限 `0600`）写入 `<state_dir>/bridge-<name>.log`；每次重启前若文件达到 `16 MiB`（`MAX_BRIDGE_LOG_BYTES`），自动轮转为单份备份 `bridge-<name>.log.1`。Bridge 异常退出或启动失败时 Daemon 会在 `bridge_states` 记录状态，并在运行期间按 2 秒起、每次翻倍、封顶 60 秒的退避间隔自动拉起（稳定运行满 30 秒后重置退避）；收到 `daemon stop`、`SIGTERM` 或 `SIGINT` 时，Daemon 先取消活动回合、等待其结束并清理持久解释器与外部 ACP 会话，再向所有受管 bridge 发 `SIGTERM`，等待最多 5 秒，仍未退出的强制终止，随后移除自身 socket 并关闭。

### 会话与解释器

普通会话中，Daemon 按 `session_id` 持久化持有 Bash 与 Python 3 子进程，首次调用对应语言时才按需启动。回合结束释放会话写锁，但保留解释器进程及其内存状态与工作目录，因此后续终端接入同一会话时可以直接复用先前定义的函数和变量；空闲解释器不计入活动回合，不影响 `daemon stop`。

模型通过 spawn 或 fork 创建的子代理在连续处理队列时复用各自的解释器，进入空闲状态时回收 Bash 和 Python 进程组。再次唤醒会启动新解释器，保留会话历史、工作区文件和持久作业。用户手动分叉的会话沿用普通会话的规则。常驻解释器与下文跨回合持久作业都经进程生命周期线程（`spawn_daemon_child`）拉起，使 Linux 上的 `PR_SET_PDEATHSIG` 绑定到 Daemon 进程本身而不是会在回合结束时退出的 `drive` 线程。取消或改向中断正在执行的程序时，宿主回收对应的解释器进程组并置 `stateReset`，同时保留另一个未在执行中的空闲解释器。Daemon 进程重启后可以从事件历史完整恢复对话，但进程内存状态随旧守护进程结束，新会话回合从空解释器开始。

### 程序如何调用当前宿主

直接运行（`--foreground`）时由当前进程内的 Core 直接持有会话写入权与宿主回连端点；Daemon 托管模式下则由 Daemon 内的会话持有写入权，并将跨终端补充、改向、子会话控制、跨会话协作与组操作统一纳入单写者协调。

两种模式共用同一套回连通道：解释器继承的宿主通道（`PRAXIS_HOST=fd:99`）加每次调用单独分配的凭据 `PRAXIS_CALL_TOKEN`，调用结束时凭据失效，协议格式见 [Core](core.md#哪些能力仍然需要宿主)。宿主在代理 `agent/*`、`session/*`（跨会话协作）与 `group/*` 请求时自动绑定当前调用方会话与回合标识，`agent.wait`、`agent.events`、`session.events`、`session.ask` 与 `group.wait` 在该回连上流式转发通知；客户端提前断开等待或事件流连接只结束本次观察，不会取消目标子会话或兄弟会话。

`praxis host process start` 启动的后台任务归属所属回合：宿主在独立进程组启动它并返回 `taskId` 与 `outputId`，原命令返回或超时后同回合后续程序仍可读取其输出，回合正常结束、失败或被取消时宿主统一回收进程组，产物日志持续保留可供查询。

### 持久作业与 Scoped Watch

跨回合存活的任务使用 `jobs/*`（`jobs` 表，schema v15）。`job_start_op` 读取会话保存的 `config_path`（缺省回落 Daemon 的 `--config`），按当前 `plan` 模式、`sandbox_changed` 覆盖与保存的 `[sandbox]` 计算有效策略，保留会话保存的 `execution`/`sandbox`/`model` 环境变量引用并刷新 MCP 与模型目录的排除引用，经 `filter_env` 过滤环境变量后在会话 sandbox 与独立进程组内经 `spawn_daemon_child` 启动，日志写入 `<state_dir>/artifacts/<output_id>.log` 并登记到 `artifacts`。拉起前会再次检查 `stopping` 与活动 `turn_id`，避免停机或回合已结束时漏出孤儿作业；随后写入 `job_started` 并由共享监视线程每 100 ms 观测退出状态。

作业自然退出（`succeeded`/`failed`）且 `wake=true` 时，Daemon 先写入 `job_exited`，再由 `deliver_job_wake`（以及调度线程）投递唤醒消息：`from = "job:<id>"`、`origin = {"channel": "job:<id>"}`、`callback = true`、`how = "queue"`，消息正文由 `job_wake_text` 构造，并把本会话上匹配该作业的活跃 self W2 `wake=true` 监听提示词（`matching_w2_job_prompts`）前置到摘要前。内存集合 `wake_in_flight` 与已落盘 `inbox_queued` 查重（`find_inbox_event_by_from`）保证同一作业最多唤醒一次；遇到忙碌、`limit` 或前台占用等瞬时错误时保留 `wake_status = "pending"` 等后续周期重试，遇到 `not_found`/`invalid`/`denied` 等永久错误时置为 `skipped`。手动 `jobs/stop` 或停机清理将 `wake_status` 置为 `skipped`，不触发唤醒。

W2 scoped 监听（`watches` 表 `scoped=1`，经 `migrations/001..036.sql` 演进至 schema v38，并由 `ensure_watches_inject_column` 在运行时补齐 `watches.inject` 列）移除了 `(holder, target)` 唯一索引，允许在同一对会话之间创建多个独立监听，并支持 `source_id`、`prompt`、`inject` 与 `job_exited`、`agent_report`、`result_published`（加上原有的 `turn_finished`、`turn_failed`、`decision_opened`）。Daemon 不再建独立 `watch_deliveries` 表，而是按每个监听的 `last_cursor` 单调推进（`advance_watch_cursor`），并复用已持久化事件做去重：调度线程每 250 ms 扫描 `scoped=1` 监听，不匹配事件直接推进游标；`wake=true` 时按 `from = "watch:<watch_id>:<event_cursor>"` 经 `find_inbox_event_by_from` 去重并排队投递，其中 `holder == target` 且命中本会话 `wake=true` 作业的 `job_exited` 时，若 `state` 为 `succeeded`/`failed` 则与 `deliver_job_wake` 共用 `job:<id>`、`wake_in_flight` 与 `job_wake_text` 避免重复唤醒，若 `state` 为 `stopped` 则抑制唤醒（`once` 且带 `source_id` 的监听直接删除，否则推进 `last_cursor` 继续）；`wake=false, inject=true` 时按同样去重键以 `how = "inject"` 投递，目标忙碌且可接收时内联插入、空闲时写入待注入上下文而不唤醒新回合；`wake=false, inject=false` 时不唤醒也不 steer，而是写入可重放的 `session_notice`（`turn_id = "watch"`、`from = "watch:<watch_id>"`、`source_cursor = <cursor>`），经 `find_watch_notice_event` 去重。

### 守护进程托管终端

`PtyManager`（`crates/praxis-execution/src/pty.rs`）在 Daemon 内维护按 `session_id` 或工作区关联的交互式 PTY 终端，提供以下 6 个本地专用（`reject_remote`）RPC：

- `terminal/create`：校验工作区或未移除 worktree 的会话所属项目已受信任后分配 PTY（全局并发上限 `MAX_TERMINALS = 16`；单次写入上限 `64 KiB`），内部保留 `256 KiB` 环形回滚缓冲（`SCROLLBACK_CAP`）并对读出字节做 `5 ms` 合并发送（`COALESCE_WINDOW`）。
- `terminal/list`、`terminal/write`、`terminal/resize`、`terminal/close`：列举活动/已退出终端（支持按工作区过滤）、写入 Base64 输入、调整行列尺寸与关闭单个终端进程组。
- `terminal/subscribe`：建立流式订阅时先发送一次包含当前回滚快照、`alive` 与 `exit_code` 的 `replay` 帧；若订阅者消费滞后触发广播 `Lagged`，自动重放当前 `snapshot_state` 回滚快照并同步校验存活与退出状态。停机时 `pty.shutdown_all()` 统一终止所有终端进程组。

### 外部 ACP 会话池

`Service.acp_sessions` 缓存按 `session_id` 索引的外部 ACP 会话句柄（`AcpSessionHandle`），`sessions` 表以 `backend`、`backend_profile` 与 `acp_session_id`（schema v23）持久化绑定。可通过 `agents/profiles` 列出用户配置中的可用 profile；创建或按需恢复外部会话时，`enrich_acp_launch_spec` 注入 `PRAXIS_SESSION`、`PRAXIS_STATE_DIR`、`PRAXIS_WORKSPACE`、`PRAXIS_BIN`，并在 `inject_mcp` 为真（默认）且未重名时自动注入 `praxis mcp serve --session <id>` 作为 stdio MCP 服务。运行中客户端或 TUI 可经 `control/apply` 下的 `ControlOp::SetAcpConfig { config_id, value }` 调整对端广告的配置项（并同步落盘 `acp_config_updated`）；Daemon 停机时 `shutdown_sessions` 调用 `close_all_acp` 并发关闭全部外部 ACP 会话句柄。

### 可移植会话包

`crates/praxis-daemon/src/portable.rs` 实现格式为 `praxis-session-export`、`version = 1` 的会话导出、预览与安全导入。导出只读取源会话允许导出的 23 类用户可读事件（剥离 `payload.origin`，保留原始 `seq` 空洞以免破坏折叠与压缩边界；`execution_started` 仅在同回合存在配对 `execution_finished` 时保留；`message_pinned`/`message_unpinned` 仅在目标 `source_seq` 已保留时保留），并可按 `through_turn` 截断（优先取该回合终止事件序号，否则取该回合最大序号）。`include_artifacts` 为真时将历史可达的图片与产物（来自 `artifact_added`、`execution_finished.output.outputId`、`result_published.artifacts[].id`）以 base64 内嵌，缺失项记入列表；导出文件通过目标目录临时文件、`sync_all` 与原子重命名落盘。凭据、配置路径、原权限（计数 `mode_changed`/`sandbox_changed`）、待决决定（`pending_decisions`）、活动作业（`active_jobs`）、待办收件箱（`pending_inbox`）、`watches` 与 `schedules` 一律不导出，统计写入 `excluded`。

预览与导入校验 `format`、`version`（忽略并报告未知顶层字段 `unknown_fields_ignored`），对历史事件中所有图片引用的 `sha256` 校验 64 位小写十六进制格式（即使未内嵌附件也校验），对内嵌图片校验 MIME（`image/png`、`image/jpeg`、`image/gif`、`image/webp`）与解码字节 `sha256`，对含 `sha256` 的内嵌产物同样校验摘要并清洗扩展名（仅保留 `<=16` 位字母数字，否则回退 `bin`）。导入在创建目录后调用 `history::connect`（空状态目录自动运行 `migrations/001..036.sql` 并初始化到 schema v38，含 `events_fts`、`handoffs`、ACP 会话列及运行时 `watches.inject`），分配全新 `session_id`、空 `{}` 快照和全新产物 ID（重写事件中的产物引用与 `session_id`，包括 `result_published.artifacts[]`，缺失产物标 `missing: true`），强制使用 `SessionConfig::default()`、`parent_session = NULL` 与 `read_through = last_seq`，并校验事件 `seq` 严格递增。若数据库事务失败会清理本次写入的产物文件；导入过程从不开启回合、重启作业、回答问题、恢复权限或修改 `target_workspace`。
