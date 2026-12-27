# Orchestration · 像 orca 一样协调多个会话

[设计哲学](SPEC.md) · [Agents](agents.md) · [Python 库](python.md) · [TUI](tui.md) · [Daemon](daemon.md)

Praxis 的 Daemon 持有所有会话，TUI 能够同时观测全部进度，模型也能在 Python 里直接派生、发消息和等待多个会话。这使得多会话协作无需依赖屏幕抓取或向终端模拟按键，结构化的事件与状态机就已经覆盖了 orca、Rex 或 herdr 的核心协作工作流。

本文在 [Agents](agents.md) 的派生、消息与节奏约束之上，补充四项直接服务多会话并行开发的原语：独立工作区（git worktree）、会话间提问（`ask`/`reply`）、命名组与组地址、多标签页与看板。运行时仍只提供工具而不指定固定协调者或任务拆分方式。

| orca | Praxis |
| --- | --- |
| `worker-start --worktree new-child` | `praxis.spawn(..., worktree=True)` |
| `send` | `praxis.session(x).send(text)` |
| `ask` | `praxis.session(x).ask(question)` |
| `worker_done` 与唤醒协调者 | 子代理成功时默认保留未读摘要。需要完成后启动父回合时用 `notify=True`，仅记录结果可用 `submit_report` |
| Run、`@all`、`@idle` | 组与组地址 |
| 终端界面 | TUI 看板 |

父回合可以用 `await child.wait()` 主动收取结果。子代理以 `queue` 向自己的父会话回报进度时，消息保留在收件箱，不会打断当前工作。需要用户决策时使用[提问](#提问)或审批。详见[自动提醒与回调](agents.md)。

## Worktree

`spawn(prompt, worktree=True)` 让子会话在独立的 git worktree 里修改文件，避免多个并行子会话彼此覆盖工作区改动。Daemon 先校验 `max_running`、`max_wake_depth` 与所属组，再在 `state/worktrees/<子会话 ID>` 基于父工作区当前 `HEAD` 创建分支 `praxis/<传入的名字、否则绰号、再否则 ID 前 8 位>`。Daemon 为 worktree 运行的 git 命令一律不执行仓库里的 hook 与 fsmonitor：仓库文件是模型可写的，不能借它们在 sandbox 外启动程序。未提交的父工作区改动不会带入新目录，父工作区非 git 仓库时返回 `invalid`。若派生过程中在首个回合启动前失败或被拒，系统在放弃子会话时一并清理新建 worktree 目录及其 Git 分支。

子会话以该 worktree 为实际 `workspace`，同时与主检出共用同一个 `project`（git common dir 设了 `core.worktree` 时按它解析，否则取公共目录上级），因此自动沿用主检出的项目信任；模型、执行设置与显式 `--config` 路径均继承自父会话，撤销快照也只覆盖该 worktree。

子会话完成回合时，回传通知附带分支名与相对起点的提交数量，由父会话或用户决定如何合入（Daemon 不自动合并）。`await session.worktree()`（调用 `session.history` 的 `view="worktree"`，Daemon 另暴露 `Read` 权限的 `session/worktree` RPC）返回 `{session_id, parent, project, workspace, branch, head, base, unmerged, dirty, status, changes, jobs}`，其中 `jobs` 列出当前 `cwd` 位于该 worktree 下且状态为 `starting` 或 `running` 的持久作业。用户可执行 `praxis session <ID> worktree remove`（对应 RPC `session/worktreeRemove`）清理目录：若该子会话正有活动回合或撤销操作，或 `worktree::occupants` 检测到仍有 `starting`/`running` 的持久作业占用该目录，请求返回 `busy` 拒绝删除；若存在未提交修改或相对父工作区 `HEAD` 未合并的提交，须加 `--force` 才移除。移除后 Git 分支继续保留，会话记录将 `workspace` 指回父工作区并保留历史只读查询，对其再次发起回合、排队或跨会话发消息则返回 `invalid`。

## 提问

`ask` 让调用方直接阻塞等待目标会话回答单个具体问题，不必像 `send` 那样等待对方完整回合结束再通过收件箱异步取回通知：

```python
answer = await praxis.session("builder").ask("发布包现在用哪种签名方式？", timeout=300)
```

问题作为带 `kind="question"` 与小写连字符 UUID 格式 `question_id` 的 `queue` 消息投入目标收件箱。被提问方的模型在回合内调用 `await praxis.reply(question_id, text)` 作答（对应宿主请求 `session.reply` 与 RPC `session/questionReply`，区别于查询最后一条答复的 `session/reply`）；若目标在未调用 `reply` 前先结束了回合，它的最终答复文本（或失败/取消时的原因文本）自动作为回答交付，使提问方立刻结束等待。

提问方的 `ask` 在唤醒深度上使目标回合深度加 1，而回答返回不增加深度；一个问题只接受第一次有效回答，二次 `reply` 返回 `already_resolved`。超时未达时 `ask` 抛出 `TimeoutError` 但保留有效问题，后续回答转而经 `queue` 进入提问方收件箱。相反，如果问题投递时因对方达到唤醒深度上限、无人值守上限或正处于暂停态而直接进入 `retained`，Daemon 不会让调用方干等超时，而是立即删除孤立问题记录并返回 `limit` 或 `busy`。

## 组

组对应 orca 的 Run，把相关会话组织为单一名字与成员集合，用作批量查看、广播与同步等待的作用域。`await praxis.group(name)` 获取或新建指定全局唯一名称的组（以调用方为创建者），也可从 CLI 用 `praxis group <name> create` 创建；`spawn` 的子会话默认加入调用方当前所在组，也可显式传 `group="name"`，已有会话可通过 `group.add(session)` 移入（每个会话最多属于一个组）。

组内广播支持四类群组地址，发送方必须是成员或组创建者：

| 地址 | 含义 |
| --- | --- |
| `@all` | 组内除发送方以外的所有会话 |
| `@idle` | 组内当前空闲的成员会话 |
| `@running` | 组内当前正在执行回合的成员会话 |
| `@<组名>` | 与 `@all` 相同 |

```python
team = await praxis.group("release")
a = await praxis.spawn("比较两次打包输出", name="cmp", group="release", worktree=True)
b = await praxis.spawn("核对调试符号", name="sym", group="release")
await team.send("构建机换成了 arm64", to="@running", how="steer")
done = await team.wait(any=False)
```

`group.send` 按展开后的目标逐一发送并各自遵守 [Agents](agents.md#防止循环) 的防循环规则；`group.members()` 返回成员状态列表；`group.wait(any=...)` 等待除调用方以外全员空闲（`any=False`）或任一正在运行的成员完成（`any=True`）；`group.cancel()` 取消其余成员的活动回合，不影响各成员的暂停状态并跳过已结束的成员。用户侧提供 `praxis groups` 与 `praxis group <name> show | send | cancel`。

经远程渠道访问已存在组时，Daemon 要求组内**全部成员**所属 `project` 均已对调用来源放行（读、等待要求 `read` 权限，变更与发送要求 `control` 权限；远程 `group/add` 另须目标成员 `project` 放行，远程 `group/send` 另须提供非空调用方 `session_id`）。空组不包含任何受限会话，在 `group/list` 中对远程来源保持可见。组本身只记录名字与成员关系，不内置任务图或调度策略。

## 标签页

TUI 支持在同一窗口以多标签页并行开启多个会话，标签栏位于底部区首行（如 `1 mango-otter  2 release/cmp ●  3 sym ✓  4 builder ?`）。标签文字是会话绰号；没有绰号时用首条用户消息，再没有则是「新会话」，窄屏仍截短。每个标签各自维护未提交草稿、收件箱列表、弹窗栈与 `session/subscribe` 连接，切到后台的标签页持续接收事件。状态角标区分运行中（`●`）、等待人工决定（`?`）、有未读完成（`✓`）和失败（`!`），切换回该标签后清除 `✓` 与 `!`。

因为终端原生回滚区一次只承载一个会话的历史文本，切换标签时 TUI 复用与窗口宽度重排相同的路径重绘屏幕与回滚区。按 `Ctrl+X` 再按 `1`..`9`、`h`、`l` 切换标签页（也可用 `Ctrl+Tab` / `Ctrl+Shift+Tab` 与保留的 `Alt+1`..`Alt+9`、`Alt+←`、`Alt+→`）；`/new` 或 `Ctrl+X n` 在新标签开启空会话；`/close`、`Ctrl+X w` 或 `Alt+W` 关闭当前标签而不影响 Daemon 中运行的后台回合；在 `Ctrl+P` 会话选择器或 `Ctrl+G` 看板按 `Enter` 会切换到已有标签或打开新标签。已打开的标签页索引保存在 `<state_dir>/tui-tabs/` 下，按 `(remote_host, project)` 隔离保存，使 git 主检出与下属 worktree 共享同一组恢复标签。

## 看板

当同时跟进多个会话时，`Ctrl+G` 或 `/board` 进入备用屏幕看板总览同一 `project` 下的全部会话。左栏按组分区并在组内按父子关系缩进（无分组会话排在最后），结合 `events/watch` 实时更新每行的名字、当前状态（等待决定、执行语言与耗时、生成中、等待模型、运行中、已达无人值守上限、失败或空闲）、唤醒深度、无人值守计数、待交付数与子会话计数。

右栏默认追踪选中会话的实时进度（调用 `session/subscribe` 并按右栏宽度格式化记录）；按 `Tab` 切换到分格模式后可用 `Space` 勾选最多 4 个会话并排观察。在看板中可直接按 `Enter` 于标签页打开、`m` 排队发消息、`s` 发送 `steer` 补充、`x` 取消活动回合、`a` 应答当前待决定事项，按 `Esc` 返回主界面。

## 可恢复双 Agent 工作流示例（`praxis-workflow`）

内置技能 `praxis-workflow`（源文件 [`src/skills/builtin/praxis-workflow/SKILL.md`](../../src/skills/builtin/praxis-workflow/SKILL.md) 与 [`review.py`](../../src/skills/builtin/praxis-workflow/review.py)）展示如何仅用现有原语在父会话 Python 解释器中组合可跨回合恢复的协作审查，不增加运行时 DAG 引擎。

`review(folder, *, task=None, roles=None, goal=None, check=None, comparison=None, questions=())` 在原 Daemon 父会话中单写者执行，通过写入 `.tmp` 后 `replace` 的方式把进度原子落盘到 `<folder>/progress.json`（恢复时校验 `owner == praxis.self.id` 与 `task` 一致；解释器重启后需重新加载定义）：

1. **派发**：创建唯一组 `review-<12 位 hex>`，对两个角色逐个先写入 `"session": None` 再调用 `praxis.spawn(..., group=group.name, detach=True, notify=False)` 并回填 `peer.id`。若派发中断留下 `None`，恢复时报错要求先核对 `await group.members()` 再继续，避免重复派生。
2. **等待与取证**：确认每个子会话的原 `turn_id` 后通过 `group.wait(any=True)` 等待结束，拉取 `peer.report(turn_id=turn)` 与 `peer.calls(turn_id=turn, limit=5)`（若 `report.validation` 为空且有 `outputId`，补读 `(await call.output.tail(20)).lines`），保存为 `report-1.json` 与 `report-2.json`。子会话可在回合内通过 `praxis.report.submit(..., data=...)` 附带可选结构化 `data`（由 `agent/wait` 在 `finished[].data` 与 `report().data` 一并回传），或在遇到外部缺凭据、人工审批等硬阻塞时调用 `praxis.goal.block(reason, category=...)` 写入 `goal_blocked` 并停止 `/auto` 继续推进。
3. **验证作业**：传入 `check` 时先写 `"job": None`，再调用 `praxis.jobs.start(check, name=group.name)` 并保存 `job.id`，通过 `job.wait()` 与 `job.read(tail_bytes=4096)` 收集输出写入 `verification.json`；若记录为 `None`，恢复时要求先用 `praxis.jobs.list()` 核对同名作业。
4. **发布结果**：传入 `comparison` 时先写 `"result": None`，再调用 `praxis.publish(state["goal"], text=text, files=[report-1.json, report-2.json, verification.json], data=...)` 并保存回执 `{id, session, turn, artifacts, data}`（`data` 为可选结构化负载）。已完成时再次调用 `await review(folder)` 直接返回该回执；若中断在 `"result": None`，报错提示先检查父会话已发布结果，避免重复发布。

## 宿主请求与命令

| 宿主请求 | 参数 | 说明 |
| --- | --- | --- |
| `agent.spawn` | `prompt`、`name?`、`model?`、`effort?`、`profile?`、`detach?`、`notify?`、`worktree?`、`group?` | 开启子会话，`profile` 支持外部 ACP profile，`worktree`/`group` 支持工作区隔离与入组 |
| `session.send` | `session`、`turn_id?`、`text`、`how`、`notify?` | 向会话投递 `queue`/`steer`/`redirect`/`inject`（`inject` 对应 `inbox/inject`，空闲时不唤醒并持久化待注入上下文） |
| `session.watch` | `session`、`on`、`wake?`、`once?`、`source_id?`、`prompt?`、`inject?` | 持久化事件订阅；W2 订阅支持 `wake=False, inject=True` 写入待注入上下文而不唤醒 |
| `session.ask` | `session`、`text`、`timeout?` | 阻塞等待对方回答并流式推送直到终结 |
| `session.reply` | `question_id`、`text` | 对应 RPC `session/questionReply` |
| `report.submit`、`publish` | `summary`/`title`、`validation?`/`text?`、`blockers?`/`files?`、`data?` | 提交交接报告或发布成果，可选附带结构化 `data`（`agent/wait` 同步透传 `latest_report_data`） |
| `goal.block` | `reason`、`category?` | 发出 `goal_blocked` 阻塞信号并停止 `/auto` 自动推进，直到收到人类消息或目标变更 |
| `group.get`、`group.add`、`group.members` | `name`、`session?` | 获取/建组、加成员、查询成员 |
| `group.send`、`group.wait`、`group.cancel` | `name`、`to?`、`text?`、`how?`、`notify?`、`any?`、`timeout?` | 组播消息、等待成员回合结束或整组取消 |

配合 `events/watch` 对 `question_asked`、`question_answered` 与 `group_changed` 的实时广播，看板与外部 Bridge 可以同步感知提问、入组和成员变更。
