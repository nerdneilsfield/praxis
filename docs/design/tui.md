# TUI · 用户决定何时参与

[设计哲学](SPEC.md) · [Core](core.md) · [CLI](cli.md) · [Daemon](daemon.md) · [Bridge](bridge.md)

用户可以跟着模型看每一次尝试，也可以开着构建去处理别的任务。回到终端时，最先需要确认的是现在做到了哪里、什么发生了变化，以及有没有决定需要自己做。

## 为什么有两种屏幕模式

两种做法各有用户离不开的东西，互相替代不了。

全屏模式（默认）把整个会话放进备用屏幕并捕获鼠标。界面布局完全由 TUI 控制：对话是一块可滚动的时间线，标签页可以点击切换，帮助按钮可以点击，拖动可以直接复制时间线里的文字。代价是终端回滚区里不留对话，终端原生的划词选择要按住 `Shift` 才能用，退出后屏幕恢复为启动前的样子。

inline 模式（`[tui] fullscreen = false`）把已闭合的记录写进终端原生回滚区，只重绘底部一小块区域。终端自己的滚轮、选择、复制和搜索直接可用，退出后完整记录留在终端上方，适合习惯用终端回看和复制、或在 tmux 等复用器里工作的用户。代价是写进回滚区的行不能再修改或点击，宽度变化时只能整体重写。

两种模式共用同一套记录（`Cell`）、同一个底部区域（待交付列表、内联弹窗、状态行、信息栏、输入框与提示行）和同一套全屏视图（`Ctrl+T`、`/diff`、`Ctrl+P`、`Ctrl+G`、`F1` / `?` 帮助），差别只在对话记录画在哪里、鼠标归谁。

## 屏幕模型

全屏模式启动时进入备用屏幕并开启鼠标捕获，直到退出才归还。每帧由 `ratatui::Terminal` 整屏差分重绘：第一行是标签栏，底部是与 inline 模式相同的底部区域，中间是时间线；存在 Todo 且终端足够宽时，时间线右侧用一列分隔出 Todo 面板，窄屏隐藏面板只保留进度点。Todo 条目可以带阶段（`phase`）：面板按阶段分组，每组一行标题，当前阶段（第一个有未完成项的阶段）展开，其余折叠，点击标题切换；标签栏右侧显示每项一个点的进度条，宽度不够时先去掉已完成和后续阶段的名字，再只留当前阶段，最后只留 `完成数/总数`。时间线复用 `Ctrl+T` 分页器的绘制代码，内容与 inline 模式写入回滚区的记录相同（执行显示摘要，完整代码与输出仍在 `Ctrl+T` 中），流式答复的未闭合尾部与正在运行的程序接在最后；停在底部时随新输出自动跟随，向上滚动后保持位置。绘制时记下标签名、帮助按钮与时间线的位置和时间线每格的字符，鼠标点击、拖动选择与复制据此在状态层处理，复制走与 `/copy` 相同的剪贴板路径（本机 Windows 用系统剪贴板，macOS 用 `pbcopy`，其余经 OSC 52）。改变终端尺寸只需按新尺寸重绘下一帧。

inline 模式工作在终端主屏幕下，按顺序将已闭合的记录写入终端回滚区，退出 TUI 后完整记录仍留在终端上方。屏幕底部保留一块高度动态变化的区域（自上而下依次为标签栏、当前实时输出/运行区、收件箱待办、内联弹窗、状态行、信息栏、输入框与提示行），每次绘制只重算底部区域，帧耗时不随历史会话变长而增加。

因为 `ratatui` 内建的 `Viewport::Inline` 在创建时高度固定且仅支持在该固定视口内调用 `insert_before`，而 Praxis 底部区高度随多行草稿、待交付队列和补全/确认弹窗实时变化，因此 [`Term`](../../src/tui/term.rs) 自行维护底部区域边界并在上方直接输出已完成行，仅借用 `ratatui` 的 `Buffer` 差分与 `CrosstermBackend` 完成高效局域重绘。

inline 模式下终端宽度变化时（75 ms 防抖合并），终端回滚区里已经写出的旧折行不会自动重排，TUI 会以内存中的记录列表为唯一数据源清空并按新宽度重写，正在进行的流式文本则待该段结束后补齐重排；仅改变终端高度时不重排回滚区。完整记录（`Ctrl+T`）、工作区差异（`/diff`）、会话选择器（`Ctrl+P`）、多会话看板（`Ctrl+G`）与快捷键帮助（`F1` / `?`）在 inline 模式下临时切入备用屏幕并启用鼠标滚轮捕获，离开时关闭鼠标捕获并返回 inline 模式，立刻恢复终端原生文本选择。

## 底部区域

状态行之下的信息栏依次显示工作区目录名与 git 分支、模型与推理强度、`plan`（plan 模式时）、`sandbox off`（有效模式为 `off` 时醒目标出）、`read-only`（有效模式为只读时；完整预设见 `/permissions`）、上下文用量条（最近一次请求的输入 Token 与上下文窗口之比）、Todo 进度点与 `完成数/总数`（有 Todo 时，inline 模式替代信息栏中的此项）、`auto k/N`（自主模式开启时）和会话累计费用。分支由驱动层在启动和每个回合结束时用 `git branch --show-current` 在后台读取（远程模式不读）；用量、费用与自主状态随历史回放与新事件更新，不逐帧查询。输入框下方的提示行按状态列出当前有用的按键（空闲、回合运行中、补全菜单、弹窗、展开的输入框），行首是 `F1 / ? 帮助` 按钮。窄屏时信息栏依次省略分支、上下文与费用，状态行依次省略 Token 与标题。

## 记录

会话时间线由结构化 `Cell` 记录组成。渲染时按当前视图宽度生成行数据，因此 inline 回滚区、全屏时间线、`Ctrl+T` 全屏分页器、`Ctrl+G` 右栏预览与快照测试全部使用同一套渲染逻辑。用户消息、答复与执行画成卡片：左侧一条彩色竖条（用户紫色、答复青色、执行按成败绿或红、运行中黄色）贯穿该记录折行后的每一行，首行带角色标签；一段答复被流式分成多块时只有第一块带标签。执行卡片标题行附带退出码与耗时。不带卡片的普通文本行承载一次性提示，例如“回合已取消”与钩子的输出（`hook_output` 事件：回合结束时钩子的输出，以及用户直接运行程序时钩子的输出）；钩子的输出只给人看，不进入模型上下文。

| 记录类型 | 来源 | 写入回滚区时显示 |
| --- | --- | --- |
| 用户消息 | `user_message` 及带 `source_seq` 的交付 | `你 ›` 后接原文，末尾附淡色 `#seq`；带图片时其下每张图一行淡色 `[image #n · 宽×高 · 文件名]`，全屏模式再在卡片下方留出 10 行，用 `ratatui-image` 画出图片（该区域整块在屏内时才画，否则只剩那一行），inline 模式只有那一行 |
| 答复 | `delta` 增量与 `model_output` / `turn_finished` | 经 `tui-markdown` 渲染后的样式文本 |
| 叙述 | 工具调用之间的模型中间文字 | 与答复同样保留渲染，不因工具运行而丢弃 |
| 思维链 | `reasoning_delta` 增量；重开会话时取 `model_output` 中 `function_call` 条目的 `reasoning_content` | 默认精简模式隐藏思考，折叠模式显示一行淡色 `▸ 思考 · N 字`，`Ctrl+O` 切到轻度或完全展开后在其下列出前 12 行或全文；`Ctrl+T` 完整记录总是展开 |
| 执行 | `execution_started`、`execution_finished` | 语言、代码首行、退出码与耗时、输出尾部 |
| 提示 | `control/apply` 报告、模型切换与折叠结果 | 单行淡色状态提示 |
| 错误 | `turn_failed` 与连接错误 | 红色标记与原因说明 |

回合运行期间，未闭合的流式答复和正在运行的程序留在底部实时区。答复文本使用 `pulldown-cmark` 识别闭合块：已经闭合的段落、列表、表格和代码块即刻写入上方回滚区，未闭合尾部留在底部持续刷新，确保代码块与表格整体闭合后才写入、不会被切开（表格在分隔线之后仍可能接收正文行，所以只有走到表格之后的块才提交）。程序开始即带计时器显示，完成后进入回滚区：折叠时成功的执行只有一行标题，失败的执行另带结果最后 3 行；`Ctrl+O` 随时在精简（默认隐藏思考，合并连续成功的调用，失败单列）、折叠、轻度展开（前 12 行代码、后 20 行结果，diff 保留前 40 行并着色）和完全展开（全部代码和结果，被截断时附上 `outputId`）之间循环，运行中的执行相应显示部分或全部代码。回合改过文件时，最后一次执行之后有一张由 `workspace_changed` 事件生成的改动卡片：折叠为 `✎ 改动 N 个文件  +a −b` 加文件名，轻度展开每个文件显示前 40 行着色 diff，完全展开显示全部 diff，`Ctrl+T` 总是完整 diff。完整记录同样可在 `Ctrl+T` 浏览。思维链在答复正文开始前留在底部实时区，正文第一段增量或该次回复的 `model_output` 到达时写入回滚区，排在答复之前；已经实时显示过的思维链不再从 `model_output` 重复写入。`Ctrl+O` 的详情档位作用于所有标签页，状态只保存在本次 TUI 运行的内存里；inline 模式切换后按记录列表重写回滚区。Markdown 渲染通过 `tui-markdown` 开启代码高亮；围栏标注为 `vega-lite` 的代码块，以及 mermaid 的 `pie`、`xychart-beta` 块，画成饼图、柱状图或折线图（位于引用或列表内的图表保持源码，渲染失败时同样显示源码），隐藏原始 `#`、`>` 和围栏符号；代码块内部不自动折行，超宽行可在 `Ctrl+T` 横向滚动查看。

## 事件循环与交互协议

驱动主循环通过 `tokio::select!` 同时监听终端键盘/鼠标事件（crossterm `EventStream`）、Daemon JSON-RPC 通知与 60 fps 帧合并重绘定时器，每次唤醒批量消费就绪事件后再按需重绘，无状态变更不写终端。打开 TUI 时界面首先绘出输入框，异步连接本地或经 SSH `--remote` 指定的 Daemon，若后台尚未就绪则状态行显示 `连接中` 而输入草稿不受阻塞。

| 用户操作 | 发起的 RPC 调用 |
| --- | --- |
| 空闲提交输入、`/grill <主题>` | `turn/start`（`Message`，`/grill` 发送内置拷问模板） |
| 忙碌提交输入 | `inbox/queue` |
| `/steer`、`/redirect` | `inbox/steer`、`inbox/redirect`（附当前 `turn_id`） |
| `Alt+↑` | 在输入框无损编辑最近一条待交付消息 |
| `Ctrl+V`、粘贴图片路径、`/image <path>` | 本地读取剪贴板图片或图片文件，缩放后以 `[image #n]` 标记附在输入框；随 `turn/start`、`inbox/queue`、`inbox/steer` 或 `inbox/redirect` 的 `images` 发送 |
| `/compact`、`/refine`、`/distill`、`!sh`、`!py` | `turn/start` 对应变体（`!sh`、`!py` 为 `Execute`） |
| `/model`、`/effort`、`/goal` 设置或清除、`/auto`、`/fold`、`/unfold`、`/pin`、`/unpin`、`/reload`、`/todo` 修改、`/plan`、`/permissions` | `control/apply`（`/auto` 与修改中的 `/todo`、`/plan`、`/permissions` 在回合运行中也会受理；其中运行中的 `set_todo`、`set_mode` 与 `set_permissions` 经 steer 队列交由运行中回合写入） |
| `/schedule`、`/schedule <spec> <prompt>`、定时任务框内按 `d` | `schedule/list`、`schedule/add`、`schedule/remove` |
| `/goal`（无参数）、`/context`、`/usage` | `session/show`、只读 WAL 查询 |
| 取消活动回合 | `turn/cancel` |
| 打开或切换会话 | `session/subscribe`（先订阅再补读） |

只读查询（`/context`、`/usage`、会话列表）由 Daemon 通过只读 WAL 连接立即返回，不等待正在写入的回合。每个窗口额外持有按 `project` 过滤的 `events/watch` 长订阅（见 [Bridge 支撑能力](bridge.md#全局生命周期订阅-eventswatch)），即使某会话处在后台标签或终端刚空闲，也能即时获知收件箱、回合起止及需要用户批准的 `decision_opened`；待决定确认框弹出后由先到 `decision/answer` 生效并关闭其他终端的同编号弹窗。`kind="question"` 的事项弹出提问框（[`popup.rs`](../../src/tui/popup.rs) 的 `Ask`），每页一题，全部答完后发出带 `answers` 的 `decision/answer`，`Esc` 发出 `accepted=false`；全屏模式绘制时记下每个选项所在的行，点击据此选中。`kind="escalate"` 弹出确认框，标题为“允许在 sandbox 外运行一次 · <理由>”，正文展示完整程序源码，按 `Ctrl+C` 与写入审批一样会拒绝并同时取消回合。

## 输入与按键路由

输入框基于 `ratatui-textarea`，终端支持时开启 kitty 键盘增强协议以识别 `Shift+Enter`。按键遵循单焦点与弹窗栈路由：始终交给最顶层弹窗（按 `Esc` 逐层退出弹窗 → 收起活动执行详情 → 缩回展开的编辑框 → 取消活动回合）；在 `decision` 确认弹窗中拒绝撤销写入（`n` 或 `Ctrl+C`）不会误触发取消回合，仅写入审批时的 `Ctrl+C` 会同步请求取消当前回合。

| 按键 | 行为 |
| --- | --- |
| `Enter` | 提交输入；会话忙碌时发入收件箱排队，全屏草稿非空提交后自动恢复自适应高度 |
| `Shift+Enter` / `Alt+Enter` / `Ctrl+J` | 插入换行 |
| `Ctrl+E` | 在自适应、半屏、全屏编辑高度间循环，保留草稿 |
| `Ctrl+U` / `Ctrl+K` / `Ctrl+W` | 删至行首 / 删至行尾 / 删除前词；编辑撤销用 `Ctrl+_` 或 `Ctrl+7` |
| `↑` / `↓` | 补全菜单开启时移动选择；否则在空草稿或首/末屏幕行翻阅已发送历史输入 |
| `Tab` | 补全斜杠命令或工作区路径（通过 `workspace/complete` 查询，需参数命令自动留出尾随空格） |
| `Ctrl+Z` | Unix 挂起 TUI，Daemon 继续运行，输入 `fg` 恢复。Windows 保留编辑最近一条排队消息的快捷键。 |
| `Ctrl+O` | 循环切换执行和思维链的详情：精简、折叠、轻度展开、完全展开 |
| `Ctrl+X` `e` | 把草稿写入临时文件，让出终端交给 `$VISUAL` / `$EDITOR`（默认 `vi`），退出后读回草稿并整屏重绘 |
| `Ctrl+T` / `Ctrl+P` / `Ctrl+G` | 打开全屏历史分页器 / `project` 会话选择器 / 多会话看板 |
| `F1`，或输入框为空时按 `?` | 打开快捷键帮助（`?` 为单字节，经 SSH 稳定送达；不用 `Ctrl+H`，因为部分终端的退格键发送的就是 `^H`）；全屏模式下也可点击提示行的 `F1 / ? 帮助` |
| `PageUp` / `PageDown` | 全屏模式下翻动对话时间线（滚轮同样可用） |
| `Ctrl+X g` / `Ctrl+Home`，`Ctrl+X r`，`Ctrl+X G` / `Ctrl+End` | 全屏模式下跳到对话开头 / 最近一条回复置顶 / 跳到底部并继续跟随 |
| `Ctrl+X` 后接 `n` / `w` / `1`..`9` / `h` `l` / `p`；`Ctrl+Tab` / `Ctrl+Shift+Tab`；`Alt+1`..`Alt+9`、`Alt+←`、`Alt+→`、`Alt+W` | 新建 / 关闭当前标签页（不中断后台回合）/ 跳至第 N 标签页 / 相邻标签页 / 会话选择器；Alt 系列保留 |
| `Ctrl+C` | 回合运行中取消回合；空闲有草稿时清空；空闲无草稿时 2 秒内连按两次退出 |
| `Ctrl+D` / `Ctrl+Q` | 退出 TUI，后台回合继续在 Daemon 中运行 |

多行粘贴时，超过 10 行或 1000 个字符的内容在草稿内折叠显示为 `[粘贴 #n · L 行]` 占位符，提交时按原文展开并保留全部缩进与尾随空白（仅在识别是否为空白或解析斜杠命令时检查修剪文本）。

## 运行中的消息

回合执行期间通过输入框发出的普通消息通过 `inbox/queue` 即时提交 Daemon 保存，不滞留本地终端，因此切到其他标签页或关闭终端也不会丢失待办；待交付列表（收件箱）直接呈现在状态行上方并完全由 `inbox_queued`、`inbox_steered`、`inbox_redirected`、`inbox_dismissed` 及带 `source_seq` 的 `user_message` 事件流推导重建。来自其他会话或远程渠道的消息会同时标出发送来源。

回合取消或失败后，先前排队的消息继续保留在收件箱待命，用户可按 `Alt+↑` 无损编辑或用 `/requeue <seq>` 以 `inbox/queue`（带 `replaces`）原样重新排队。`/steer` 与 `/redirect` 附上当前 `turn_id` 发送，排队消息、`/steer` 与 `/redirect` 的图片随各自 RPC 的 `images` 提交并由 Daemon 存储、随交付的 `user_message` 发给模型；`steer` 在收件箱中依次显示 `pending`、`delivered` 与回合关闭未及送达时的 `retained`。`/pin <seq>` 与 `/unpin <seq>` 针对会话历史中 `user_message` 的 `seq` 执行；而 `Ctrl+Z` 与 `/requeue <seq>` 针对收件箱排队事件的 `seq` 执行。回合进行中除收件箱操作与不互斥的控制或只读查询外，会修改模型、上下文、目标或执行磁盘操作的命令会被拒绝并提示 `等待当前回合结束`，具体命令表见 [CLI 与 TUI 手册](../cli-and-tui.md#斜杠命令)。

## 状态行、会话选择器与看板

状态行汇总连接状态、当前活动阶段与计时（如 `执行 Python · 12s`、`生成 · 3s`、`等待模型 · 3s`；由其他会话或回调唤醒的回合另标 `由 <来源> 唤醒`）、运行中的后台任务计数（`后台 N`，统计本会话的后台进程与运行中子会话）、待交付数量、其他会话等待决定的提醒（`<标题> 等待决定 · Ctrl+P`）、标题与本回合的 `↑输入 ↓输出` Token（提供商上报缓存时追加缓存命中率，每个回合开始时清零）；模型、上下文与费用在其下方的信息栏。看板的“自上次查看”摘要由进度区已读取的记录直接算出，不调用模型：完成与失败的回合数、执行次数与失败数、待回答的问题与决定、最近答复的最后一行。各会话的上次查看位置（历史游标）只保存在 TUI 进程内存里，启动时的游标之前算已看过；列表行的 `● 新` 来自 `events/watch` 的回合结束与 `decision_opened` 事件。

所有选择框（`/login`、`/model`、`/schedule`、`/permissions`、`/trust`、`Ctrl+P` 与 `/` 命令菜单）共用同一套列表：顶部一行搜索，用 `nucleo` 做模糊匹配并按得分排序，多个词须全部匹配；`PgUp` / `PgDn` 翻页，标题显示页码。`Ctrl+P` 会话选择器与保存开放标签页的 `tui-tabs/` 均按 **`project`** 归并（git 主检出：git common dir 设了 `core.worktree` 时按它解析，否则取公共目录上级；非 git 目录为其自身），因此主仓库与其下的 git worktree 看到一致的会话列表与恢复标签。选择器按工作区分组（当前工作区在前，标题行不可选中），组内按最近活动由新到旧展示绰号，没有绰号时展示标题（空会话标 `（空会话）`）、工作区目录名、运行状态、等待决定标记、失败标记、待交付数与折叠子会话计数（`▸ N 个子会话`），默认折叠子会话；等待决定的子会话不折叠，状态行的 `Ctrl+P` 提醒因此总能找到它。`Ctrl+G`（`/board`）则全屏展开同一 `project` 下的全部分组、父子缩进、实时进展与最多四格同屏对比，具体操作键见 [Orchestration 看板](orchestration.md#看板)。

`/login`（不带参数）打开账户选择框：未保存凭据的 provider 直接提供登录入口；已有凭据的 provider 逐条列出已保存账户（标注 `active` 或 `saved`），选中即切换全局启用账户；末尾另提供 `add named account`（录入指定 provider 的命名账户）与 `custom provider`（交互录入基址、API 格式与 API key 并同步模型）。

## 斜杠命令

斜杠命令只在 TUI 输入框内解析，其余入口通过子命令表达对应意图，Core 本身只接收结构化操作。在输入框输入 `/` 会打开补全菜单，列出匹配的命令，并把当前选中项（默认第一项）的说明段落显示在菜单下方（暗色）；继续输入参数（如 `/steer fix the test`）后菜单只保留该命令并继续显示它的说明，直到输入不再以该命令开头。垂直空间不足时先去掉说明，再缩短菜单。`/help` 与 F1 帮助仍按一行摘要列出命令。

| 用途 | 命令 |
| --- | --- |
| 帮助、诊断与退出 | `/help`、`/doctor`、`/status`、`/version`、`/quit`（别名 `/exit`） |
| 账户与模型参数 | `/login`（支持参数 `<provider> [--account <name>]` 或 `custom [<provider>]`）、`/logout <provider> [--account <name>]`、`/auth use <provider> [--account <name>]`、`/auth status`、`/models [refresh]`、`/model [名称]`、`/effort [级别]` |
| 标签页、看板与会话 | `/new`、`/close`、`/board`、`/sessions`（别名 `/resume`）、`/name <名字>`、`/watches`、`/jobs`（列出本会话后台进程与子会话，每秒刷新耗时）、`/schedule [<spec> <prompt>]`、`/fork [<prompt>]`、`/btw <question>`（旁路提问，答复在 `Esc` 可关闭的浮层里，不进入对话） |
| 运行中干预与恢复 | `/steer <text>`、`/redirect <text>`、`/requeue <seq>`、`/cancel` |
| 输出查看与文件撤销 | `/copy`（本机 Windows 用系统剪贴板，macOS 用 `pbcopy`，其余走 OSC 52）、`/diff`（相对 `HEAD` 含未跟踪文件）、`/revert` |
| 上下文管理与提炼 | `/context`、`/usage`、`/fold [seq]`、`/unfold`、`/pin <seq>`、`/unpin <seq>`、`/compact`、`/reload`、`/refine [global]`、`/distill <goal>` |
| 拷问 | `/grill <主题>` |
| 目标 | `/goal`、`/goal [--check "<COMMAND>"] <text>`、`/goal clear` |
| 自主模式 | `/auto [turns=20] [time=1h] [cost=<美元>]`、`/auto off` |
| Todo | `/todo`：打开编辑弹窗（`a` 新增、`e`/`Enter` 编辑、`p` 设置阶段、`d` 删除、`Space` 切换状态、`Shift+↑/↓` 移动、`Esc` 关闭） |
| 模式 | `/plan`：切换 build / plan 模式；信息栏在 plan 模式下显示 `plan` |
| 权限 | `/permissions`：打开选择框选择 `只读` / `默认` / `自动` / `完全访问` 并标出当前值，`/permissions <名称>` 直接设置；信息栏始终显示当前有效预设（`只读` 警告色、`默认` 弱化、`自动` 紫色、`完全访问` 醒目红），不属于预设的组合显示 `sandbox <mode> · <approval>` |
| 项目信任 | `/trust` 打开选择框，`/trust on`、`/trust off` 直接设置；项目配置变化后状态为 `changed`，需要重新信任 |
| 只读环境状态 | `/config`、`/skills`、`/mcp` |

## 代码分层与测试

TUI 代码拆分为三层：状态层（[`state.rs`](../../src/tui/state.rs)、[`app.rs`](../../src/tui/app.rs)、[`board.rs`](../../src/tui/board.rs)）纯内存处理终端输入与 RPC 帧并产出渲染数据与副作用清单；渲染层（[`view.rs`](../../src/tui/view.rs)、[`cell.rs`](../../src/tui/cell.rs)、[`term.rs`](../../src/tui/term.rs)）将记录增量写入终端回滚区并绘制底部区域，或绘制全屏布局与全屏视图；驱动层（[`driver.rs`](../../src/tui/driver.rs)）运行异步事件循环并管理终端模式与 RPC 连接。端到端测试固定使用 inline 模式（它们读取回滚区）；全屏布局的点击、选择复制由状态层测试直接驱动。

自动化测试（[`src/tui/tests.rs`](../../src/tui/tests.rs) 与 [`tests/tui/`](../../tests/tui)）直接驱动状态层并借助 `vt100` 仿真终端校验屏幕行与回滚区输出，结合 `insta` 快照覆盖首帧不等待 Daemon、流式 Markdown 分块提交、执行摘要含 `outputId`、宽度变化后按新宽度重写回滚区、弹窗优先拦截 `Esc`、后台收件箱状态同步以及 `tui-tabs/` 按 `project` 恢复等核心场景。
