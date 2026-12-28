# Agents · 派生、通信与控制

[设计哲学](SPEC.md) · [Core](core.md) · [Daemon](daemon.md) · [Python 库](python.md)

如果子任务只能靠一个阻塞调用同步委派，父程序就无法在等待期间做别的事，无法中途补充要求或单独取消某一路探索，用户也无法在终端接管正在工作的子任务。如果因此反过来设计固定的频道、角色、任务看板或内置调度器，又会把用户和更强的模型绑死在一种协作架构里。

Praxis 将子会话做成一等会话，只提供几项正交的原语：派生、等待、发消息、控制与回调。谁充当协调者、什么时候并发、怎样汇总结果，都由模型直接在 Python 或 Shell 程序里编写，对应 [设计哲学](SPEC.md#用程序表达智能) 中的“委派也是函数”。

## 子会话就是普通会话

子会话存储在同一张 `sessions` 表中，带有 `parent_session` 指向父会话、可选全局唯一 `name`，以及 `project`、`group_name`、`worktree_branch`、`worktree_base`、`unattended_wakes` 列；会话 ID、`watch_id`、`notify` ID 与 `question_id` 均为小写连字符 UUID。它拥有独立的事件历史、解释器进程、收件箱和撤销快照，Daemon 用统一的单写者循环驱动所有会话。用户不需要学新命令，可直接用 `praxis session <ID>` 对子会话 `attach`、`steer`、`cancel` 或 `revert`。

创建时没给名字，就从尚未占用的候选里随机分配一个绰号：顶层是 `水果-动物`，子会话在父会话名字后再加一段植物名；父会话没有名字时，子会话也按顶层规则取名。候选都占用时，在同一事务里把同池中最久没有活动的会话的 `name` 置 NULL，再把这个名字给新会话。活动看最后一条事件的 `rowid`（事件表没有时间列，这是全库写入顺序，会话列表也按它排），没有事件更早，仍相同则看会话行自己的 `rowid`。普通分叉、ACP 分叉及导入也会分配双词绰号。Daemon 启动时用空闲组合补齐未归档、缺名的顶层 Chat。名字全局唯一，只用作可读句柄，运行时不解析含义；`spawn` 传入的名字覆盖绰号，重名直接拒绝。父会话事件历史通过 `agent_spawned`（含 `childSessionId`、`name`、`detached`）记录派生关系，`name` 是落库后的名字。

## 生命周期与归属

子会话默认归属派生它的那个父回合。父回合正常结束、失败或被取消时，Daemon 会取消仍由其持有的未脱离子会话回合，确保资源随作用域回收而不遗留失控后台任务。

传入 `detach=True` 时，子会话脱离父回合归属，交由 Daemon 独立持有，父回合结束后仍继续运行至结束，用户与父会话之后仍可对其发起取消。无论是否脱离，子会话回合完成后会话本身保留并进入空闲状态，父会话可以再次向它发送消息开启下一回合，继续复用已有对话历史与解释器内存环境。

只有主会话可以派生子代理或发起模型分叉。子代理和模型创建的分叉都不能再调用 `spawn` 或 `fork`。在 `--foreground` 本地直跑模式下没有 Daemon 托管，子会话在同一进程内与父回合同生共死，请求 `detach=True` 返回 `invalid`。

## 等待与结果

`spawn` 在 Daemon 受理并落盘后立即返回子会话 ID，不阻塞等待模型推理完成。

`wait` 阻塞等待一个或多个子会话的当前回合结束，`any=True` 时任一结束即返回。宿主返回 `{finished, timed_out}`，其中 `finished` 按结束项列出 `{session_id, status, text, reason, data?}`（`status` 取 `finished`、`failed` 或 `cancelled`；若该回合调用 `report.submit` / `submit_report` 提交了结构化 `data`，Daemon 经 `latest_report_data` 一并附带，Python `Agent.wait` 同步将其写入 `agent.data`）。省略 `timeout` 时等待至条件满足；超时仍有会话未结束时，`timed_out` 设为 `true`，已结束项留在 `finished` 中且宿主请求不报错，由 Python 库依据 `timed_out` 抛出内置 `TimeoutError`。子会话失败或被取消时，Python `wait` 分别抛出 `AgentFailed` 与 `Cancelled`。

答复直接取自子会话 `turn_finished` 事件的正文，不额外设立结果通道，因此等待被中断后仍能从事件历史或 `events()` 重新取回。`agent.status` 与 `agent.list` 单项结构一致（含 `session_id`、`name`、`status`、`turn_id`、`usage`，Daemon 运行中另含 `progress`），回合进行中时 `status` 为 `running`，否则依最近一次结束事件记为 `failed`、`cancelled` 或 `idle`。`events(after=seq)` 与 `session/subscribe` 一样先注册实时接收端再补读历史。

Agent 侧结果消费与用户侧 `sessions.read_through` 游标相互独立：`daemon::read_result` 仅在 `agent/wait` 收到 `turn_finished` 或 `session/peerHistory`（`summary()`、`history()`、`report()`）读到 `turn_finished` 时，删除该调用方在 `notifies` 表中对应目标回合的自动提醒，并撤回已保留或仍在队列中的自动提醒（不撤回已启动的回合，也不影响显式 `notify=true` 或手动 `watch`）。`read_through` 只由用户侧 `mark_read` 推进，用来统计用户未读的完成回合；`agent.wait`、`summary()`、`history()`、`report()`、`calls()` 和 `recap()` 均不修改 `read_through`。

Python 提供 `praxis.delegate(prompt)` 作为 `spawn(..., notify=False)` 后立即 `wait()` 的组合封装，协程被取消时会向子会话发取消后再向上抛出取消异常；Bash 中直接使用 `praxis host agent spawn` 与 `praxis host agent wait` 组合完成。

Python 中所有超时参数以秒为单位，库内四舍五入转换为毫秒传给宿主。`praxis.parent` 每次访问读取环境变量 `PRAXIS_PARENT`：运行时启动子会话的 Python 进程时将父会话真实 ID 写入该变量，顶层会话则会清除该变量使其返回 `None`。在子会话内访问 `praxis.parent` 的 `id` 为父会话 ID，通过 `agent.*` 发向宿主的固定目标别名是 `"parent"`。

## 消息与信封

跨会话通信直接复用收件箱，不额外维护另一套邮箱。有权访问目标的会话可以发送 `queue`、`steer`、`redirect` 或 `inject`，语义与用户终端及 Daemon 收件箱一致：普通 `queue` 在忙碌时排队、空闲时启动新回合。子会话向自己的父会话发送普通 `queue` 是例外，消息静默保留，使用父会话 ID 或 `parent` 别名结果相同；`steer` 插入活动回合下一次推理，目标空闲时转入 `retained`；`redirect` 取消活动回合并改向开启新回合（目标空闲时失败）；`inject` 在目标回合活跃且可接收 `steer` 时内联插入，空闲或不可接收时持久化进待注入上下文（`Entry.injected`）而在下次任意回合启动时带入，不唤醒新回合。触及唤醒深度或无人值守上限时，`queue` 与 `redirect` 同样转为 `retained`，见 [防止循环](#防止循环)。

`--foreground` 模式下没有 Daemon 跨会话调度，子会话向父会话发送的 `steer` 与 `queue` 仅写入父会话历史（`turn_id = "inbox"`，带 `from`），留待用户查看而不中断当前父回合，`redirect` 返回 `invalid`。

Daemon 根据调用方凭据填写 `from`、`from_name` 和 `depth`。历史中的 `user_message` 保留原文。原生模型和 ACP 收到的跨会话输入带有 `<praxis-message source="agent" from="ID 名字" depth="N">…</praxis-message>`，提问另带 `kind` 和 `question_id`。属性中的双引号、`<` 和 `&` 以及正文里的 `<` 和 `&` 会转义。定时任务、后台任务、订阅通知、自动继续和远程 Agent 分别标为 `schedule`、`job`、`watch`、`auto` 和 `remote-agent`。用户输入保留原文。

## 权限、工作区与继承

调用方身份完全依据宿主 socket 对应的 `PRAXIS_CALL_TOKEN` 裁决，参数里的 `session_id` 或 `target` 仅用于定位目标会话。任意会话均可对其他会话调用 `session.send`、`session.control` 与 `session.cancel`；模型可通过 `praxis.revert` 经撤销决定回滚自己最近的已完成改动；`agent.*` 除子会话通过 `"parent"` 调用 `agent.send` 外，其余操作仅限调用方自己派生的子会话以及模型经 `praxis.fork` 创建的分叉会话（操作他人子会话返回 `denied`）。

子会话继承父会话的工作区、项目信任状态、模型凭据、默认执行配置、`[sandbox]` 策略与当前模式（父会话处于 `plan` 模式时，子会话同样以 `plan` 模式启动），以及父会话创建时记录的显式配置文件路径（`--config` 或 `PRAXIS_CONFIG`），不会在派生时意外退回用户默认配置。全局 `[agents].max_running`（默认不限）限制整个 Daemon（或 `--foreground` 单进程）内同时运行中的子会话总数，超出时 `spawn` 返回 `limit`（脱离运行的未结束子会话同样占用名额）。子会话的用量按各自产生的模型请求独立记账，并在统计父会话时逐级汇总。

默认情况下，子会话与父会话共享同一工作区文件系统；每个会话的撤销快照只覆盖各自实际执行的写入范围，父会话的 `/revert` 不会还原某个子会话修改的文件，需在该子会话中单独执行撤销。多个子会话并发修改同一份文件时会发生覆盖；需要文件级隔离时，可使用 `spawn(..., worktree=True)` 为子会话创建独立 git worktree（见 [Orchestration Worktree](orchestration.md#worktree)）。该 worktree 与主检出属于同一个 `project`（git common dir 设了 `core.worktree` 时按它解析，否则取公共目录上级），共用项目信任、会话列表过滤与远程放行策略。派生检查在创建 worktree 之前完成上限、深度与组归属校验；若建立中途在开始首轮前失败或被拒，系统在放弃会话的同时清理创建的 worktree 目录及其分支。

## 宿主请求

| 请求 | 参数 | 结果 |
| --- | --- | --- |
| `agent.spawn` | `prompt`、`name`、`model`、`effort`、`profile`、`detach`、`notify`、`worktree`、`group` | `{session_id}`。`profile` 指定外部 ACP profile；`group` 省略时加入调用方所在组 |
| `agent.list` | 无 | `[{session_id, name, status, turn_id, usage}]` |
| `agent.status` | `session_id` | `{session_id, name, status, turn_id, usage}` |
| `agent.wait` | `session_ids`、`any`、`timeout`（毫秒，可选） | `{finished, timed_out}`，`finished` 含 `{session_id, status, text, reason, data?}` |
| `agent.events` | `session_id`、`after` | 流式推送 `{"event": ...}` 直至断开 |
| `agent.send` | `session_id`、`turn_id?`、`text`、`how`、`notify` | `{session_id, seq, duplicate, state, turn_id, replaced_by}` |
| `agent.cancel` | `session_id`、`turn_id?` | `{}` |

省略 `notify` 使用自动提醒。成功等待或通过 `summary()`、`history()`、`report()` 读取 `turn_finished`，会取消该发送方对应回合尚未交付的自动提醒，但不推进用户的 `read_through`。子会话向父会话发送的普通 `queue` 消息和成功完成后的自动摘要只保留在收件箱，`session/pending` 返回 `retained=true`，不计入待交付，也不会触发模型回合。父会话显式设置 `notify=true` 可在子任务结束时唤醒。未读时生成至多 240 字的答复预览（优先使用 `report.submit` / `submit_report(summary, *, validation: str | None = None, blockers: str | None = None, data: Any = None)` 记录的最后一次交接；结构化 `data` 一并保存于 `agent_report` 供 `report()`、`agent/wait` 读取，另有 `publish(..., data=...)` 支持在发布结果时附带结构化负载），失败和待决定事项照常提醒。显式 `true` 始终回传全文，`false` 静默。子会话通过 `session_id = "parent"` 向父会话发送消息。在 Daemon JSON-RPC 层，`agent/*`、`session/peers`、`session/peerStatus`、`session/peerHistory`、`session/callOutput`、`session/inbox`、`session/send`、`session/ask`、`session/questionReply`、`session/events`、`session/peerCancel`、`session/peerControl` 与 `session/watch` 等宿主代理方法均启用 `deny_unknown_fields` 拒绝多余字段（包括禁止传入 `origin`）。

## Daemon 职责与视图整合

子会话作为正常行写入 Daemon 状态库，由单写者驱动并与宿主保持连接。Daemon 负责校验 `max_running` 与 `max_wake_depth`、在父回合结束时回收未脱离子会话、按调用令牌填写消息来源、并依据已提交事件服务 `wait` 与 `events`。`praxis sessions`（`sessions/list`）默认按所在 `project` 过滤并列出顶层会话；加 `--all` 时列出所有项目，并将子会话以两空格缩进排列在对应父会话下方。在宿主转发时，调用方标识置于 `session_id`，操作目标置于 `target`。

## 会话之间

用户在多个终端或看板打开的不同会话之间也遵守同一套通信、控制与限制模型。

### 跨会话能力与一次回调

调用方在其有权访问的会话范围内可执行 `session.send`（`how` 取 `queue`、`steer`、`redirect`、`inject`，默认 `queue`）、`session.cancel` 与 `session.control`（支持 `set_model`、`set_effort`、`fold`、`unfold`、`pin`、`unpin`；不支持 `redirect` 与 `revert`）。`session.send` 与 `agent.spawn` 的自动通知和 `notify=true` 都会在 `notifies` 表中登记一次性回合绑定回调，不占用持续性 `watches` 配额；仅当本次投递开启或绑定目标回合时生效（进入 `retained` 或空闲状态下以 `how="inject"` 缓存而未开启回合则不登记，排在当前忙碌回合后面也不会错绑到前一个正在跑的回合）。

### 防止循环

为避免会话间相互消息造成无限唤醒连锁，Daemon 在跨会话投递与派生时执行三项节奏控制。

唤醒深度受 `[agents].max_wake_depth`（默认不限）约束：用户回合深度为 `0`，深度 `d` 的回合发出的消息或派生的子会话启动的回合深度为 `d+1`；由 `notify` 与 `watch` 回调唤醒的回合保持登记该回调时的原始深度而不继续累加。到达上限时，`spawn` 直接报错拒绝（`max_wake_depth N reached`），`queue` 与 `redirect` 改为以 `retained` 留下而不启动新回合（直到用户通过终端或远程渠道接手投递使深度归 `0`）。深度记录于 `turn_started.depth`。

无人值守上限 `[agents].max_unattended_wakes`（默认不限）统计自上次用户向该会话发消息以来由其他会话或回调开启的回合总数（`queue` 排在运行回合后与 `steer` 不重复计次）。达到上限后，新的跨会话消息以 `retained` 存入收件箱并写入 `unattended_limit` 生命周期事件（正文为 `"已达无人值守上限"`）；用户再次通过本地或远程渠道发消息时计数清零。

同一发送回合向同一目标以相同 `how` 发送相同文本且前一条尚未送达时只写入第一条，后续返回原 `seq` 与 `duplicate: true`。目标正在等待 `decision` 时，`steer` 与 `redirect` 挂起至待决定事项解决后再按原意图交付；用户手动执行 `cancel`（非模型调用 `session.cancel`）时，未交付的跨会话待办全部转为 `retained` 以避免打断后又被残留消息自动拉起（用户自己的 `redirect` 除外）。

### 寻址与持续回调 `watches`

用户可通过 `/name` 或 `praxis session <ID> name <NAME>` 为会话设置 Daemon 内全局唯一的名称（回合内 `PRAXIS_HOST` 下拒绝 `praxis session <ID> name` 修改名称，避免运行中脚本修改协作标识）。引用会话按以下优先级解析：完整 UUID、全局唯一名称、至少 6 位的 UUID 唯一前缀（多匹配时报错拒绝猜测）。

`watch` 用于在空闲或断开后让 Daemon 持续代为监听目标会话的状态或对象事件：

```python
await praxis.session("builder").watch(on=["turn_finished", "turn_failed"], wake=True, once=True)
wid = await praxis.self.watch(on=["job_exited"], source_id=job.id, prompt="检查作业输出", wake=True, once=True)
await praxis.session("worker").watch(on=["agent_report"], wake=False, inject=True)
items = await praxis.watches()
await praxis.self.unwatch(wid)  # 只取消该订阅，不停止原作业
```

触发条件支持两类：旧版会话事件 `turn_finished`、`turn_failed`、`decision_opened`，以及 W2 对象事件 `job_exited`、`agent_report`、`result_published`。`session_watch_op` 按是否含 W2 事件或传入非空 `source_id`/`prompt` 划分语义：

- **旧版配对语义（`scoped=false`）**：仅包含 `turn_finished`/`turn_failed`/`decision_opened` 且未指定非空 `source_id`、`prompt` 时，新订阅替换同一对 `(holder, target)` 上既有的 `scoped=0` 回调。
- **W2 作用域语义（`scoped=true`）**：包含 `job_exited`/`agent_report`/`result_published`，或传入非空 `source_id`/`prompt` 时，创建独立订阅行，不覆盖其他旧版或作用域订阅。`source_id` 分别匹配 `job_exited`/`result_published` 的 `payload.id`、`agent_report` 的 `payload.turn_id` 或 `event.turn`、`decision_opened` 的 `payload.decision_id` 以及 `turn_finished`/`turn_failed` 的 `event.turn`。

投递由 Daemon 统一执行：旧版回调在目标回合释放写锁后投递摘要（`turn_finished` 附答复全文；`wake=False` 发 `steer`，`wake=True` 发 `queue` 并计入无人值守计数）。W2 作用域回调由 `dispatch_scoped_watches` 扫描已提交事件，分三条投递分支：

- **`wake=True`**：以原设置深度 `setter_depth` 排队 `how="queue"` 消息（`callback=true`、`notify=false`），正文带 `prompt`（若有）与事件摘要。
  - **J2+W2 共享 `job:<id>` 投递**：当 `event.kind == "job_exited"`、订阅者是作业所属会话（`holder == target`）且作业本身设了 `wake=True` 并以 `succeeded`/`failed` 自然退出时，W2 订阅与 J2 自动作业唤醒共用 `from="job:<id>"` 与 `wake_in_flight` 去重锁；`job_wake_text` 通过 `matching_w2_job_prompts` 把匹配的 W2 `prompt` 拼在唤醒消息前，避免同一作业退出唤醒两次并保留自定义 `prompt`。
  - **手动停止作业的唤醒抑制**：当 `event.kind == "job_exited"`、`holder == target` 且 `event.payload["state"] == "stopped"` 时，不再通过 `wake=True` 唤醒所属会话；若该订阅同时设了 `once=True` 且带 `source_id`，立即删除该订阅，否则只推进游标（使不带 `source_id` 的 `once=True` 订阅继续监听后续作业）。`wake=False` 的订阅与其他会话（`holder != target`）的订阅仍正常触发。
- **`wake=False, inject=True`**：以 `from="watch:<watch_id>:<event_cursor>"` 通过 `how="inject"` 投递（按已落盘事件去重）；目标回合活跃且可接收时内联插入，目标空闲时写入待注入上下文而不唤醒新回合。
- **`wake=False, inject=False`**：只向持有者历史写入可回放的 `session_notice`（`turn_id="watch"`、`level="info"`、`from="watch:<watch_id>"`），不唤醒、不 `steer`、不请求模型。

持久回调保存在状态库 `watches` 表中并随会话删除一并清除；`once=True` 只在投递成功后移除（上述所属会话带 `source_id` 的手动停止作业分支除外），投递失败时保留而不影响目标回合结算。宿主 `Session.unwatch(watch_id)` 按 UUID 删除单个订阅且**不会停止原作业**；省略 `watch_id` 时只清理 `(holder, target)` 上 `scoped=0` 的旧版订阅（`history::clear_watch`）。`praxis.watches()` 调用 `session.watches`（RPC `session/watches`）返回当前会话已登记订阅的列表。

### 跨会话宿主请求与实现细节

| 宿主请求 | 参数 | 结果与约束 |
| --- | --- | --- |
| `session.list` | 无 | `[{session_id, name, parent, status}]` |
| `session.status`、`session.events` | `session`、`after?` | 查询实时状态或流式订阅已提交事件 |
| `session.history` | `session`、`after?`、`before?`、`limit`、`calls`、`view?`、`failed?`、`turn_id?`、`full?`、`diff?` | 分页读取对端历史事件、调用列表或 `worktree`/`recap`/`compactions`/`diff` 视图 |
| `session.callOutput` | `session_id`、`seq`、`offset?`、`contains?`、`limit?`、`tail?` | 按 `seq` 分页或定位读取对端历史执行输出 |
| `session.inbox` | `session`、`operation`（`list`/`edit`/`move`/`remove`） | 管理自己发往目标会话的待交付排队消息 |
| `session.send` | `session`、`turn_id?`、`text`、`how`、`notify` | `{session_id, seq, duplicate, state, turn_id, replaced_by}` |
| `session.delivery` | `session`、`seq`、`cancel` | 查询或撤回自己发送的消息（`inbox/delivery` / `session/cancelDelivery`），见 `Delivery` |
| `session.ask` | `session`、`text`、`timeout`（毫秒） | 流式等待对方回答或回合终止，见 [提问](orchestration.md#提问) |
| `session.reply` | `question_id`、`text` | 对应 RPC `session/questionReply` |
| `session.control` | `session`、`control` | 返回控制报告 |
| `session.cancel` | `session`、`turn_id?` | 取消对方活动回合（指定 `turn_id` 时只取消该回合） |
| `session.watch`、`session.unwatch`、`session.watches` | `session`、`on`、`wake`、`once`、`source_id?`、`prompt?`、`inject?`；`unwatch` 传 `watch` 或 `session` | 注册、按 ID 或旧版目标移除、列出持久化回调 |
| `goal.block` | `reason`、`category?` | 写入 `goal_blocked` 标记当前目标受外部阻塞并停止 `/auto` 自动推进 |
| `group.*` | `get`/`add`/`members`/`send`/`wait`/`cancel` | 组协作请求，见 [组](orchestration.md#组) |

Python 库以 `praxis.session(ref)` 构造 `Session` 句柄（`Agent` 继承自 `Session` 并只多出 `wait()` 方法）；用户侧可通过 `/watches`、`praxis session <ID> watches`、`unwatch <WATCH_ID>` 管理回调。

子会话首次收到的委派任务也标明父会话来源。Daemon 在 `turn_started` 记录 `from` 与 `from_name`，TUI 状态行随之显示 `由 <来源> 唤醒`。无 Daemon 托管的 `--foreground` 进程只覆盖当前进程内直接派生的子会话（允许向 `parent` 发 `steer`/`queue` 写入收件箱，`redirect`、`watch`、`unwatch`、`watches`、`control`、`ask`、`reply` 与 `group.*` 均返回 `invalid`，不执行深度与无人值守计数）。

## 不做的事

不提供内置任务 DAG、角色定义或调度框架，不允许多层嵌套派生，也不跨会话向终端注入或模拟按键——所有协作只通过结构体消息、回调、提问与组原语完成。

## 派生外部 ACP 子智能体

原生会话可通过 `praxis.spawn(..., profile="<name>")`、`praxis.delegate(..., profile="<name>")` 或 `praxis host agent spawn --profile <name>` 派生命名 ACP 子会话（需要运行中的 Daemon）。ACP 子会话与原生子会话共享完全一致的 `session_id`、昵称、`parent_session`、可选 `worktree`、`agent.list`/`status`/`wait`/`send`/`events`、watch 与 handoff 语义，并在 `sessions/list`、`agent/list` 与 `session/show` 中携带 `backend = "acp"` 和 `backend_profile`。
