# TUI · 用户决定何时参与

[设计哲学](SPEC.md) · [Core](core.md) · [CLI](cli.md) · [Daemon](daemon.md) · [Bridge](bridge.md)

用户可以跟着模型看每一次尝试，也可以开着构建去处理别的任务。回到终端时，最先需要确认的是现在做到了哪里、什么发生了变化，以及有没有决定需要自己做。

因此 TUI 不把全部界面关进备用屏幕，也不在对话浏览中抢走终端鼠标选择：历史记录写进终端原生的回滚区，交互界面只占据底部随内容伸缩的一小块区域，只有在进入全屏记录、diff 视图、会话选择器或看板时才临时切入备用屏幕并在退出后完整归还现场。

## 屏幕模型

正常对话工作在终端主屏幕（inline 模式）下，按顺序将已闭合的记录写入终端回滚区，让终端原生滚轮、划词选择与复制直接可用，退出 TUI 后完整记录仍留在终端上方。屏幕底部保留一块高度动态变化的区域（自上而下依次为标签栏、当前实时输出/运行区、收件箱待办、内联弹窗、状态行与输入框），每次绘制只重算底部区域，帧耗时不随历史会话变长而增加。

因为 `ratatui` 内建的 `Viewport::Inline` 在创建时高度固定且仅支持在该固定视口内调用 `insert_before`，而 Praxis 底部区高度随多行草稿、待交付队列和补全/确认弹窗实时变化，因此 [`Term`](../../src/tui/term.rs) 自行维护底部区域边界并在上方直接输出已完成行，仅借用 `ratatui` 的 `Buffer` 差分与 `CrosstermBackend` 完成高效局域重绘。

当终端宽度变化时（75 ms 防抖合并），终端回滚区里已经写出的旧折行不会自动重排，TUI 会以内存中的记录列表为唯一数据源清空并按新宽度重写，正在进行的流式文本则待该段结束后补齐重排；仅改变终端高度时不重排回滚区。触发全屏浏览的视图包括完整记录（`Ctrl+T`）、工作区差异（`/diff`）、会话选择器（`Ctrl+P`）与多会话看板（`Ctrl+G`）：它们临时切入备用屏幕并启用鼠标滚轮捕获，离开时关闭鼠标捕获并返回 inline 模式，立刻恢复终端原生文本选择。

## 记录

会话时间线由结构化 `Cell` 记录组成。渲染时按当前视图宽度生成行数据，因此主回滚区、`Ctrl+T` 全屏分页器、`Ctrl+G` 右栏预览与快照测试全部使用同一套渲染逻辑。

| 记录类型 | 来源 | 写入回滚区时显示 |
| --- | --- | --- |
| 用户消息 | `user_message` 及带 `source_seq` 的交付 | 原文，末尾附淡色 `#seq` |
| 答复 | `delta` 增量与 `model_output` / `turn_finished` | 经 `tui-markdown` 渲染后的样式文本 |
| 叙述 | 工具调用之间的模型中间文字 | 与答复同样保留渲染，不因工具运行而丢弃 |
| 执行 | `execution_started`、`execution_finished` | 语言、代码首行、退出码、耗时与输出尾部 |
| 提示 | `control/apply` 报告、模型切换与折叠结果 | 单行淡色状态提示 |
| 错误 | `turn_failed` 与连接错误 | 红色标记与原因说明 |

回合运行期间，未闭合的流式答复和正在运行的程序留在底部实时区。答复文本使用 `pulldown-cmark` 识别闭合块：已经闭合的段落、列表、表格和代码块即刻写入上方回滚区，未闭合尾部留在底部持续刷新，确保代码块不会被切开写入。程序开始即带计时器显示，完成后折叠为含最后几行摘要的记录进入回滚区（被截断时附上 `outputId` 与总行数供查询），完整代码与全量输出可在 `Ctrl+T` 浏览；`Ctrl+O` 随时展开或收起底部实时区里的活动执行详情。Markdown 渲染通过 `tui-markdown` 开启代码高亮，隐藏原始 `#`、`>` 和围栏符号；代码块内部不自动折行，超宽行可在 `Ctrl+T` 横向滚动查看。

## 事件循环与交互协议

驱动主循环通过 `tokio::select!` 同时监听终端键盘/鼠标事件（crossterm `EventStream`）、Daemon JSON-RPC 通知与 60 fps 帧合并重绘定时器，每次唤醒批量消费就绪事件后再按需重绘，无状态变更不写终端。打开 TUI 时界面首先绘出输入框，异步连接本地或经 SSH `--remote` 指定的 Daemon，若后台尚未就绪则状态行显示 `连接中` 而输入草稿不受阻塞。

| 用户操作 | 发起的 RPC 调用 |
| --- | --- |
| 空闲提交输入 | `turn/start`（`Message`） |
| 忙碌提交输入 | `inbox/queue` |
| `/steer`、`/redirect` | `inbox/steer`、`inbox/redirect`（附当前 `turn_id`） |
| `Ctrl+Z` | `inbox/dismiss` 最近一条待交付排队消息 |
| `/compact`、`/refine`、`/distill`、`!sh`、`!py` | `turn/start` 对应变体（`!sh`、`!py` 为 `Execute`） |
| `/model`、`/effort`、`/fold`、`/unfold`、`/pin`、`/unpin`、`/reload` | `control/apply` |
| 取消活动回合 | `turn/cancel` |
| 打开或切换会话 | `session/subscribe`（先订阅再补读） |

只读查询（`/context`、`/usage`、会话列表）由 Daemon 通过只读 WAL 连接立即返回，不等待正在写入的回合。每个窗口额外持有按 `project` 过滤的 `events/watch` 长订阅（见 [Bridge 支撑能力](bridge.md#全局生命周期订阅-eventswatch)），即使某会话处在后台标签或终端刚空闲，也能即时获知收件箱、回合起止及需要用户批准的 `decision_opened`；待决定确认框弹出后由先到 `decision/answer` 生效并关闭其他终端的同编号弹窗。

## 输入与按键路由

输入框基于 `ratatui-textarea`，终端支持时开启 kitty 键盘增强协议以识别 `Shift+Enter`。按键遵循单焦点与弹窗栈路由：始终交给最顶层弹窗（按 `Esc` 逐层退出弹窗 → 收起活动执行详情 → 缩回展开的编辑框 → 取消活动回合）；在 `decision` 确认弹窗中拒绝撤销写入（`n` 或 `Ctrl+C`）不会误触发取消回合，仅写入审批时的 `Ctrl+C` 会同步请求取消当前回合。

| 按键 | 行为 |
| --- | --- |
| `Enter` | 提交输入；会话忙碌时发入收件箱排队，全屏草稿非空提交后自动恢复自适应高度 |
| `Shift+Enter` / `Alt+Enter` / `Ctrl+J` | 插入换行 |
| `Ctrl+E` | 在自适应、半屏、全屏编辑高度间循环，保留草稿 |
| `Ctrl+U` / `Ctrl+K` / `Ctrl+W` | 删至行首 / 删至行尾 / 删除前词；编辑撤销用 `Ctrl+_` 或 `Ctrl+7` |
| `↑` / `↓` | 补全菜单开启时移动选择；否则在空草稿或首/末行翻阅已发送历史输入 |
| `Tab` | 补全斜杠命令或工作区路径（通过 `workspace/complete` 查询，需参数命令自动留出尾随空格） |
| `Ctrl+Z` | 撤销收件箱中最近一条 `queue` 消息并把原文放回编辑框前部 |
| `Ctrl+O` | 展开或收起底部实时区当前执行的详情 |
| `Ctrl+T` / `Ctrl+P` / `Ctrl+G` | 打开全屏历史分页器 / `project` 会话选择器 / 多会话看板 |
| `Alt+1`..`Alt+9`、`Alt+←`、`Alt+→`、`Alt+W` | 跳至第 1–9 标签页 / 相邻标签页 / 关闭当前标签页（不中断后台回合） |
| `Ctrl+C` | 回合运行中取消回合；空闲有草稿时清空；空闲无草稿时 2 秒内连按两次退出 |
| `Ctrl+D` / `Ctrl+Q` | 退出 TUI，后台回合继续在 Daemon 中运行 |

多行粘贴时，超过 10 行或 1000 个字符的内容在草稿内折叠显示为 `[粘贴 #n · L 行]` 占位符，提交时按原文展开并保留全部缩进与尾随空白（仅在识别是否为空白或解析斜杠命令时检查修剪文本）。

## 运行中的消息

回合执行期间通过输入框发出的普通消息通过 `inbox/queue` 即时提交 Daemon 保存，不滞留本地终端，因此切到其他标签页或关闭终端也不会丢失待办；待交付列表（收件箱）直接呈现在状态行上方并完全由 `inbox_queued`、`inbox_steered`、`inbox_redirected`、`inbox_dismissed` 及带 `source_seq` 的 `user_message` 事件流推导重建。来自其他会话或远程渠道的消息会同时标出发送来源。

回合取消或失败后，先前排队的消息继续保留在收件箱待命，用户可按 `Ctrl+Z` 放回编辑框修改或用 `/requeue <seq>` 以 `inbox/queue`（带 `replaces`）原样重新排队。`/steer` 与 `/redirect` 附上当前 `turn_id` 发送，`steer` 在收件箱中依次显示 `pending`、`delivered` 与回合关闭未及送达时的 `retained`。`/pin <seq>` 与 `/unpin <seq>` 针对会话历史中 `user_message` 的 `seq` 执行；而 `Ctrl+Z` 与 `/requeue <seq>` 针对收件箱排队事件的 `seq` 执行。回合进行中只允许不改变回合互斥状态的命令与收件箱操作，其余如切换模型、`/compact`、`/revert`、`/login` 等待回合空闲后使用。

## 状态行、会话选择器与看板

状态行汇总连接状态、当前活动阶段与计时（如 `执行 Python · 12s`、`生成 · 3s`、`等待模型 · 3s`；由其他会话或回调唤醒的回合另标 `由 <来源> 唤醒`）、待交付数量、其他会话等待决定的提醒（`<标题> 等待决定 · Ctrl+P`）、标题、模型与推理强度、输入/输出 Token 与费用、上下文占比；窄屏时按费用、Token、标题的顺序依次省略次要字段。

`Ctrl+P` 会话选择器与保存开放标签页的 `tui-tabs/` 均按 **`project`** 归并（git 主检出：git common dir 设了 `core.worktree` 时按它解析，否则取公共目录上级；非 git 目录为其自身），因此主仓库与其下的 git worktree 看到一致的会话列表与恢复标签。选择器按最近活动由新到旧展示标题（空会话标 `（空会话）`）、工作区目录名、运行状态、等待决定标记、失败标记、待交付数与折叠子会话计数（`▸ N 个子会话`），支持关键字实时过滤并默认折叠子会话；等待决定的子会话不折叠，状态行的 `Ctrl+P` 提醒因此总能找到它。`Ctrl+G`（`/board`）则全屏展开同一 `project` 下的全部分组、父子缩进、实时进展与最多四格同屏对比，具体操作键见 [Orchestration 看板](orchestration.md#看板)。

`/login`（不带参数）打开账户选择框：未保存凭据的 provider 直接提供登录入口；已有凭据的 provider 逐条列出已保存账户（标注 `active` 或 `saved`），选中即切换全局启用账户；末尾另提供 `add named account`（录入指定 provider 的命名账户）与 `custom provider`（交互录入基址、API 格式与 API key 并同步模型）。

## 斜杠命令

斜杠命令只在 TUI 输入框内解析，其余入口通过子命令表达对应意图，Core 本身只接收结构化操作：

| 用途 | 命令 |
| --- | --- |
| 帮助、诊断与退出 | `/help`、`/doctor`（别名 `/status`）、`/version`、`/quit`（别名 `/exit`） |
| 账户与模型参数 | `/login`（支持参数 `<provider> [--account <name>]` 或 `custom [<provider>]`）、`/logout <provider> [--account <name>]`、`/auth use <provider> [--account <name>]`、`/auth status`、`/models`、`/model [名称]`、`/effort [级别]` |
| 标签页、看板与会话 | `/new`、`/close`、`/board`、`/sessions`（别名 `/resume`）、`/name <名字>`、`/watches`、`/fork` |
| 运行中干预与恢复 | `/steer <text>`、`/redirect <text>`、`/requeue <seq>`、`/cancel` |
| 输出查看与文件撤销 | `/copy`（本机 macOS 用 `pbcopy`，其余走 OSC 52）、`/diff`（相对 `HEAD` 含未跟踪文件）、`/revert` |
| 上下文管理与提炼 | `/context`、`/usage`、`/fold [seq]`、`/unfold`、`/pin <seq>`、`/unpin <seq>`、`/compact`、`/reload`、`/refine [global]`、`/distill <goal>` |
| 只读环境状态 | `/config`、`/trust`、`/skills`、`/mcp` |

## 代码分层与测试

TUI 代码拆分为三层：状态层（[`state.rs`](../../src/tui/state.rs)、[`app.rs`](../../src/tui/app.rs)、[`board.rs`](../../src/tui/board.rs)）纯内存处理终端输入与 RPC 帧并产出渲染数据与副作用清单；渲染层（[`view.rs`](../../src/tui/view.rs)、[`cell.rs`](../../src/tui/cell.rs)、[`term.rs`](../../src/tui/term.rs)）将记录增量写入终端回滚区并绘制底部区域或全屏视图；驱动层（[`driver.rs`](../../src/tui/driver.rs)）运行异步事件循环并管理终端模式与 RPC 连接。

自动化测试（[`src/tui/tests.rs`](../../src/tui/tests.rs) 与 [`tests/tui/`](../../tests/tui)）直接驱动状态层并借助 `vt100` 仿真终端校验屏幕行与回滚区输出，结合 `insta` 快照覆盖首帧不等待 Daemon、流式 Markdown 分块提交、执行摘要含 `outputId`、宽度变化后按新宽度重写回滚区、弹窗优先拦截 `Esc`、后台收件箱状态同步以及 `tui-tabs/` 按 `project` 恢复等核心场景。
