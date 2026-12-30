# Bridge · 从别处接手工作

[设计哲学](SPEC.md) · [Daemon](daemon.md) · [RPC](rpc.md) · [TUI](tui.md)

用户离开电脑后，仍想在手机上看到构建做完了没有、补一句要求、批准一次写入。飞书、Telegram、Slack 或网页都可以作为这样的渠道。Praxis 不为每个渠道在核心内实现一套集成，而是让 Daemon 提供渠道无关的 JSON-RPC 操作与通知流；每个渠道由独立的 bridge 进程接入，只负责鉴别外部身份、把消息转成 RPC 请求、把事件渲染成渠道界面。

在先前为多个项目做飞书接入的实践中，会话绑定、本地排队、去重、轮询状态、判断回合是否结束、卡片审批回复往往要在每个接入里重写一遍，根源是被控工具本身缺乏结构化的事件流和收件箱。Praxis 的 Daemon 已经持有收件箱、全生命期事件、幂等表与决策超时机制，使外部 bridge 只需专注渠道侧交互。

## 形态

Bridge 是普通外部进程，与 TUI、ACP 一样连接 `<state_dir>/daemon.sock`（权限 `0600`），通过长连接 JSON-RPC 2.0 协议通信，也可经 `praxis daemon proxy` 连接远端机器上的 Daemon（见 [RPC](rpc.md)）。由于采用逐行 JSON 与标准 `praxis daemon schema`，外部可用任何语言编写，不强制使用 Rust SDK。

Daemon 可以随服务代管 bridge。用户配置中每条 `[[bridge]]` 给出 `name`、`command` 与 `args`：

```toml
[[bridge]]
name = "feishu"
command = "praxis-feishu"
login_shell = true
env = { NODE_ENV = "production" }
args = ["--env-file", "/path/to/praxis-feishu.env"]
```

Daemon 在监听就绪后启动全部受管 bridge，把标准输出与标准错误重定向到 `<state_dir>/bridge-<name>.log`（追加写入）。默认通过非交互登录 shell 启动，`env` 在加载登录配置之前注入，`login_shell = false` 时直接启动。Bridge 退出时，Daemon 按 2 至 60 秒的间隔退避重启；收到停机信号时先向各 bridge 发送 `SIGTERM`，5 秒后强制结束仍存活的进程。用户也可改由 `systemd` 等进程管理器独立启动 bridge，行为完全一致。`[[bridge]]`、`[[remote]]`、`[decisions]` 与 `[agents]` 均只从启动 Daemon 的用户配置文件加载：修改 `[[bridge]]` 后需重启 Daemon 生效，而 `[[remote]]`、`[decisions]` 与 `[agents]` 支持热更新（配置文件解析失败时保留上一次有效快照）。

Daemon 不内置 HTTP 服务端，避免把网络端口暴露与外部 OAuth/Webhook 验签耦合进核心进程扩大攻击面；也不复用编辑器协议 ACP，因为 ACP 面向编辑器单会话交互，缺少全局会话监控、收件箱插队与跨端审批。

## 飞书 Markdown 附件

通过 owner 私聊校验后，Bridge 用原消息 ID 和文件键读取 `.md` 或 `.markdown`，接受不超过 256 KiB 的非空 UTF-8 文本。文件名和内容随普通消息走现有绑定与忙时路由，跳过命令解析。长回复附件先上传文件，再用 `file_key` 发消息。失败时保留 `/outline`，`feishu.file.failed` 记录阶段、大小和可用的脱敏错误码。Telegram 的附件和 Topic 路由保持原样。

## 信任模型

远程渠道能触发工作区内的代码执行，因此将身份认证与动作授权清晰划成两层。

Bridge 负责“验证渠道上的这个人是谁”，通过渠道自身安全机制（如校验飞书 `open_id`、Telegram 私聊发送者 `user_id`、限制只接受私聊、拒绝群里转发的卡片操作等）确认发送者后，在转发给 Daemon 的请求参数中附上 `origin`（如 `{"channel": "feishu", "user": "ou_..."}` 或 `{"channel": "telegram", "user": "123456789"}`）。本地 Unix socket 限制只有同一操作系统用户进程能够连接，Daemon 信任连接其上的 bridge 进程，据此把 `origin` 作为审计与授权依据。

Daemon 负责“决定这个人能做什么”。用户配置通过 `[[remote]]` 声明允许的 `origin` 与权限集合，可访问的工作区就是本机[已信任且已登记](../workspace.md#项目信任)、目录仍存在的项目：

```toml
[[remote]]
channel = "feishu"
user = "ou_xxx"
allow = ["read", "message", "decide"]
```

| 权限级别 | 允许调用的方法范围 |
| --- | --- |
| `read` | 会话与工作区只读查询（含 `session/diff`、`session/recap`、`session/compactions`、`session/worktree`、`session/search`、`session/historyAround`、`session/handoffRead`、`session/callOutput`、`session/blob`、`inbox/delivery`、`workspace/git`、`workspace/gitStatus`、`workspace/diff`、`workspace/complete`、`workspace/fileRead`）、`skills/read`、`agents/profiles`、`web/search`、`web/fetch`、`web/scrape`、`web/map`、`web/crawl`（传 `job_id`）、`jobs/list`、`jobs/get`、`jobs/read`、`artifacts/list`、`artifacts/get`、`artifacts/read`、`session/webSearches`、`ui/panels`、`daemon/status`、`auth/status`、`workspace/list`、`sessions/list`、`session/subscribe`、`events/watch`、`session/watches`、`session/resolve`、`schedule/list`、`group/list`、`group/members`、`group/wait`、`session/peerHistory`（仅限 `calls=true` 且不含 `full`/`diff`/`view` 的预览） |
| `message` | `turn/start`（仅消息回合）、`turn/cancel`、`session/create`、`session/fork`（传 `turn_id` 时同时需要 `read`）、`session/handoff`（同时需要 `read`）、`inbox/queue`、`inbox/inject`、`inbox/steer`、`inbox/redirect`、`inbox/move`、`inbox/pause`、`inbox/resume`、`inbox/dismiss`、`web/crawl`（传 `url`）、`session/rewrite`、`session/btw`、`session/btwSubscribe` 与 `session/btwCancel`（四者同时需要 `read`） |
| `control` | `control/apply`、`turn/start`（`Compact`/`Refine`/`Distill`/`Execute`）、`session/revert`、`session/name`、`session/discard`、`session/unwatch`、`session/worktreeRemove`、`jobs/stop`、`schedule/add`、`schedule/remove`、`group/get`、`group/add`、`group/send`、`group/cancel` |
| `decide` | `decision/answer`（回答写入确认、撤销预览、自主模式开启、越权执行确认或结构化提问与表单；禁止传入 `remember = true` 写入会话级免审）与 `decision/get` |

Daemon 同时核对渠道身份、操作权限和项目信任。请求的工作区先规范化为 `project`（git 仓库主检出：git common dir 设了 `core.worktree` 时按它解析，否则取公共目录上级；非 git 目录为其自身），只有该 `project` 在 `trust.toml` 中处于受信任状态且目录仍存在时，请求才会被放行；这些项目即“已放行项目”，对每个 `[[remote]]` 都相同。信任状态只能由本机修改，带 `origin` 的 `workspace/trust` 传入 `set` 一律拒绝。Bridge 可调用 `workspace/list` 取得已放行项目的列表，让用户从中选择工作区。主检出与其下属 git worktree 共用同一个 `project` 与授权范围。远程组操作必须携带非空 `session_id`，调用方会话所属 `project` 须通过来源权限检查；对已存在组还要求组内**所有成员**所属 `project` 都通过检查。`group/list` 只返回全员可见的组（空组无成员隔离问题，可见；成员工作区已删除的组不列出）。

带 `origin` 的请求只能使用 Daemon 启动时的配置：传入 `config`、`base_url`、`env` 或 `state_dir_cli` 一律返回 `denied`，否则只读来源就能让 Daemon 加载任意配置并执行其中的 `!cmd` 或 `[execution].shell`。需要加载配置的查询（`models/list`、`config/show`、`skills/list`、`skills/read`、`mcp/list`、`doctor/run`、`agents/profiles`）带 `origin` 时必须传入已放行的 `workspace`（省略返回 `invalid`，未放行返回 `denied`）。拒绝信息不含路径，路径不存在与未放行返回同一个 `denied`，`workspace/complete` 对不存在或越出工作区的目录都返回空列表，`artifacts/get` 与 `artifacts/read` 在远程遇到跨会话 ID 歧义时只返回 `invalid` 而不泄漏候选会话 ID。

下列操作对远程 `origin` 一律拒绝返回 `denied`：`daemon/stop`、`daemon/logs`、`workspace/trustDefault`、`workspace/trust`（带 `set` 变更信任状态时）、`workspace/fileWrite`、`workspace/gitAction`、`session/markRead`、`session/askUser`、`memory/settings`、`memory/setSettings`、`session/export`、`session/importPreview`、`session/import`、`jobs/start`、`terminal/*`（`create`、`list`、`write`、`resize`、`close`、`subscribe`）、`decision/answer` 的 `remember = true`，以及 `workspace/complete` 中传入绝对路径；此外 `Principal::Bridge` 在 RPC 入口直接拒绝`bot/delivery`、`agent/*`、`relay/manage` 与宿主内部协作方法。`schedule/{add,update,list,runs,remove}`、`jobs/{list,get,read,stop}`、`artifacts/{list,get,read}`、`session/webSearches` 与 `ui/panels` 同时拒绝远程 `origin` 传入 `caller`。`daemon/status` 带 `origin` 时返回的会话、计数与用量只覆盖该来源已放行的项目。所有携带 `origin` 的写操作均会在产生的历史事件（`turn_started`、收件箱事件（含 `group/send` 投递）、`user_message`、`decision_resolved`）中持久化 `origin` 字段，确保在任意终端回看都能追溯某句输入或某次审批究竟来自何处。

## 从渠道调整自主续跑

飞书与 Telegram 的 `/auto`、`/overnight` 通过 `control/apply` 操作绑定会话，需要 `control` 权限。`interval=10m` 对应 `start_auto.interval_ms = 600000`，`/auto interval=0` 只清除间隔。两个命令的 `off` 都发送 `stop_auto`。等待计入总时长，调度、忙时合并和重启恢复由 Daemon 处理，Bridge 不启动本地计时器。

## 从渠道选择会话

在飞书和 Telegram 中，选择工作区后直接显示会话列表。重选当前工作区、浏览列表和翻页都保留发送目标。选择其他工作区会解除原会话绑定。`/sessions` 默认查看当前项目，`/sessions --all` 跨项目查看。Bridge 按 `sessions/list` 返回的 `last_activity_at` 降序排列，同秒按会话 ID 排序，缺失时间的条目排在最后。Telegram 回复运行卡时，`inbox/steer` 使用原卡对应的会话和回合，普通消息仍发往当前会话。

## 从渠道选择 Bot

`praxis-feishu` 和 `praxis-telegram` 通过带 `origin` 的 `sessions/list` 读取可见会话。`/bots` 选取 `bot_instructions` 非空值的行（包括空字符串），`/sessions` 只列普通 Chat。`/bots archived` 同时列出归档条目。选择后沿用该 Bot 的会话 ID 和工作目录，普通消息走现有的 `turn/start` 或 `inbox/queue`。

工作区 Bot 沿用项目的信任设置。`/workspace` 选择目录后，`/bots` 同时列出全局 Bot 和路径完全匹配的工作区 Bot。绑定或归档工作区 Bot 后仍可在该目录用 `/new` 新建普通 Chat。

同一主机的全局 Bot 共用 [bots/shared 工作目录](../bots.md)。目录继承主机默认信任，也可单项设置。它不作为普通工作区显示。绑定全局 Bot 后，先用 `/workspace` 回到项目再执行 `/new`。Bridge 可用 `bot/templates` 读取模板。`bot/create` 与 `bot/update` 校验 `control` 和目标目录。`schedule/runs` 要求传入已授权的会话 ID。

`tasks/list` 查看本机共享任务，`tasks/change` 接受创建、分配、认领和进度更新。Bridge 的「我」指机主。向其他会话派发工作单独调用 `inbox/queue`。记忆查询和会话提取预览需要 `read`，保存、修改和删除需要 `control`。项目记忆沿用目录信任。共享任务与全局记忆对这台主机上获准读取的渠道可见。

## Daemon 侧支撑能力

Daemon 为跨终端及远程 bridge 提供四项基础设施，TUI 与其他长连接客户端同样使用它们。

### 全局生命周期订阅 `events/watch`

`session/subscribe` 只面向单个已知会话，而空闲状态的界面或独立 bridge 需要跨全部会话发现新工作与新审批，因此提供 `events/watch`。它只转发以下 34 种生命周期事件（`crates/praxis-daemon/src/history.rs` 中的 `LIFECYCLE`），不推送模型输出字符增量，需要实时打字流时再对具体会话调用 `session/subscribe`：

- 回合生命周期：`turn_started`、`turn_finished`、`turn_failed`、`turn_cancelled`
- 收件箱流转：`inbox_order`、`inbox_pause`、`inbox_queued`、`inbox_steered`、`inbox_redirected`、`inbox_dismissed`
- 审批与待决定：`decision_opened`、`decision_resolved`
- 多会话与协作：`question_asked`、`question_answered`、`agent_spawned`、`group_changed`、`unattended_limit`、`agent_report`
- 目标状态：`goal_set`、`goal_done`、`goal_cleared`、`goal_blocked`
- 模式、权限与自主运行：`mode_changed`、`sandbox_changed`、`auto_started`、`auto_stopped`、`quota_parked`
- 进程、作业、产物与界面：`process_started`、`process_exited`、`job_started`、`job_exited`、`result_published`、`session_notice`、`ui_panel`

每条通过 `events/notification` 送达的事件除了会话内 `seq`，都带有历史库全局递增序 `cursor` 以及 `session_id`、`workspace`、`project`。Bridge 只需在本地记录已处理的最大 `cursor`，断线重启后带 `after: cursor` 重新订阅，Daemon 即可先补读错过的事件并在衔接点发送 `state`（`caught_up: true`），之后继续实时转发；重连衔接处若出现相同 `cursor` 的重复事件，按 `cursor` 去重即可。

带 `origin` 订阅 `events/watch` 时：若传入 `workspace`，该路径会先解析成 `project` 并核对是否属于已放行项目；若省略 `workspace`，Daemon 只转发来源于已放行项目的事件，没有已放行项目时返回 `denied`。

`turn_started` 在回合被 Daemon 登记执行时立即写入（包括用户直接开启的回合与派生的子会话回合，payload 含 `kind`、`depth`、`unattended` 及可选的 `origin`/`from`/`from_name`），成为新会话或新回合出现的第一信号。只有 `exec --foreground` 不经 Daemon 本地直跑，不会写出 `turn_started` 也不参与实时广播。即使遇到无可压缩内容、`compact` 结束时同样会写入 `turn_finished`（`payload.text` 为压缩报告），回合中途出错或被取消也会由 Daemon 补写 `turn_failed` 或 `turn_cancelled`，保证卡片与状态监听总有明确终点。

### 待决定事项

当 `refine`、`distill`、`session/revert`、`praxis.auto.start`、`escalate` 越权或 `praxis.ask_user` / `praxis.ui.select` / `praxis.ui.form` / `praxis.plan.propose` 需要人工决定时，会话写入 `decision_opened`（`decision_id` 为小写连字符 UUID，含 `kind`、`summary`、`paths`、`diff`，`question` 另带 `questions`，配置了超时时含 `expires_at` 毫秒时间戳与 `on_timeout`）。所有订阅该会话的连接和匹配的 `events/watch` 都会收到通知，任何具备 `decide` 权限的客户端均可在独立请求中发起 `decision/answer`：先检查待决状态（非待决直接返回 `already_resolved`），对 `accepted=true` 且含 `type:"form"` 的提问经 `QuestionAnswer.values` 预校验全部字段（不合法返回 `invalid` 且不消费待决项），校验通过后先到的应答写入 `decision_resolved`（附回答者 `origin`，本机用户不带 `origin`）。发起确认的原始终端即使中途断开，待决定事项也不会关闭。

计划审批含两道单选题。`plan_execution` 中标有 `executes_plan: true` 的选项表示批准执行，`text` 可填写补充要求。`plan_permissions` 可省略或选择“沿用会话权限”。远端指定其他预设需要同时具备 `decide` 和 `control`，否则返回 `denied` 并保持待决。选择修改或留在 plan 时忽略权限答案。Telegram 回复审批消息时每题写一行，飞书在同一张表单中提交。

长时间无人值守任务通过 Daemon 启动时的用户配置 `[decisions.write]`、`[decisions.undo]` 与 `[decisions.auto]` 设定到期行为（如 `timeout = "20m"`、`on_timeout = "deny"`），`[decisions.question]` 可设置超时且到期一律拒绝。到期前以人工回答为准；到期时 Daemon 按规则自动记录 `decision_resolved`（`origin` 记为 `{"channel": "timeout"}`）；`escalate` 不设超时、永不因超时自动放行；未设超时则持续挂起直到人工回答或所属回合取消（取消时按拒绝结案）。工作区或项目配置无权修改决策规则，防止仓库内容替用户批准写入或越权。由于 JSON-RPC 连接并发派发，`decision/answer` 与其他写操作互不阻塞。

### 幂等 `client_msg_id`

网络渠道常因超时重试投递同一条消息。`turn/start`、`inbox/queue`、`inbox/steer` 与 `inbox/redirect` 支持携带 `client_msg_id`（例如飞书消息的 `message_id`）。Daemon 在状态库的 `client_messages` 表按 `origin` 与该键记录首次受理返回结果，不同 `origin` 使用同一键互不影响；同一 `origin` 重复到达时直接返回原结果并附加 `duplicate: true`，不再重复执行或重复入队。如果首次请求未获受理则不保留记录，Daemon 启动时也会清理上一次进程遗留的无结果占位记录。重复的 `turn/start` 只返回受理结果，需要结果文本时按返回 `session_id` 调用 `session/subscribe`。

## Bridge 侧职责

以下状态管理与界面适配留给各个 bridge 实现：校验渠道身份并过滤非私聊或转发来源；维护渠道会话/话题与 Praxis `session_id` 之间的绑定关系；按渠道形态节流渲染消息卡片（如限制刷新频率、长文本截断提示、完结后补发提醒通知）并把按钮点击映射为 `decision/answer`、`turn/cancel`、`jobs/stop` 或 `inbox/steer`。Bridge 不需要自己实现排队队列、轮询状态机或完成判定，这些均由 Daemon 的收件箱与事件流提供。

适配器接入以下能力时需遵循 Daemon 的协议语义（具体渠道是否渲染取决于对应外部 bridge 自身实现）：

- **进度与重试快照**：重连时通过 `session/subscribe`（传 `snapshot_only: true` 或上次 `seq`）先接收 `state.progress` 快照（含 `progress` 项和 `retry.retry_at` 服务端 Unix 毫秒时间戳），用快照替换本地旧进度/倒计时后再追加后续增量；仅应用匹配当前 `execution_id` 的 `progress_updated`，遇到 `model_retry`（`rollback: true`）时按 `text_bytes`/`reasoning_bytes` 截断未提交正文和思考。
- **产物（artifacts）**：`artifacts/list` 与 `artifacts/get` 只返回元数据；需要内容时经 `artifacts/read` 分页读取 base64 `data`（含 `nextOffset`、`eof`、`capped`，单次上限 64 KiB），跨会话引用歧义时须显式传 `session_id`。
- **会话交接（handoff）**：远程 `origin` 创建交接快照（`session/handoff`）同时需要 `message` 与 `read` 权限，读取（`session/handoffRead`）需要 `read` 权限；快照与引用绑定不可变的 `(handoff_id, session_id, workspace)`，校验归属后才返回，不会把交接内容自动发送给未知智能体，生成的提示以纯 shell `praxis` CLI 指针为主（无需 Python）。
- **网络搜索、抓取与引用（webSearches / web/*）**：`session/webSearches` 按 `seq` 降序分页返回持久化的 `web_search_result`/`web_search_failed` 事件（含 `backend`、`query`、`provider_executed`、`results`、`citations`、`error`）；具备 `read` 权限的远程 `origin` 可查已放行会话，禁传 `caller`。Daemon 同时向远程 `origin` 开放受控的直调 RPC：`web/search`、`web/fetch`、`web/scrape`、`web/map` 及带 `job_id` 的 `web/crawl` 状态查询需要 `read` 权限，带 `url` 的 `web/crawl` 启动需要 `message` 权限；所有 `web/*` 请求均须传已放行 `workspace`（带 `session_id` 时同步校验归属并可将完整正文归档为 `output_id` 供 `artifacts/read` 分页读取），参数启用 `deny_unknown_fields` 禁止远程传 `config`/`base_url`/`api_key` 绕过 Daemon 配置。网页抓取、搜索与 MCP 调用均在 Daemon 宿主侧执行，API 密钥（`web.api_key_env`）与 MCP 凭据受 `env_references` 保护，绝不注入沙箱解释器或通过 Bridge 响应回传；各后端统一返回结构化结果（含 `ok`/`backend`/`error`/`truncated`/`output_id` 与来源 URL），不做静默回退，远程渠道侧引用按钮须绑定不可变随机 `ref` 与原 `(chatId, sessionId, workspace)`，拒绝陈旧或跨会话点击。
- **工作区文件只读查看（files）**：具备 `read` 的远程 `origin` 可调用 `workspace/fileRead` 读取已放行项目内的普通文件（支持 `if_revision`，上限 `MAX_FILE_RPC_BYTES`），拒绝未放行工作区、`..`、绝对路径与越界符号链接；首版 `workspace/fileWrite` 对远程 `origin` 一律返回 `denied`，引用回传由渠道绑定原会话与工作区并经 Daemon 复核权限。
- **面板与表单（panels/forms）**：`ui_panel` 是可重放生命周期事件，重连后可调用 `ui/panels` 获取每块面板 `id` 的最新持久化状态，按钮回调使用稳定的 `action.name`（`label` 仅作展示）；处理 `form` 类决策时提交 `QuestionAnswer.values`，收到 `invalid` 时决策仍处于待决状态可修正重提，收到 `already_resolved` 则刷新已解决态。
- **持久作业（jobs）**：经 `jobs/list`、`jobs/get` 与 `jobs/read`（`tail_bytes` 与非零 `offset` 互斥、`exitCode` 可为 `null`）观察日志和状态；具备 `control` 权限时可调用 `jobs/stop`（置 `stopped_by` 与 `wake_status="skipped"`，并抑制所有者 `wake=true` W2 唤醒，仅通知类 `wake=false` 回调仍写 `session_notice`）。`jobs/start` 对远程 `origin` 关闭。
- **未读计数**：远程 `sessions/list` 固定返回 `first_unread_seq: null`、`unread_count: 0`，且 `session/markRead` 禁止远程调用；渠道侧如需已读水位须自行保存，不共享 Daemon 所有者的 `read_through`。
- **游标续传**：`events/watch` 按 `cursor` 去重续传，`session/subscribe` 按 `seq` 续传并在衔接处接受 `state`（`caught_up: true`）；`session_notice` 可重放但从不唤醒或插队会话。

## 飞书 bridge 典型流程

1. 启动后建立长连接并发送 `initialize`，按上次落盘的最大 `cursor` 订阅 `events/watch`。
2. 收到飞书私聊消息后校验发送者，查出绑定的会话（若首轮则选定已放行的默认或指定工作区）；空闲时调用 `turn/start`，忙碌时调用 `inbox/queue`（带 `/steer` 前缀则调用 `inbox/steer`），请求附上 `origin` 与 `client_msg_id`。
3. 收到该会话的 `turn_started` 事件后发出一张回复卡片，并调用 `session/subscribe` 按 `after`（或 `snapshot_only: true`）跟随快照与流式文本增量节流更新卡片。
4. 收到 `decision_opened` 时，对写入、撤销与 `escalate` 越权确认发送带摘要、文件路径或程序内容的审批卡片（`kind="question"` 的结构化提问不渲染，直接回答 `accepted=false`），点击按钮后发送 `decision/answer` 并根据 `{resolved}` 或 `already_resolved` 更新卡片状态。
5. 收到 `turn_finished`、`turn_failed` 或 `turn_cancelled` 后定稿回复卡片、发送结束通知并持久化最新 `cursor`。
6. 进程重启或网络重连后回到第 1 步，从最近 `cursor` 补齐缺失事件，不丢失进度与审批态。

### Telegram bridge（`praxis-telegram`）

`praxis-telegram` 遵循相同的 Daemon 协议与上述主流程（`channel = "telegram"`）：通过 Telegram Bot API Long Polling 接收消息与回调，仅接受私聊并校验发送者 `user_id`（`origin` 形如 `{"channel": "telegram", "user": "<user_id>"}`），同样经 `events/watch` 与 `cursor` 续传状态。

## 不做的事

不在 Daemon 内实现任何具体外部消息协议，不向远程 `origin` 开放 `daemon/logs`、`workspace/fileWrite`、`workspace/gitAction`、`session/askUser`、`terminal/*`、`jobs/start`、`session/export`、`session/importPreview`、`session/import`、`schedule/runs` 或共享未读水位（`session/markRead`），也不提供同一会话内多角色细粒度权限模型——`[[remote]]` 始终按配置来源与本机受信任项目的集合整体授权。
