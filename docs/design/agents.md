# Agents · 派生、通信与控制

[设计哲学](SPEC.md) · [Core](core.md) · [Daemon](daemon.md) · [Python 库](python.md)

今天的委派是同步的：`praxis host delegate` 在执行内部起一个线程运行子会话，等它结束才返回答复。父程序不能同时做别的事，不能中途补充要求或单独取消某个子会话；子会话也不在 Daemon 里，用户无法从终端看到它在做什么。

本设计让模型用程序管理多个子智能体，也让用户分别打开的几个会话互相通信和控制，同时不引入固定的团队结构。运行时只提供几件事：派生、等待、发消息、控制、回调。谁做协调者、何时并发、怎样汇总，由模型写在 Python 里，见“委派也是函数”。没有频道、计划板、角色或调度器。

## 智能体就是会话

子智能体是一个普通会话，带有所有者（父会话）和可选的名字。它有自己的历史、解释器、收件箱和撤销记录，Daemon 用管理其他会话的方式管理它。所以用户可以 `attach` 一个子智能体跟随进度，用 `steer` 补充要求，用 `cancel` 停止它，用 `revert` 撤销它的写入，不需要新的命令。

名字在 Daemon 内全局唯一，只作为句柄，便于模型和用户辨认。运行时不解释名字的含义。`spawn` 时重名则拒绝。没有名字的会话可以同时有很多个。

会话表增加 `name` 列，沿用已有的 `parent_session`。父会话历史里的 `delegation_started` 改名为 `agent_spawned`，带 `childSessionId`、`name` 和 `detached`。

## 生命周期与归属

子智能体的运行默认归属派生它的父回合。父回合结束、被取消或失败时，仍在运行的子智能体回合被取消，原因记为“所有者回合已结束”。这符合“资源有明确归属，作用域结束时回收副作用”。

`spawn(..., detach=True)` 把子智能体的运行交给 Daemon。父回合结束后，它继续运行到自己的回合结束。用户和父会话都可以随后取消它。

无论是否脱离，子智能体的回合结束后会话本身保留，进入空闲状态。所有者可以再给它发消息开始新回合，复用它已有的上下文和解释器状态。

子智能体内部不能再派生子智能体。这沿用今天“禁止嵌套委派”的限制，派生树只有一层。

`--foreground` 模式下没有 Daemon。子智能体在当前进程内运行，与父回合同生共死，`detach=True` 返回 `invalid` 错误。

## 等待与结果

`spawn` 在 Daemon 受理后立即返回会话 ID，不等待模型开始工作。

`wait` 等待一个或多个子智能体的当前回合结束。`any=True` 时任一结束即返回。宿主结果是 `{finished, timed_out}`。`finished` 列出已经结束的子会话，每项为 `{session_id, status, text, reason}`，`status` 取 `finished`、`failed` 或 `cancelled`。`timeout` 以毫秒计，省略则一直等到条件成立。时间到了还有会话没结束时，`timed_out` 为真，已经结束的仍留在 `finished` 里，这次等待不返回错误。Python 在 `timed_out` 为真时抛出内建的 `TimeoutError`。

子智能体的回合失败或被取消时，Python 的 `wait` 抛出 `AgentFailed` 或 `Cancelled`。答复就是子会话 `turn_finished` 事件的文本，不另设结果通道，所以等待中断后可以从历史重新取得。`agent.status` 返回的对象与 `agent.list` 的一项相同，包含 `session_id` 和 `name`。`status` 在回合进行中为 `running`，否则按最近一次结束事件取 `failed`、`cancelled` 或 `idle`。

`events(after=seq)` 流式返回子会话的事件，与 `attach` 一样先订阅再补读。父程序可以据此观察进度，也可以只取 `turn_finished`。

`delegate(prompt)` 等于 `spawn` 后立即 `wait`，在 Python 里被取消时一并取消子智能体。它保留今天的用法：一次函数调用，得到一个答复。

`praxis host delegate` 不是单独的宿主请求。它向当前回连先发 `agent.spawn`（不脱离），再发 `agent.wait`。成功时只把结束的那一项 `{session_id, status, text, reason}` 写到标准输出，不打印等待期间的事件。`status` 为 `failed` 或 `cancelled` 时命令以非零状态退出，错误文本是 `reason`。这条命令被终止只断开等待，不取消子会话；子会话仍在父回合结束时被取消。

Python 的 `timeout` 以秒为单位，库四舍五入成毫秒再发给宿主。`praxis.parent` 每次读取解释器环境变量 `PRAXIS_PARENT`。运行时启动该会话的 Python 进程时，若会话有所有者，就把所有者的会话 ID 写入这个变量，否则删掉它，`parent` 为 `None`。这个句柄的 `id` 是所有者的真实会话 ID，发给宿主的 `session_id` 固定为 `parent`。

## 消息

智能体之间的消息复用收件箱，不另建邮箱。任何会话都可以对任何会话使用 `queue`、`steer` 和 `redirect`，包括子智能体对所有者、兄弟之间和两个顶层会话之间。语义与用户在终端里使用时相同。

- `queue`：对方有活动回合时排到该回合之后；对方空闲时开始新回合。
- `steer`：对方有活动回合时在下一次模型请求前交付；对方空闲时进入 `retained`，不开始新回合。
- `redirect`：取消对方的活动回合并改向。对方没有活动回合时失败。

唤醒深度达到上限时，`queue` 和 `redirect` 改为 `retained`，见[防止循环](#防止循环)。

`--foreground` 没有 Daemon。子智能体给所有者的 `steer` 和 `queue` 写成收件箱事件（`turn_id` 为 `inbox`，带 `from`），留在待交付区，不插入正在运行的父回合，也不开始新回合。`redirect` 返回 `invalid`。

收件箱事件增加 `from` 字段，记录发送方的会话 ID；用户发出的消息没有该字段。消息交付为 `user_message` 时保留 `from`，模型据此知道这句话来自哪个会话。

## 权限

调用方身份由宿主连接的 `PRAXIS_CALL_TOKEN` 确定。模型传入的会话 ID 只用来指定目标，不能用来冒充调用方。

会话都属于用户。任何会话的模型都可以对其他会话执行 `session.send`、`session.control` 和 `session.cancel`。`revert` 不向模型开放，撤销文件只能由用户执行。`agent.*` 除了发给所有者的 `agent.send` 之外，仍只作用于调用方自己派生的子会话；对别人的子会话返回 `denied`。子智能体不能再派生。

子智能体在父会话的工作区里运行，继承父会话的信任状态、模型凭据和执行设置。

用户在配置中设定同时运行的子智能体上限 `[agents] max_running`，默认 4。超出时 `spawn` 返回 `limit`，已经运行的子智能体不受影响。这个上限按整个 Daemon 统计：所有正在运行的子会话都占一个名额，包括已经脱离、自己的回合还没结束的。`--foreground` 没有 Daemon，上限只计当前进程里正在运行的子会话。子会话的用量照旧计入父会话的合计。费用上限不在本设计范围内。

## 工作区

子智能体与父会话共享工作区。每个会话的撤销只覆盖自己的写入，所以父会话的 `/revert` 不撤销子智能体的修改；用户要撤销子智能体的修改，就在它的会话里执行 `revert`。

两个子智能体同时修改同一文件时，后写的覆盖先写的。需要隔离时，模型可以在程序里自己建 git worktree，再让子智能体在其中工作，这不需要运行时提供新的能力。

## 宿主请求

| 请求 | 参数 | 结果 |
| --- | --- | --- |
| `agent.spawn` | `prompt`、`name`、`model`、`effort`、`detach` | `{session_id}` |
| `agent.list` | 无 | `[{session_id, name, status, turn_id, usage}]` |
| `agent.status` | `session_id` | `{session_id, name, status, turn_id, usage}`，与列表中的一项相同 |
| `agent.wait` | `session_ids`、`any`、`timeout`（毫秒，可省略） | `{finished, timed_out}`。`finished` 是已结束的 `[{session_id, status, text, reason}]` |
| `agent.events` | `session_id`、`after` | 逐行 `{"event"}`，直到客户端断开 |
| `agent.send` | `session_id`、`text`、`how` | `{seq}` |
| `agent.cancel` | `session_id` | `{}` |

子智能体用 `session_id = "parent"` 指向所有者。`agent.send` 的 `how` 可以是 `queue`、`steer` 或 `redirect`。

## Daemon 的变化

子会话进入 Daemon 的会话表，与其他会话一样由单写者执行。宿主收到 `agent.*` 请求后转给 Daemon。Daemon 负责：

- 受理派生，检查并发上限，开始子会话的回合；
- 记录归属：父回合结束时取消未脱离的子智能体回合；
- 按调用方身份记录消息的 `from`；
- 让 `wait` 和 `events` 基于已提交的事件返回。

`status.sessions` 的每项增加 `parent` 和 `name`。`praxis sessions` 默认只列出当前工作区的顶层会话。`--all` 列出每个工作区，并把子会话用两个空格缩进在其父会话下面。`praxis session <ID> ...` 可以直接作用于子会话。

宿主协议里的 `session_id` 是操作目标。转到 Daemon 时，调用方放在 `session_id`，目标放在 `target`。`agent.*` 不接受带 `origin` 的远程请求。

## 会话之间

用户在终端 A 和终端 B 各开一个会话，两边的模型可以互相发消息、互相控制，也可以在对方会话上设置回调，例如“B 的回合结束时通知我”。这与父子派生是同一套机制。

### 寻址

会话可以有名字，用 `/name` 或 `praxis session <ID> name <NAME>` 设置，名字在 Daemon 内全局唯一，重名时拒绝。引用会话时按完整 ID、名字、至少 6 位的 ID 前缀的顺序解析；前缀匹配到多个会话时报错，不猜测。子智能体的名字也在这个全局空间里，`spawn` 时重名同样拒绝。

### 回调

A 在 B 上设置回调，由 Daemon 持有：

```python
await praxis.session("builder").watch(on=["turn_finished", "turn_failed"], wake=True, once=True)
```

`on` 取 `turn_finished`、`turn_failed`、`decision_opened`。触发时，Daemon 向 A 的收件箱投递一条消息，`from` 为 B，正文是 B 的事件摘要，`turn_finished` 带答复全文。`wake=False` 时消息以 `steer` 投递，A 空闲时进入 `retained`；`wake=True` 时以 `queue` 投递，A 空闲时开始新回合。回调唤醒的是设置者自己，同样受唤醒深度限制。

回调保存在状态库的 `watches` 表中，Daemon 重启后恢复。`once=True` 时触发一次后删除；否则一直有效，直到 A 用 `unwatch` 删除，或用户在 TUI 里删除。同一对 A、B 的新回调替换旧回调。A 或 B 被删除时，回调随之删除。

回调与 Python 里的 `events()` 不同。`events()` 只在 A 的一个代码块里存活，适合在一次执行中跟随 B 的进度；回调在 A 空闲甚至 A 的终端关闭后仍然有效，适合“B 做完叫我”。两者读取同一份已提交事件。

### 防止循环

A 唤醒 B、B 的回调又唤醒 A，会无限循环并持续花费。Daemon 为每个回合记录起因：用户发起的回合深度为 0；由其他会话的消息或回调开始的回合，深度为来源回合的深度加 1。深度达到上限（`[agents] max_wake_depth`，默认 3）的回合发出的消息不能再唤醒任何会话，只能以 `retained` 投递，等用户处理。任何一条链在用户介入前最多唤醒 3 次。这是防止互相唤醒的唯一限制。

深度由 Daemon 记录，不由模型声明。TUI 在被唤醒的回合开头标出“由 builder 唤醒”，在状态行显示本会话上的回调数量。

### 宿主请求与命令

| 宿主请求 | 参数 |
| --- | --- |
| `session.list` | 无 |
| `session.status`、`session.events` | `session` |
| `session.send` | `session`、`text`、`how` |
| `session.control` | `session`、`control` |
| `session.cancel` | `session` |
| `session.watch`、`session.unwatch` | `session`、`on`、`wake`、`once` |

Python 库提供 `praxis.session(ref)` 句柄，方法与 `Agent` 相同：`send`、`status`、`events`、`watch`、`unwatch`、`cancel`、`control`。`Agent` 是 `Session` 的子类，只多一个 `wait`。

用户侧的命令：

| TUI | CLI |
| --- | --- |
| `/name <名字>` | `praxis session <ID> name <NAME>` |
| `/watches` | `praxis session <ID> watches`、`unwatch <WATCH_ID>` |

用户自己要给另一个会话发消息时，直接用已有的 `praxis session <ID> queue|steer|redirect`，或在 TUI 里切到那个会话。

### 已定的做法

规范没有写死的部分按下面实现。

`session.control` 的 `control` 取 `set_model`、`set_effort`、`fold`、`unfold`、`pin`、`unpin`。`set_model` 带 `name`，`set_effort` 带 `effort`，`fold` 可带 `through`，`pin` 和 `unpin` 带 `seq`。`redirect` 仍是 `session.send` 的 `how`，不在 `control` 里。`revert` 不在 `control` 里。

宿主的 `session.unwatch` 按目标会话删除调用方的那一条。CLI 的 `unwatch <WATCH_ID>` 按编号删除，且必须属于命令里的那个会话。没有这条回调时，宿主的 `unwatch` 仍然成功。

`session.list` 的每项是 `{session_id, name, parent, status}`。`sessions()` 对应 `session.list`。

深度记在回合上，并写入 `turn_started` 的 `depth`。用户发起的回合是 0。其他会话发来的 `queue` 或 `redirect` 若会开始新回合，新回合的深度是来源回合加 1。来源回合的深度已经达到 `max_wake_depth` 时，这条消息改记为 `retained`（`target_turn` 为 `inbox`），不进入对方的待执行队列，也不开始回合。`spawn` 在这个深度上同样拒绝，错误是 `max_wake_depth N reached`。用户之后用 `queue` 重新投递时，新回合深度回到 0。

回调在目标会话的锁放开之后投递。投递失败则保留回调，也不让目标回合失败。`once` 只在投递成功后删除。`turn_finished` 的正文是 `turn_finished` 加换行再加答复全文；`turn_failed` 和 `decision_opened` 同样先写种类，再写原因或摘要。

`praxis session <ID> name` 在 `PRAXIS_HOST` 已设置时拒绝，错误是 `a turn cannot change session names`。这个命令直接写状态库。`watches` 和 `unwatch` 在回合内仍可用。没有 Daemon 时，`session.list`、`status`、`send`、`cancel`、`events` 只覆盖本进程里的子会话；给 `parent` 的 `steer` 和 `queue` 记入收件箱，`redirect`、`watch`、`unwatch`、`control` 返回 `invalid`。

TUI 的 `/name`、`/watches` 和状态行上的“由 builder 唤醒”不在这一次实现里。

## 不做的事

不提供广播、频道或 `@all` 这类组地址。不提供任务依赖图或协调者角色。不由运行时创建 git worktree。不允许多层派生。不往其他会话的终端模拟按键；会话之间只通过收件箱交换消息。
