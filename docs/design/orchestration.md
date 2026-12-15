# Orchestration · 像 orca 一样协调多个会话

[设计哲学](SPEC.md) · [Agents](agents.md) · [Python 库](python.md) · [TUI](tui.md) · [Daemon](daemon.md)

Praxis 的 Daemon 持有所有会话，TUI 能看到每个会话的事件，模型能用 Python 派生、发消息和等待。它已经相当于内置了 orca、Rex 或 herdr 这类多智能体终端，而且会话是结构化的，不需要读屏幕或模拟按键。

本文在 [Agents](agents.md) 的派生、消息、回调与节奏限制之上，补齐 orca 用户熟悉的四项能力：每个 worker 一个 worktree、提问并等待回答、分组与组地址、多会话同屏。这些都是模型和用户可以选用的工具，运行时不规定谁当协调者，也不规定任务怎样拆分。

| orca | Praxis |
| --- | --- |
| `worker-start --worktree new-child` | `praxis.spawn(..., worktree=True)` |
| `send` | `praxis.session(x).send(text)` |
| `ask` | `praxis.session(x).ask(question)` |
| `worker_done` 与唤醒协调者 | `spawn` 和 `send` 默认 `notify=True`，目标回合结束时唤醒发送方 |
| Run、`@all`、`@idle` | 组与组地址 |
| 终端界面 | TUI 看板 |

## Worktree

`spawn(prompt, worktree=True)` 让子智能体在独立的 git worktree 里工作，与父会话及其他子智能体互不覆盖文件。

- Daemon 在 `state/worktrees/<子会话 ID>` 执行 `git worktree add`，新建分支 `praxis/<名字或 ID 前 8 位>`，起点是父工作区当前的 `HEAD`。父工作区里未提交的修改不会带过去；需要时，父会话先提交。
- 子会话以该 worktree 为工作区，与主检出属于同一个 project，因此沿用主检出的信任。模型和执行设置仍从父会话继承。它的撤销记录只覆盖这个 worktree。
- 子智能体结束时，通知里带上分支名和相对起点的提交数。合并由父会话的模型或用户用 git 完成，例如 `git merge praxis/rev`。Daemon 不自动合并。
- `praxis session <ID> worktree remove` 删除 worktree，对应 RPC `session/worktreeRemove`。worktree 有未提交的修改，或分支有未合并到父工作区 `HEAD` 的提交时拒绝，加 `--force` 才删除。分支保留。
- 父工作区不是 git 仓库时，`worktree=True` 返回 `invalid`。

## 提问

`ask` 向另一个会话提一个问题，并在当前代码块里等待回答。它与 `send` 的区别是：回答直接回到提问的调用处，不必等对方整轮结束后再从通知里取。

```python
answer = await praxis.session("builder").ask("发布包现在用哪种签名方式？", timeout=300)
```

- 问题以 `queue` 投递，信封里带 `kind="question"` 和 `question_id`。对方的模型用 `await praxis.reply(question_id, text)` 回答。对方回合结束仍未回答时，它的最终答复就是回答。
- 提问方的 `ask` 收到回答后返回文本。超时抛出 `TimeoutError`，问题仍然有效；之后到达的回答以 `queue` 投递到提问方的收件箱，与 `notify` 的结果一样。
- 唤醒深度：问题使对方深度加 1，回答回到提问方原来的深度。
- 一个问题只接受第一次回答，之后的 `reply` 返回 `already_resolved`。
- 宿主请求 `session.reply` 对应 RPC `session/questionReply`。`session/reply` 仍是查询最后一条答复。

## 组

组把一批会话归在一起，对应 orca 的 Run。它是组地址的作用域，也是查看和停止的单位。

- `praxis.group(name)` 取得或创建一个组，创建者是调用方会话；用户也可以用 `praxis group <name> create` 创建。组名在 Daemon 内全局唯一。
- 一个会话最多属于一个组。`spawn` 的子智能体默认加入父会话所在的组，也可以用 `spawn(..., group="name")` 指定。`group.add(session)` 把已有会话加入组。
- 组地址只在组内有效，发送方必须是组成员或创建者：

| 地址 | 含义 |
| --- | --- |
| `@all` | 组内除发送方以外的所有会话 |
| `@idle` | 组内当前没有活动回合的会话 |
| `@running` | 组内当前有活动回合的会话 |
| `@<组名>` | 与 `@all` 相同 |

```python
team = await praxis.group("release")
a = await praxis.spawn("比较两次打包输出", name="cmp", group="release", worktree=True)
b = await praxis.spawn("核对调试符号", name="sym", group="release")
await team.send("构建机换成了 arm64", to="@running", how="steer")
done = await team.wait(any=False)
```

- `group.send(text, to, how)` 按地址展开后逐个发送，每个目标各自遵守 [Agents](agents.md#会话之间) 的节奏限制。
- `group.members()` 返回成员及状态，`group.wait(any=...)` 等待成员当前回合结束，`group.cancel()` 取消所有成员的活动回合。
- 用户侧：`praxis groups` 列出组；`praxis group <name> show|send|cancel` 查看、发消息、整组取消。

组只是一个名字和一份成员表，不带任务、依赖或调度逻辑。

## 标签页

TUI 可以同时打开多个会话，每个会话一个标签页，类似 OpenCode。标签栏占底部区最上面一行，例如 `1 praxis  2 release/cmp ●  3 sym ✓  4 builder ?`。

- 每个标签页有自己的草稿、待交付区、弹窗栈和 `attach` 连接。后台标签页继续接收事件，不丢进度。
- 标签上的标记：`●` 运行中，`?` 等待决定，`✓` 有未查看的完成，`!` 失败。切到该标签后，`✓` 和 `!` 清除。
- 终端回滚区一次只装一个会话的历史。切换标签时，TUI 清除屏幕与回滚区，按当前宽度重新写出目标会话的记录，和宽度变化时的重排是同一段代码。
- `Alt+1` 到 `Alt+9` 跳到对应标签，`Alt+←`、`Alt+→` 切换到相邻标签。`/new` 在新标签页里开始一个空会话，`/close` 或 `Alt+W` 关闭当前标签页。关闭只是不再显示，会话及其活动回合照常在 Daemon 中继续。
- 会话选择器（Ctrl+P）和看板里按 Enter，如果该会话已有标签页就切过去，否则新开一个。
- 打开的标签页列表保存在状态目录 `tui-tabs/` 下，按 project 区分。主检出和它的 worktree 共用同一份。下次在同一 project 打开 TUI 时恢复这些标签页。

## 看板

标签页一次只显示一个会话。看板用来同时看多个会话，类似 herdr 或 orca 的总览。

- `Ctrl+G` 或 `/board` 打开看板，进入备用屏幕，Esc 返回主界面。
- 左栏按组分区，组内按父子关系缩进，未分组的会话在最后。每行显示名字、状态（运行中、等待决定、空闲、失败、已达无人值守上限）、当前动作（例如“执行 Python · 12s”）、唤醒深度和无人值守计数。状态由 `watch` 实时更新。
- 右栏显示选中会话的实时进展：对它 `attach`，按右栏宽度渲染最近的记录。
- Tab 切换为分格模式，最多同时显示 4 个会话的实时进展，空格勾选要显示的会话。
- 在看板里，Enter 在标签页中打开选中会话；`m` 输入一条消息以 `queue` 发给它，`s` 以 `steer` 发给它，`x` 取消它的活动回合，`a` 回答它的待决定事项。

## 宿主请求与命令

| 宿主请求 | 参数 |
| --- | --- |
| `agent.spawn` | 新增 `worktree`、`group` |
| `session.ask` | `session`、`text`、`timeout`，流式返回直到回答 |
| `session.reply` | `question_id`、`text` |
| `group.get`、`group.add`、`group.members` | `name`、`session` |
| `group.send` | `name`、`to`、`text`、`how`、`notify` |
| `group.wait`、`group.cancel` | `name`、`any`、`timeout` |

`watch` 增加事件 `question_asked`、`question_answered`、`group_changed`。
