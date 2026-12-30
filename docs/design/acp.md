# ACP · 让编辑器接入同一份工作

[设计哲学](SPEC.md) · [Core](core.md) · [CLI](cli.md) · [TUI](tui.md) · [Daemon](daemon.md)

用户在 Zed 的侧栏里让 Praxis 重构一个模块，随后合上编辑器去开会。会话属于 Daemon，工作继续。回到终端，`praxis session attach` 能看到刚发生的一切，也可以在 Zed 里重新打开同一个会话，看到完整的对话。

[ACP](https://agentclientprotocol.com)（Agent Client Protocol）是编辑器与智能体之间的 JSON-RPC 协议。编辑器启动 `praxis acp`，经标准输入输出通信。协议类型和连接由官方 crate `agent-client-protocol` 提供。

## 位置

`praxis acp` 是又一个 Daemon 客户端，与 TUI、CLI 平级。它不持有会话，不运行模型，只做两件事：把 ACP 请求翻译成 Daemon 的 [RPC](rpc.md) 调用，再把返回的事件翻译成 `session/update`。会话由 Daemon 持有，`acp` 进程退出只释放订阅。Daemon 不在运行时，`acp` 按需启动它，规则与 TUI 相同（传入 `--remote` 时转发到远端 Daemon）。

配置沿用其他入口：`acp` 之前传入的 `--model`、`--effort`、`--base-url`、`--config` 成为这个连接下新建会话的选项。工作区取自每次 `session/new` 的 `cwd`。项目未被信任时跳过项目扩展文件，规则与 CLI 一致；`acp` 通道内不询问信任或登录，需要先在终端运行 `praxis trust allow` 与 `praxis auth login`。

## 方法

| ACP | praxis |
| --- | --- |
| `initialize` | 声明支持 `loadSession` 与 `sessionCapabilities.close`；提示词支持文本、图片、资源链接和嵌入文本资源，不支持音频 |
| `session/new` | 以 `cwd` 为工作区调用 Daemon `session/create`，记录并返回生成的 `session_id` |
| `session/load` | 先调 `session/show` 核对 `cwd` 与会话工作区一致，再调用 `session/subscribe`（`after = 0`）补读已提交事件并回放为 `session/update`，收到 `state`（`caught_up: true`）后结束订阅并返回 |
| `session/close` | 编辑器不再使用这个会话：`acp` 丢掉它的本地状态，再调 `session/discard`。会话里的工作照常在 Daemon 里继续；从没收到过消息的会话（例如编辑器只为读取配置项而打开的那个）被删除，不会留在会话列表里 |
| `session/prompt` | 拒绝同一会话上的并发请求；先调 `session/show` 读取 `last_seq` 并从该序号订阅 `session/subscribe`，再将文本块与资源内容拼成消息、图片块（`image` 能力为 true）以 `[image #n]` 标记写入文本并随 `images` 一起调用 `turn/start`，持续接收推送直到收到对应 `turn_id` 的终结事件 |
| `session/cancel` | 用 `turn/start` 返回的 `turn_id` 调 `turn/cancel`；在 `turn_id` 尚未到达前收到的取消先记下状态，收到后再发出 |

提示词转换规则：文本块原样拼接；资源链接格式化为 `[名称](uri)`，嵌入文本资源附上 URI 与内容，各自独立成行。

## 会话配置项

`session/new` 与 `session/load` 的响应带五个下拉式 `configOptions`：`model`（类别 model，取模型目录里的 `<provider>/<id>`，当前模型不在目录里时补在最前）、`mode`（类别 mode，`build` 或 `plan`）、`effort`（类别 thought_level，`default` 加各推理强度）、`fast`（`default`、`on`、`off`）与 `permissions`（`read-only`、`low`、`auto`、`full-access`）。编辑器用 `session/set_config_option` 修改，`acp` 把它翻译成与 TUI 的 `/model`、`/plan`、`/effort`、`/fast`、`/permissions` 相同的 `control/apply`，再返回更新后的完整配置项；`effort` 取 `default` 时去掉会话级覆盖，回到配置文件的默认值。计划获批使会话从 `plan` 切回 `build` 或权限变更时，服务端主动通知编辑器更新配置项。

## 事件到 `session/update`

| Daemon 订阅事件 | `session/update` |
| --- | --- |
| `delta` | `agent_message_chunk` |
| `reasoning_delta` | `agent_thought_chunk` |
| `execution_started` | `tool_call`：`kind` 为 `execute`，状态 `in_progress`，标题取命令或代码块的首个非空行 |
| `execution_finished` | `tool_call_update`：状态为 `completed` 或 `failed`，内容是输出的前 4000 个字符；执行出错、结果未知或退出码非 0 记为 `failed` |
| `model_usage`（实时回合） | `usage_update`：`used` 取这次调用的 `input_tokens`（上下文当前占用），`size` 取 `session/show` 返回的 `context_window`；不带 `cost`，也不填 `prompt` 响应的 `usage` 字段（该字段在 5.9 里属于 `unstable_end_turn_token_usage`，上游已计划移除） |
| `decision_opened`（`kind` 为 `write`） | 见下文的权限确认（`ToolKind::Edit`，标题 `Write <path>`） |
| `decision_opened`（`kind` 为 `undo`） | 见下文的权限确认（`ToolKind::Edit`，标题 `Undo changes: <summary>`） |
| `decision_opened`（`kind` 为 `auto`） | 见下文的权限确认（`ToolKind::Execute`，标题 `Start autonomous mode: <summary>`） |
| `decision_opened`（`kind` 为 `escalate`） | 见下文的权限确认（`ToolKind::Execute`，标题为 `Run outside the sandbox: <summary>`，正文为程序源码） |
| `decision_opened`（`kind` 为 `question`） | 不转发，直接回答 `accepted=false`，模型收到 `Declined` |

`session/load` 回放已提交的事件，因此还包括 `user_message` 对应的 `user_message_chunk` 和 `model_output` 里的输出文本对应的 `agent_message_chunk`。实时回合不重复这两项：编辑器已经显示了用户输入，文本已经通过 `delta` 增量到达。

## 回合结果

| Daemon 终结事件 | `stopReason` |
| --- | --- |
| `turn_finished` | `end_turn` |
| `turn_cancelled` | `cancelled` |
| `turn_failed`（`reason` 为 `output_limit`） | `max_tokens`（常规回合输出截断由 Core 自动延续，通常不以此结束） |
| 其他 `turn_failed` 或连接断开 | JSON-RPC 错误，`data` 带失败原因 |

## 取消与权限

取消只停止回合，已完成的调用和写入仍是事实，与 [TUI](tui.md) 里取消的含义一致。`session/cancel` 之后回合照常记录 `turn_cancelled`，`session/prompt` 以 `cancelled` 返回。

Daemon 要求确认写文件（例如 `refine`）、撤销修改（`undo`）、开启自主模式（`auto`）或放行越权执行（`escalate`）时，会话写入 `decision_opened`。`acp` 按类型发出对应 `tool_call`（`write` 的 `kind` 为 `edit`、标题为 `Write <path>`、内容为差异；`undo` 的 `kind` 为 `edit`、标题为 `Undo changes: <summary>`；`auto` 的 `kind` 为 `execute`、标题为 `Start autonomous mode: <summary>`；`escalate` 的 `kind` 为 `execute`、标题为 `Run outside the sandbox: <summary>`、内容为程序源码），再发 `session/request_permission`，选项是允许一次（`allow`）和拒绝（`reject`），编辑器的回答经 Daemon 的 `decision/answer` 提交。沙箱外执行还提供 `remember`，选中后在本会话记住该命令。选中 `allow` 则仅批准本次；编辑器取消或连接断开都回答拒绝。其他人先回答时，Daemon 返回 `already_resolved`，编辑器的后到回答不再生效。回合等待期间，待决定事项不因编辑器断开而关闭，仍可在终端或远程渠道应答，见 [Daemon](daemon.md)。

## 暂不支持

| 能力项 | 当前行为与说明 |
| --- | --- |
| 客户端 MCP | `session/new` 和 `session/load` 传入的 `mcpServers` 不接入，仅向 `stderr` 输出一行说明，工具继续来自 Praxis 自己的 `mcp.json` |
| 音频 | 初始化时声明不支持，收到会返回参数错误 |
| 模式和模型选择 | 不提供 `session/set_mode` 和 `session/set_model`，改用下文的会话配置项 |
| 回放时仍在运行的回合 | `session/load` 在 Daemon 报告追上进度时立即返回，不继续流式转发正在进行的回合；需要实时观察时可在终端运行 `praxis session <ID> attach` |

## ACP Client Sessions（外部 ACP Agent 作为正式会话）

除 `praxis acp`（Praxis 作为 ACP Agent 服务端）外，Daemon 还内置持久化的 ACP v1 进程客户端（[`crates/praxis-acp-backend/src/lib.rs`](../../crates/praxis-acp-backend/src/lib.rs)），可将外部 ACP Agent 接入为普通 Praxis 会话（`sessions.backend = 'acp'`、`backend_profile`、`acp_session_id`）：

- **命名 Profile 与默认权限适配**：外部进程的启动配置来自全局 `[agents.profiles.<name>]` 和 daemon 自动探测的本机工具。同名时全局配置优先，设置 `[agents]` 下的 `discover_acp = false` 可关闭探测，模型与 RPC 客户端只能通过 `profile` 名称启动，不能传任意 shell 命令、环境变量或凭据；`agents/profiles` RPC 不暴露 `env`，远程 `origin` 创建 ACP 会话需要 `Permission::Control`。本地新建 ACP 会话默认设置为 `full-access`，并通过 `AcpAgentKind` 将 Praxis 权限预设映射到各外部 Agent 的原生权限或模式选项（如 Codex `agent-full-access`、Claude `bypassPermissions`、Gemini/Qwen/Kimi `yolo`、Factory Droid `skip-permissions-unsafe`、OpenCode/Kilo 合成 `Permission`、`agy` 合成 `Skip Permissions` 并在切出时发送伴随更新）；`SetMode(Plan)` 与 `agent/spawn` 派生子会话时同步将有效权限（`plan` 下强制 `read-only`）下发给外部进程。
- **Daemon 持有长生命周期进程**：每个活跃 ACP 会话在 Daemon 内维护一条长连接子进程，TUI / Bridge / Feishu 断开仅撤销订阅，不中断外部 Agent；Daemon 退出时统一关闭。
- **agy 实时引导** 由 Daemon 根据外部进程的 `agentInfo.name`、启动命令和配置名称识别。运行中的消息回合通过同一连接和 `sessionId` 发送独立的 `session/prompt`。追加请求成功后，Daemon 用原收件箱的 `source_seq` 记录 `user_message`。请求被拒绝时保留原消息并写入 `session_notice`。主请求决定停止原因和用量，收到主请求回执后停止接收新引导，已发出的请求在原回合内收尾。普通排队、独立压缩回合和 `praxis acp` 服务端的并发规则保持不变。
- **重连边界**：子进程退出或 Daemon 重启后，若外部 Agent 声明了 `loadSession` 能力则通过 `session/load(acp_session_id)` 恢复；否则明确报错，不静默新建空白会话或重放上一条 prompt。
- **事件、图片、子代理与用量映射**：ACP 文本/思考增量、工具调用与状态更新、plan、用量和配置选项统一写入 Praxis 事件流与 `history.db`；`extract_acp_subagent` 识别 Codex collab（`spawnAgent`/`wait`/`sendInput`/`closeAgent`/`resumeAgent`）与 Antigravity（`invoke_subagent`/`send_message`/`manage_subagents`/`define_subagent`/`swarm`）子代理调用并在事件 payload 中附带结构化 `subagent` 元数据供 TUI 与 Web 展示。回合发送的附件经 `AcpImage` 转为 `ContentBlock::Image` 透传给外部 Agent；外部 Agent 返回的 `PromptResponse.usage`（`AcpTurnUsage`，含 `input_tokens`、`output_tokens` 与 `cached_read_tokens`）结合流式 `usage_update` 一并持久化为 `model_usage`。`session/request_permission` 经现有 `Decider::ask`（`kind = "acp_permission"`）走多端 `decision/answer`，或在 `full-access` 模式下按策略自动响应。
- **控制与配置项**：`control/apply` 支持 `ControlOp::SetTodo`、`SetPermissions`，并将 `SetMode`、`SetModel`、`SetEffort` 与 `SetAcpConfig { config_id, value }` 映射到外部 Agent 的 `session/set_config_option`（若外部 Agent 仅声明旧版 `modes`，自动合并为兼容项并经 `SetSessionModeRequest` 更新，支持 `AcpAgentKind::augment_config_options` 按 Agent 增补缺失权限项并反向同步 Praxis 权限预设）；ACP 回合运行中拒绝 `SetPermissions` 与 `SetMode` 并返回 `busy`，不支持的原生控制（如 `StartAuto`、`Compact`）显式拒绝。
- **MCP Bridge 与论坛工具**：`[agents.profiles.<name>].inject_mcp` 默认为 `true`（自动探测到的 Factory Droid 和 ZCode 默认 `false`），Daemon 通过 `enrich_acp_launch_spec` 自动注入 `praxis mcp serve --session <session_id>` 作为 stdio MCP server（同时补充 `PRAXIS_SESSION` / `PRAXIS_STATE_DIR` / `PRAXIS_WORKSPACE` / `PRAXIS_BIN` 环境变量）。内置 MCP 工具除技能、子会话、历史、产物、交接、Todo 与 `ask_user` 外，还包含全局论坛工具 `praxis_forum_list`、`praxis_forum_get`、`praxis_forum_post` 与 `praxis_forum_reply`。若支持 `mcpServers` 的外部 Agent 在 `session/new` 或 `session/load` 时因参数不兼容返回非连接中断/非取消类错误，客户端会自动去掉 `mcpServers` 降级重试。

### 外部 Agent 请求文件与终端操作

当 Praxis 作为 ACP 客户端托管外部进程时，初始化会根据是否能读取权限决定是否声明文件和终端能力。声明能力后，每次回调仍要核对当前会话与权限。回放历史不会启动终端。

- [文件服务](../../crates/praxis-acp-backend/src/acp_fs.rs)要求请求属于活跃会话。启用沙箱时路径限于工作区，拒绝越界路径、符号链接和多重硬链接，且只读模式拒绝写入。关闭沙箱后，文件操作受主机账户权限约束。单次文本读取最多 6 MiB，大文件可用 `line` 和 `limit` 分段读取。
- [终端服务](../../crates/praxis-acp-backend/src/acp_terminal.rs)要求请求属于当前活动回合，且有效沙箱模式为 `off`。仅选择自动审批仍不允许创建 ACP 终端。取消时清理本回合的终端和等待者。单次输出快照返回最后至多 6 MiB。调用者指定更小的上限时以该值为准。
- ACP 上下文由外部进程上报。只收到计费输入时保留已有的上下文读数。没有读数时显示未报告，不使用 Native 的自动压缩阈值。
