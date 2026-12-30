# TUI · 用户决定何时参与

[设计哲学](SPEC.md) · [Core](core.md) · [CLI](cli.md) · [Daemon](daemon.md) · [Bridge](bridge.md)

用户可以跟着模型看每一次尝试，也可以开着构建去处理别的任务。回到终端时，最先需要确认的是现在做到了哪里、什么发生了变化，以及有没有决定需要自己做。

## 为什么有两种屏幕模式

两种做法各有用户离不开的东西，互相替代不了。

全屏模式（默认）把整个会话放进备用屏幕并捕获鼠标。界面布局完全由 TUI 控制：对话是一块可滚动的时间线，标签页可以点击切换，帮助按钮可以点击，拖动可以直接复制时间线里的文字。代价是终端回滚区里不留对话，终端原生的划词选择要按住 `Shift` 才能用，退出后屏幕恢复为启动前的样子。

inline 模式（`[tui] fullscreen = false`）把已闭合的记录写进终端原生回滚区，只重绘底部一小块区域。终端自己的滚轮、选择、复制和搜索直接可用，退出后完整记录留在终端上方，适合习惯用终端回看和复制、或在 tmux 等复用器里工作的用户。代价是写进回滚区的行不能再修改或点击，宽度变化时只能整体重写。

两种模式共用同一套记录（`Cell`）、同一个底部区域（待交付/动态行、内联弹窗、状态行、输入框与提示行）和同一套全屏视图（`Ctrl+T`、`/diff`、`Ctrl+P`、`Ctrl+G`、`Ctrl+X k`、`F1` / `?` 帮助），差别只在对话记录画在哪里、鼠标归谁。

## 屏幕模型

全屏模式启动时进入备用屏幕并开启鼠标捕获，直到退出才归还。每帧由 `ratatui::Terminal` 整屏差分重绘：第一行是标签栏，底部是与 inline 模式相同的底部区域，中间是时间线；侧栏由 `/sidebar [auto|off|compact|full]` 控制（`auto` 在 132 列显示 26 列窄版、180 列显示 38 列宽版；`compact` 在 ≥ 64 列显示 26 列；`full` 在 ≥ 76 列显示 38 列；与正文间留 3 列间隙并绘竖分隔线），展示 Overview（会话状态、模型、权限、上下文、用量与费用、工作区与改动文件、Todo、Resources、子会话与后台任务）。Todo 条目可以带阶段（`phase`）：面板按阶段分组，每组一行标题，当前阶段（第一个有未完成项的阶段）展开，其余折叠，点击标题切换；标签栏右侧显示每项一个点的进度条，宽度不够时先去掉已完成和后续阶段的名字，再只留当前阶段，最后只留 `完成数/总数`。时间线复用 `Ctrl+T` 分页器的绘制代码，内容与 inline 模式写入回滚区的记录相同（执行显示摘要，完整代码与输出仍在 `Ctrl+T` 中），流式答复的未闭合尾部与正在运行的程序接在最后；停在底部时随新输出自动跟随，向上滚动后保持位置，`dynamic_line` 统计离开底部期间到达的新回复与执行数（`N 条新内容 · ^X G 回到底部`），回到底部时清零。窗口尺寸、详情档位、图片修订或单条展开状态变化时，经 `Timeline::anchor` 按记录锚点重算滚动位置。绘制时记下标签名、帮助按钮、Todo 阶段标题、时间线位置及每格字符和每条记录的屏幕行范围（`Timeline::spans`），鼠标点击、拖动选择与复制据此在状态层处理，复制走与 `/copy` 相同的剪贴板路径（本机 Windows 用系统剪贴板，macOS 用 `pbcopy`，其余经 OSC 52）。改变终端尺寸只需按新尺寸重绘下一帧。

主题由 `[tui].theme`（`auto` / `light` / `dark`）控制：`auto` 在进入 raw mode 前发 OSC 11 查询背景色（200 ms 超时，无响应回退深色）。正文之外的次要文字使用显式 `secondary_fg` 颜色而非 `DIM`，选中标签、输入框和围栏代码块共享 `code_bg` / `selected_surface` 表面色与 `body_fg` 前景，侧栏分隔线使用 `divider_color`。

inline 模式工作在终端主屏幕下，按顺序将已闭合的记录写入终端回滚区，退出 TUI 后完整记录仍留在终端上方。屏幕底部保留一块高度动态变化的区域（自上而下依次为标签栏、当前实时输出/运行区、内联弹窗、可选动态行、状态行、输入框与提示行），每次绘制只重算底部区域，帧耗时不随历史会话变长而增加。

因为 `ratatui` 内建的 `Viewport::Inline` 在创建时高度固定且仅支持在该固定视口内调用 `insert_before`，而 Praxis 底部区高度随多行草稿、待交付队列和补全/确认弹窗实时变化，因此 [`Term`](../../crates/praxis-tui/src/term.rs) 自行维护底部区域边界并在上方直接输出已完成行，仅借用 `ratatui` 的 `Buffer` 差分与 `CrosstermBackend` 完成高效局域重绘。

inline 模式下终端宽度变化时（75 ms 防抖合并），终端回滚区里已经写出的旧折行不会自动重排，TUI 会以内存中的记录列表为唯一数据源清空并按新宽度重写，正在进行的流式文本则待该段结束后补齐重排；仅改变终端高度时不重排回滚区。`praxis chat`（`WorkerConfig.quick = true` 且 inline）是例外：为保留进入会话前的用户终端历史与已输出的答案，`Ctrl+O` 切换详情档位、窗口 resize、切换标签页与退出看板均不调用 `Term::clear_all`（不发 `CSI 2J` / `CSI 3J`），也不重置 `tab.printed`，仅清重画 Praxis 自身占用的底部区域；因此 `Ctrl+O` 仅影响后续新输出和底部实时区，宽度变化不重排已写入回滚区的旧行（需要按当前宽度查看完整展开记录时使用 `Ctrl+T`）。完整记录（`Ctrl+T`）、工作区差异（`/diff`）、会话选择器（`Ctrl+P`）、命令面板（`Ctrl+X k`）、多会话看板（`Ctrl+G`）与快捷键帮助（`F1` / `?`）在 inline 模式下临时切入备用屏幕并启用鼠标滚轮捕获，离开时关闭鼠标捕获并返回 inline 模式，立刻恢复终端原生文本选择。

所有交互 TUI（全屏、inline 与 `praxis chat`，无论空闲还是忙碌）在正常退出并恢复终端后，只要存在有效 `session_id`，都在 `stderr` 打印醒目的“继续会话”与独立一行 POSIX 单引号转义、可直接粘贴执行的续聊命令（`praxis`、`praxis chat` 或远端精简版 `praxis-remote`，保留 `--workspace`、`--remote` 与显式 `--config`、`--state-dir`、`--model`，绝不含 `--base-url` 或密钥；无会话不打印无效命令；忙碌时 `turn continues in background` 仅打印一次）。此外，共享 `crates/praxis-daemon/src/rpc/format.rs` 以及 TUI 与 RPC 文本保持纯文本，不混入 CLI 的 ANSI 样式控制序列。

## 底部区域

主输入框在自适应高度（`Auto`）下不画边框，首两列显示 `› ` 提示符并铺设表面色；留白由 `[tui].density`（`auto` / `compact` / `normal`）控制，`auto` 在不超过 24 行的终端采用 `compact`（最小 1 行，上下不留空行），更高终端采用 `normal`（文字上下各留 1 空行，最小 3 行），自适应上限 10 行。`praxis chat` 的紧凑 inline 模式强制采用 `compact`，单标签时隐藏标签栏（`tabs.len() > 1` 时重新显示并保留全部切换操作），空闲底部固定为 1 行状态 + 1 行输入。半屏与全屏展开状态以及弹窗、表单、看板里的编辑框保留圆角边框。

输入框上方是单行状态行，再上方是仅在有活动或瞬时提示时出现的单行动态行（`dynamic_line`）：依次承载 `Ctrl+X` 前缀提示、正文选择提示、未读新内容计数（`N 条新内容 · ^X G 回到底部`）、唤醒来源（`由 <来源> 唤醒`）、操作提示、限流冷却倒计时、其他会话等待决定提醒（`<标题> 等待决定 · Ctrl+P`）、运行中后台任务计数（`后台 N`）、旁路对话折叠态提示（`btw 思考中 · ^X b` / `btw 输出中 · ^X b` / `btw 出错 · ^X b 重试` / `btw 新回复 · ^X b 查看`），以及队列编辑或待交付预览。

状态行在全屏且显示侧栏时只保留运行状态（如 `整理上下文中 · 可输入排队`、`阻塞 · <原因>` 等）、待交付数、权限、`auto k/N`、`plan`，并在最右端显示 `Ctrl+O` 详情档位（模型、用量与费用已在侧栏）；否则依次显示运行状态与计时（如 `执行 Python · 12s`、`生成 · 3s`、`生成工具调用 · 3s`、`思考 · 3s`、`等待模型 · 3s`、`整理上下文中 · 可输入排队`、`阻塞 · <原因>`）、待交付数、模型与推理强度、权限徽章（`RO` / `LOW` / `AUTO` / `FULL` / `SBX`，开启时附 `·网` / `·GPU` / `·+N`）、`plan`、`↻k/N`（自主模式）、上下文用量条（宽度 ≥ 90 列画 8 格进度条，否则 `◧`）、`↑输入 ↓输出` Token 与缓存命中率、费用、Todo 进度点（inline 模式）、远端主机名以及工作区目录名与 git 分支；窄屏时按优先级依次省略工作区与分支、费用与 Todo、再省略自主/上下文/Token。分支由驱动层在启动和每个回合结束时用 `git branch --show-current` 在后台读取（远程模式不读）；用量、费用与自主状态随历史回放与新事件更新，不逐帧查询。侧栏、会话选择器与看板在上下文压缩或目标受阻时也会分别展示 `整理上下文` 与 `阻塞 · <原因>`。

输入框下方的提示行按状态列出当前有用的按键（空闲、回合运行中、补全菜单、弹窗、展开的输入框），行首 `F1 / ? 帮助` 使用普通次要文字色；裁剪时保留完整的 `按键 · 动作` 单元，终端高度低于 7 行时最先隐藏提示行。`praxis chat` 的紧凑 inline 模式默认隐藏常驻提示行，快捷键提示改为按需通过 `dynamic_line` 出现（如 `Ctrl+X` 前缀、操作提示、队列预览、正文选择）；`Popup::Ask` 在高度允许时仍保留按键提示行，其余内联弹窗自带按键说明。

## 记录

会话时间线由结构化 `Cell` 记录组成。渲染时按当前视图宽度生成行数据，因此 inline 回滚区、全屏时间线、`Ctrl+T` 全屏分页器、`Ctrl+G` 右栏预览与快照测试全部使用同一套渲染逻辑。用户消息、答复与执行画成卡片：左侧一条彩色竖条（用户紫色、答复青色、执行按成败绿或红、运行中黄色）贯穿该记录折行后的每一行，首行带角色标签；一段答复被流式分成多块时只有第一块带标签。执行卡片标题行附带退出码与耗时。不带卡片的普通文本行承载一次性提示，例如“回合已取消”与钩子的输出（`hook_output` 事件：回合结束时钩子的输出，以及用户直接运行程序时钩子的输出）；钩子的输出只给人看，不进入模型上下文。

| 记录类型 | 来源 | 写入回滚区时显示 |
| --- | --- | --- |
| 用户消息 | `user_message` 及带 `source_seq` 的交付 | `你 ›` 后接原文，末尾附淡色 `#seq`、远程渠道 `· <origin>` 与时间戳 `at`；带图片时其下每张图一行淡色 `[image #n · 宽×高 · 文件名]`，全屏模式再在卡片下方留出 10 行，用 `ratatui-image` 画出图片（该区域整块在屏内时才画，否则只剩那一行），inline 模式只有那一行 |
| 独立图片 | 工具输出中的 `Cell::Pictures` | 每张图一行淡色 `[image #n · 宽×高 · 文件名]`；全屏模式在屏内时同样用 `ratatui-image` 绘制 |
| 答复 | `delta` 增量与 `model_output` / `turn_finished` | 经 `tui-markdown` 渲染后的样式文本 |
| 叙述 | 工具调用之间的模型中间文字 | 与答复同样保留渲染，不因工具运行而丢弃 |
| 思维链 | `reasoning_delta` 增量；重开会话时取 `model_output` 中 `function_call` 条目的 `reasoning_content` | 精简模式对纯思考组渲染一行 `▸ 思考 · N 字`（仅在后接执行时合并为调用组）；折叠模式显示一行淡色 `▸ 思考 · N 字`，`Ctrl+O` 切到轻度或完全展开后在其下列出前 12 行或全文；`Ctrl+T` 完整记录总是展开 |
| 执行 | `execution_started`、`execution_finished` | 成功标记 `✓`（不重复 `exit 0`），语言与耗时用次要色、命令首行用正文色；失败标记 `!` 与 `exit N`（或 `失败`）用错误色；展开代码与输出铺 `code_bg` 表面色与 `body_fg`，运行中代码用正文色 |
| 网络搜索 | `Cell::WebSearch`（实时进度与 `web_search` 事件） | 标题卡片展示后端、查询词、结果条数/错误状态及前若干条来源与额外引用（精简 3 条、折叠 5 条、轻度 8 条、完全全部）；有结果或引用时末尾提示 `点击或 /sources 查看、复制、引用` |
| 上下文压缩 | `Cell::Compaction`（`context_compact` / `compact_failed` / `compact_skipped`） | 粗体 `◈` 状态行（如自动/手动压缩原因及前后 token 估算对比） |
| 表格与面板 | `ui_table`、`ui_panel` | `ui_table` 渲染带标题的 Markdown 表格卡片；`ui_panel` 渲染标题、`r<revision>`、正文与 `[操作]` 标签，全屏按 `id` 就地更新更高修订版，inline 因回滚区不可变而只补印最新修订版（不重放历史） |
| 提示 | `control/apply` 报告、模型切换、`result_published`、`goal_blocked` 与折叠结果 | 单行淡色状态提示（`result_published` 展示发布标题、正文与产物清单） |
| 错误 | `turn_failed` 与连接错误 | 红色标记与原因说明 |

回合运行期间，未闭合的流式答复和正在运行的程序留在底部实时区。答复文本使用 `pulldown-cmark` 识别闭合块：已经闭合的段落、列表、表格和代码块即刻写入上方回滚区，未闭合尾部留在底部持续刷新，确保代码块与表格整体闭合后才写入、不会被切开（表格在分隔线之后仍可能接收正文行，所以只有走到表格之后的块才提交）。程序开始即带计时器显示，完成后进入回滚区：`Ctrl+O` 随时在精简（默认）、折叠、轻度展开（前 12 行代码、后 20 行结果，diff 保留前 40 行并着色）和完全展开（全部代码和结果，被截断时附上 `outputId`）之间循环。精简模式把连续的思考与成功执行合并为一行 `▸ N 次调用 · 最近 <语言>   <耗时>`（运行中为 `▸ N 次调用 · 正在执行 <语言>   <秒>s`，回合进行中且可能继续增长的尾部组留在实时区），仅有思考且不接执行时渲染为 `▸ 思考 · N 字`；失败的执行单列且最多两行：标题加提取的短原因（依次取结构化 JSON `error`、Python traceback 末条异常、Rust panic 与位置、HTTP 4xx/5xx 状态与短消息或末条非空行，截断至 200 字符）。折叠模式中成功的执行只有一行标题，失败的执行另带结果最后 3 行。

全屏模式下按 `Ctrl+X v` 进入正文选择（`↑↓` 在可展开记录间移动、`Enter` 切换当前项、`Esc` 返回输入且不取消回合；输入文字、`Ctrl+V` 等任意 `↑`/`↓`/`Enter`/`Esc` 之外的按键都会自动退出正文选择），或直接单击时间线记录（拖动选择不触发；`Timeline::cell_at` 按 `Timeline::spans` 定位，点击折叠组行展开其最后一次调用，打开的成员各自拥有行范围）。单次执行以 `(seq, call_id)` 为键记录在 `tab.exec_open`，单独展开后忽略全局档位按 `Detail::Light` 显示；`Cell::Reasoning` 与 `Cell::Changes` 以记录索引记录在 `tab.cell_open`，单独展开后忽略全局档位按 `Detail::Full` 显示；点击非空 `Cell::WebSearch` 直接打开 `/sources` 来源弹窗。选中项每行左侧 `┃` 或 `▸` 变为 `›`，状态在重绘、改尺寸和切标签页时保留，切换 `Ctrl+O` 全局档位时清空（`tab.exec_open` 与 `tab.cell_open` 一并重置）。inline 模式可用 `/expand [n]` 在分页器中查看倒数第 `n` 次执行的轻度展开，不改动草稿。回合改过文件时，最后一次执行之后有一张由 `workspace_changed` 事件生成的改动卡片：精简为单行 `✎ 改动 N 个文件  +a −b`，折叠附文件名，轻度展开每个文件显示前 40 行着色 diff，完全展开显示全部 diff，`Ctrl+T` 总是完整 diff。完整记录同样可在 `Ctrl+T` 浏览。思维链在答复正文开始前留在底部实时区，正文第一段增量或该次回复的 `model_output` 到达时写入回滚区，排在答复之前；已经实时显示过的思维链不再从 `model_output` 重复写入。`Ctrl+O` 的详情档位作用于所有标签页，状态只保存在本次 TUI 运行的内存里；普通 inline 模式切换后按记录列表重写回滚区，`praxis chat` 紧凑 inline 模式为保留用户终端历史而不清屏重写，仅影响后续新输出和底部实时区。Markdown 渲染通过 `tui-markdown` 开启代码高亮，隐藏原始 `#`、`>` 和围栏符号；代码块内部不自动折行，超宽行可在 `Ctrl+T` 横向滚动查看。已提交的 `Cell::Assistant` 正文（流式 `tail` 保持文本渲染避免半截公式抖动）在支持 `Kitty`/`Sixel`/`Iterm2` 的全屏终端里复用后台 `vector_diagram` worker 和 `Pictures` 缓存渲染顶层块公式（受隔离的本地 `latex` + `dvipng --nogs`：禁 shell escape、禁用危险原语、剥离 `TEX*` 环境变量、`openin_any=p`/`openout_any=p`、限时与进程组终止）及 `mermaid`/`vega-lite` 矢量 PNG，图片槽位按 `>=2x` 自然尺寸占位并通过 `Pictures::revision` 触发 `Timeline` 锚点稳定重排；`Halfblocks`/`Off`、渲染中或失败时退回跟随主题透明背景的 Unicode/文本图（块公式超宽退回单行避免分数线折断），再退回源码。选中图片占位区或完整选中回退公式时复制原始 LaTeX/图表源码。公式与图表输出格式规范仅放在内置技能 `praxis-charts`，`crates/praxis-daemon/src/context.rs` 的 `BASE` 不写格式规则。

## 事件循环与交互协议

驱动主循环通过 `tokio::select!` 同时监听终端键盘/鼠标事件（crossterm `EventStream`）、Daemon JSON-RPC 通知与 60 fps 帧合并重绘定时器，每次唤醒批量消费就绪事件后再按需重绘，无状态变更不写终端。打开 TUI 时界面首先绘出输入框，异步连接本地或经 SSH `--remote` 指定的 Daemon，若后台尚未就绪则状态行显示 `连接中` 而输入草稿不受阻塞。当 `--remote <host>` 未指定 `--workspace` 或 `--session` 启动交互 TUI 时，驱动层先调用 `pick_remote_target` 弹出全屏远端目标选择器，列出远端工作区与最近会话，也支持直接输入 `/` 或 `~` 开头的远端路径进入工作区。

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

只读查询（`/context`、`/usage`、会话列表）由 Daemon 通过只读 WAL 连接立即返回，不等待正在写入的回合。每个窗口额外持有按 `project` 过滤的 `events/watch` 长订阅（见 [Bridge 支撑能力](bridge.md#全局生命周期订阅-eventswatch)），即使某会话处在后台标签或终端刚空闲，也能即时获知收件箱、回合起止及需要用户批准的 `decision_opened`；待决定确认框弹出后由先到 `decision/answer` 生效并关闭其他终端的同编号弹窗。`kind="question"` 的事项弹出提问框（[`popup.rs`](../../crates/praxis-tui/src/popup.rs) 的 `Ask`），每页一题，全部答完后发出带 `answers` 的 `decision/answer`，`Esc` 发出 `accepted=false`；无选项无表单字段的纯文本题直接进入编辑框，`type="form"` 表单支持 `text`、`number`、`select` 字段（必填标 `*`，预填默认值，校验失败就地提示而不关闭或清空输入，`↑↓`/`Tab`/`Shift+Tab` 切字段、`←→`/`Space` 切换 `select`、`Enter` 下一项或提交、`Ctrl+S` 直接提交）；全屏模式绘制时记下每个选项或表单行所在位置，点击据此选中或触发。`kind="escalate"` 弹出确认框，标题为“允许在 sandbox 外运行一次 · <理由>”，正文展示完整程序源码，按 `Ctrl+C` 与写入审批一样会拒绝并同时取消回合。

## 输入与按键路由

输入框基于 `ratatui-textarea`，终端支持时开启 kitty 键盘增强协议以识别 `Shift+Enter`。按键遵循单焦点与弹窗栈路由：始终交给最顶层弹窗（按 `Esc` 逐层退出弹窗 → 正文执行选择 → 恢复命令面板填入前的草稿 → 缩回展开的编辑框 → 取消队列编辑 → 取消活动回合）；在 `decision` 确认弹窗中拒绝撤销写入（`n` 或 `Ctrl+C`）不会误触发取消回合，仅写入审批时的 `Ctrl+C` 会同步请求取消当前回合。关闭带未发送草稿的会话标签页时，草稿（文字、粘贴占位、图片与光标）按 `(远端目标, session_id)` 保存在本次 TUI 进程内存中，重开该会话时自动恢复。

| 按键 | 行为 |
| --- | --- |
| `Enter` | 提交输入；会话忙碌时发入收件箱排队，全屏草稿非空提交后自动恢复自适应高度 |
| `Shift+Enter` / `Alt+Enter` / `Ctrl+J` | 插入换行 |
| `Alt+E` / `Ctrl+X z` | 在自适应、半屏、全屏编辑高度间循环，保留草稿 |
| `Ctrl+A` / `Ctrl+E` / `Ctrl+B` / `Ctrl+F`；`Alt+B` / `Alt+F` | 行首 / 行尾 / 左右移；按词左右移 |
| `Ctrl+D` / `Ctrl+H` / `Ctrl+U` / `Ctrl+K` / `Ctrl+W` / `Alt+D` / `Ctrl+Y` | 删字 / 退格 / 删至行首 / 删至行尾 / 删前词 / 删后词 / 粘贴；编辑撤销用 `Ctrl+_` 或 `Ctrl+7` |
| `↑` / `↓` | 补全菜单开启时移动选择；否则在空草稿或首/末屏幕行翻阅已发送历史输入 |
| `Tab` | 补全斜杠命令、`$skill`、`@file`/`@session:` 或工作区路径（通过 `workspace/complete` 查询，需参数命令自动留出尾随空格） |
| `Alt+↑` / `Alt+↓`；`Alt+Shift+↑` / `Alt+Shift+↓` | 在主输入框内逐条浏览并原位编辑待交付队列消息；上/下调整队列顺序 |
| `Ctrl+Z` | Unix 挂起 TUI，Daemon 继续运行，输入 `fg` 恢复；Windows 切换编辑最近一条待交付消息 |
| `Ctrl+O` | 循环切换执行和思维链的详情：精简、折叠、轻度展开、完全展开（并清空当前标签页的单条展开状态） |
| `Ctrl+X` `e` | 把草稿写入临时文件，让出终端交给 `$VISUAL` / `$EDITOR`（默认 `vi`），退出后读回草稿并整屏重绘 |
| `Ctrl+X` `k` | 打开全屏命令面板（`/palette`），复用命令表与导航键并支持搜索、状态标注和保留图文草稿 |
| `Ctrl+X m` | 查看图表，`Tab` 切换文本与源码，`i` 或 `Enter` 高清预览，`p` 导出 PNG，`v` 导出 SVG，`s` 保存源码，`c` 复制源码 |
| `Ctrl+X` `b` / `o` / `q` / `v` / `a` | 开合旁路多轮对话（`/btw`，不破坏主草稿）/ 回复大纲（`/outline`）/ 待交付队列面板（`/queue`）/ 全屏正文执行选择（`↑↓` 移动、`Enter` 单条展开或收起、`Esc` 返回，其余键自动退出选择）/ 打开 ACP Agent profile 选择器（`/agent`） |
| `Ctrl+T` / `Ctrl+P` / `Ctrl+G` | 打开全屏历史分页器 / `project` 会话选择器 / 多会话看板 |
| `F1`，或输入框为空时按 `?` | 打开快捷键帮助并附带当前能力状态（`?` 为单字节，经 SSH 稳定送达；不用 `Ctrl+H`，因为部分终端的退格键发送的就是 `^H`）；全屏模式下也可点击提示行的 `F1 / ? 帮助` |
| `PageUp` / `PageDown`；`Alt+PgUp` / `Alt+PgDn` | 全屏模式下翻动对话时间线（滚轮同样可用）；跳转上一条/下一条助手回复 |
| `Ctrl+X g` / `Ctrl+Home`，`Ctrl+X r`，`Ctrl+X G` / `Ctrl+End` | 全屏模式下跳到对话开头 / 最近一条回复置顶 / 跳到底部并继续跟随 |
| `Ctrl+X` 后接 `n` / `w` / `1`..`9` / `h` `l` / `p`；`Ctrl+Tab` / `Ctrl+Shift+Tab`；`Alt+1`..`Alt+9`、`Alt+←`、`Alt+→`、`Alt+W` | 新建 / 关闭当前标签页（不中断后台回合）/ 跳至第 N 标签页 / 相邻标签页 / 会话选择器；Alt 系列保留 |
| `Ctrl+C` | 回合运行中取消回合；空闲有草稿时清空；空闲无草稿时 2 秒内连按两次退出 |
| `Ctrl+D`（空输入）/ `Ctrl+Q` | 退出 TUI，后台回合继续在 Daemon 中运行 |

多行粘贴时，超过 10 行或 1000 个字符的内容在草稿内折叠显示为 `[粘贴 #n · L 行]` 占位符，提交时按原文展开并保留全部缩进与尾随空白（仅在识别是否为空白或解析斜杠命令时检查修剪文本）。

## 运行中的消息

回合执行期间通过输入框发出的普通消息通过 `inbox/queue` 即时提交 Daemon 保存，不滞留本地终端，因此切到其他标签页或关闭终端也不会丢失待办；待交付列表（收件箱）直接呈现在状态行上方并完全由 `inbox_queued`、`inbox_steered`、`inbox_redirected`、`inbox_dismissed` 及带 `source_seq` 的 `user_message` 事件流推导重建。来自其他会话或远程渠道的消息会同时标出发送来源。

回合取消或失败后，先前排队的消息继续保留在收件箱待命，用户可按 `Alt+↑` 无损编辑、打开 `/queue`（`Ctrl+X q`）管理（`p` 暂停/恢复整队、`K`/`J` 调整顺序、`e`/`Enter` 编辑、`d`/`Backspace`/`Delete` 删除、`w` 取回草稿、`s` 转补充、`r` 转改向、`R` 恢复已暂停项，标题 `[暂停]/[恢复] [上移] [下移]` 支持点击）或用 `/requeue <seq> [新内容]` 以 `inbox/queue`（带 `replaces`）重新排队。`/steer`、`/redirect` 与 `/interrupt` 附上当前 `turn_id` 发送，排队消息、`/steer` 与 `/redirect` 的图片随各自 RPC 的 `images` 提交并由 Daemon 存储、随交付的 `user_message` 发给模型；`steer` 在收件箱中依次显示 `补充 待交付`、`补充 已进入` 与回合关闭未及送达时的 `补充 保留`。`/pin <seq>` 与 `/unpin <seq>` 针对会话历史中 `user_message` 的 `seq` 执行；而 Windows 下的 `Ctrl+Z`、`Alt+↑` 与 `/requeue <seq>` 针对收件箱排队事件的 `seq` 执行。回合进行中除收件箱操作与不互斥的控制或只读查询外，会修改模型、上下文、目标或执行磁盘操作的命令会被拒绝并提示 `等待当前回合结束`，具体命令表见 [CLI 与 TUI 手册](../cli-and-tui.md#斜杠命令)。

## 命令面板、会话选择器与看板

命令面板（`Ctrl+X k` / `/palette`）复用 `COMMANDS`（不含 `/palette`）与导航键（`Ctrl+X h`/`l`、`Ctrl+T`、`Ctrl+O`），按 `nucleo` 模糊匹配并将完全匹配命令名或单词的条目排前。每行前缀标明状态：`可用`（选中即直接执行）、`填入`（把当前编辑框快照连同文字、粘贴、图片与光标存入 `palette_draft`，填入 `<命令> ` 供补齐参数，按 `Esc` 恢复原草稿），或不可用原因（如回合忙碌、未连接、无活动会话或新标签页有未发送草稿）。

所有选择框（`/login`、`/model`、`/schedule`、`/permissions`、`/trust`、`Ctrl+P`、`Ctrl+X k` 与 `/` 命令菜单）共用同一套列表：顶部一行搜索（`/schedule` 除外），用 `nucleo` 做模糊匹配并按得分排序，多个词须全部匹配；`PgUp` / `PgDn` 翻页，标题显示页码。`Ctrl+P` 会话选择器与保存开放标签页的 `tui-tabs/` 均按 **`project`** 归并（git 主检出：git common dir 设了 `core.worktree` 时按它解析，否则取公共目录上级；非 git 目录为其自身），因此主仓库与其下的 git worktree 看到一致的会话列表与恢复标签。选择器标出当前会话（`当前 `），异步刷新绑定标签 ID 与选择器实例防止旧结果覆盖新视图；按工作区分组（当前工作区在前，标题行不可选中），组内按最近活动由新到旧展示绰号或标题（空会话标 `（空会话）`）、工作区目录名、运行状态、等待决定标记、失败标记、待交付数与折叠子会话计数（`▸ N 个子会话`），默认折叠子会话与已归档会话；等待决定的子会话不折叠，状态行的 `Ctrl+P` 提醒因此总能找到它，按 `Ctrl+A`（或 `/sessions archived`）可切换显示已归档会话（行尾标注 `[archived]`）。选择器右侧提供只读历史预览（经 `session/historyPage` 拉取最近 100 条事件回放进独立 `Tab`，不发 `Attach`；若该会话已在标签页加载则直接复用），显示最近提问、最近回复与当前运行代码：全屏且宽度 ≥ 110 列、高度 ≥ 18 行时自动双栏（左栏宽 `((width - 3) * 2 / 5).clamp(36, 52)`），否则和 inline 模式一样按 `Tab` 切换预览焦点（`↑↓` / `PgUp` / `PgDn` 滚动，`Tab` / `Esc` 返回列表，`Enter` 进入会话）。

`Ctrl+G`（`/board`）全屏展开同一 `project` 下的全部分组、父子缩进、实时进展与最多四格同屏对比。顶栏显示 `输入 <会话> · 动作 <目标> · 合计 <费用>`（及生效中的 `/搜索`、`#标签`、`分格 N/4`）。刷新时固定选中目标会话，若目标已从列表消失则清空 `input` / `answering` / `edit` 并取消选中，避免后台刷新静默切换操作目标。成本按 `own_cost_usd` 仅统计会话自身的 `model_usage`（任一请求缺价则记为 `未知`），右侧预览区分别展示 `自身` 与 `子树` 费用。按键包括：`/` 搜索（ID/标题/目录/名称）、`#` 按标签筛选、`t` 设置标签、`p` 置顶/取消整棵子树、`←`/`→` 折叠/展开子树（折叠时若后代等待决定则标 `!N待决定`）、`Esc` 先清除筛选再退出、`Tab` 切换分格模式、`Space` 勾选（最多 4 个）、`m` 排队消息、`s` 补充、`x` 取消回合、`a` 应答决定（提问仅可拒绝）、`Enter` 打开或切至对应标签页。看板的“自上次查看”摘要由进度区已读取的记录直接算出，不调用模型：完成与失败的回合数、执行次数与失败数、待回答的问题与决定、最近答复的最后一行。各会话的上次查看位置（历史游标）只保存在 TUI 进程内存里，启动时的游标之前算已看过；列表行的 `● 新` 来自 `events/watch` 的回合结束与 `decision_opened` 事件。

`/login`（不带参数）打开账户选择框：未保存凭据的 provider 直接提供登录入口；已有凭据的 provider 逐条列出已保存账户（标注 `active` 或 `saved`），选中即切换全局启用账户；末尾另提供 `add named account`（录入指定 provider 的命名账户）与 `custom provider`（交互录入基址、API 格式与 API key 并同步模型）。

## 斜杠命令

斜杠命令只在 TUI 输入框内解析，其余入口通过子命令表达对应意图，Core 本身只接收结构化操作。在输入框输入 `/` 会打开补全菜单，列出匹配的命令，并把当前选中项（默认第一项）的说明段落显示在菜单下方（暗色）；按 `Enter` 时，无参数命令与 `/model` 模型预览项会直接提交执行，属于 `takes_argument` 的带参命令（如 `/steer`、`/find`、`/open` 等）填入 `<命令> ` 保留给用户补齐参数；继续输入参数（如 `/steer fix the test`）后菜单只保留该命令并继续显示它的说明，直到输入不再以该命令开头。精确别名（`/exit`、`/resume`、`/delete`、`/permission`）与紧跟非 ASCII 字符的命令（如 `/plan重构认证`，由 `split_non_ascii_command` 拆分）会跳过模糊补全菜单以免拦截 `Enter`。垂直空间不足时先去掉说明，再缩短菜单。`/help` 与 F1 帮助仍按一行摘要列出命令。

| 用途 | 命令 |
| --- | --- |
| 帮助、诊断与退出 | `/help`、`/palette`（`Ctrl+X k`）、`/doctor`、`/status`（全屏概览，含 `await praxis.capabilities()` 能力状态、MCP 可用性、Bridge、Daemon、日志统计与全局用量）、`/version`、`/quit`（别名 `/exit`） |
| 账户与模型参数 | `/login`（支持参数 `<provider> [--account <name>]` 或 `custom [<provider>]`）、`/logout <provider> [--account <name>]`、`/auth use <provider> [--account <name>]`、`/auth status`、`/models [refresh]`（选择器显示已知 `窗口 <context_window>`）、`/model [名称]`、`/effort [级别]` |
| 显示与侧栏 | `/images [auto\|halfblocks\|kitty\|sixel\|iterm2\|off]`、`/sidebar [auto\|off\|compact\|full]` |
| 标签页、看板、Agent 与会话 | `/new`、`/close`、`/board`、`/sessions [archived]`（别名 `/resume`，弹窗内 `Ctrl+A` 切换显示已归档会话）、`/archive [会话 ID]`、`/unarchive [会话 ID]`、`/agent [profile]`（`Ctrl+X a` 打开 ACP profile 选择器或直接启动外部 ACP 会话）、`/name <名字>`、`/watches`、`/worktree [会话 ID]`、`/artifacts [ID] [输出路径]`、`/jobs`（持久任务每秒刷新并排在临时进程与子会话之前，`Enter` 进入 64 KiB 尾缓冲实时日志，上滚暂停、`End` 跟随、`s` 停止）、`/schedule [<spec> <prompt>]`（选择器支持 `Enter` 证据、`b` 失败诊断草稿、`r` 重跑、`d` 删除）、`/fork [<prompt>]`、`/handoff [--file\|-f <路径>]... [--output\|-o <路径>] [--through-seq <N>] [--before <N>] [--after <N>] [--format prompt\|bundle] [说明]` 与 `/handoff show <ID> [--output\|-o <路径>]`（经 Daemon `session/handoff` 生成紧凑摘要与纯 shell CLI 指针，不依赖 Python；保留当前草稿，绝不自动发送）、`/btw [<question>\|tab [prompt]\|clear]`（多轮旁路对话，每标签保留多轮记录、草稿、阅读位置、流式增量与 `failed`，顶部标注“继承当前上下文（含运行中回合，仅供参考）”，不入主历史；`Ctrl+X b` 开合不破坏主草稿，折叠态复用 `dynamic_line` 提示状态；浮层内 `Ctrl+R`/`/retry` 重试 `failed` 且不覆盖追问草稿，`Ctrl+T`/`/tab` 派生新标签、`Ctrl+Y`/`/copy` 复制、`Ctrl+N`/`Ctrl+L`/`/clear` 新话题、`Ctrl+C` 取消、`Esc` 收起） |
| 导航、搜索与回顾 | `/outline`（`Ctrl+X o`，`Ctrl+F` 分叉、`Ctrl+R` 重新提问）、`/timeline`、`/sources`（查看最近网络搜索结果与引用，支持复制与插入引用）、`/source <seq>`、`/jump <编号>`、`/find <关键词>`（当前会话内搜索，支持内联过滤 `kind:`/`since:`/`until:`/`sort:`/`-排除词`/`"短语"`）、`/search [--project 路径] [--session ID] <关键词>`（无参数打开交互搜索；支持 `kind:`、`since:`、`until:`、`sort:`、`session:`、`project:`、`group:`、`-排除词`、`"短语"`）、`/rewind`、`/recap [会话 ID\|deep]`（`deep` 走计费 `/btw`） |
| 运行中干预与恢复 | `/steer <text \| #seq>`、`/redirect <text \| #seq>`、`/interrupt [text \| #seq]`、`/queue [#seq <新内容> \| <text>]`、`/requeue <seq> [新内容]`、`/dequeue [seq]`、`/drop [seq \| all]`（别名 `/delete`）、`/cancel` |
| 输出查看与文件撤销 | `/open <路径[:行]>`（Markdown 默认富预览、CSV/TSV 默认 `csv` crate 表格网格（`A/B/C` 列标、1 起行号与值栏、无自动类型转换、短行不补齐、仅绘制视口支持十万行、`H` 切首行表头、`Enter`/`e` 改格、`Shift+方向`/拖选/行列标题选区、`c` 复制 TSV、粘贴 TSV 整批校验（含单列空记录行、冻结目标记录 ID 不改隐藏行）一步撤销重做、`m` 表格菜单支持行列增删移动复制及显式应用排序（仅重排可见槽位）、`f` 筛选（`关键词` 或 `列=值`）、`o` 数值/字典序临时排序、`t` 统计（有效数/空值/非数值/重复/合计/均值/最值，空值不计零）、`P` 绘图（复用 `chart_svg` 与 `vector_diagram` 弹窗，折线/柱状/散点/直方图，支持 PNG/SVG/源码导出，空值不伪装为零）、`E` 导出筛选或选区到新文件（不影响原文件）、`F` 冻结前 N 列、`[`/`]`/`0` 调列宽、`/`/`n`/`N`/`S` 查找替换、`p`/`Tab` 切源码保留未改原字节、CRLF 记录行尾与引号内 LF、`H` 与光标记忆及单栈撤销，活跃单元格编辑纳入脏保护/鼠标移动提交/编辑态粘贴与 `Ctrl+S` 提交，归档表格只读，解析失败留源码报位置），按 `(remote, workspace, path)` 记忆模式；`p`/`Tab` 切模式、`/` 搜索（`n`/`N` 跳转，源码行号与命中高亮）、`S`（编辑态 `Alt+R`）替换全部、`x` 切换任务复选框（跳过代码块、单栈撤销）、`e` 进入 `TextArea` 编辑（宽度 ≥ 120 列自动源码+实时预览分屏跟随光标段落，80 列自动单栏；`Ctrl+S` 保存、`Ctrl+Z/Ctrl+_`/`u` 撤销、`Ctrl+Y` 重做、`A` 另存新文件，保留 BOM/CRLF/末尾换行及混合换行无损；保存绑定快照与编辑代次，在途刷新不覆盖脏缓冲，冲突锁定已查看对比版本支持 `c`/`R`/`O`/`A`；所有用户退出路径逐个确认脏文件）、`v` 聊天+文件并排（仅宽度 ≥ 125 列每侧 ≥ 60 列启用）、`f` 日志跟随、`r` 手动刷新（前台约每秒及 `workspace_changed`/回到文件单在途 `if_revision` 检查，离底保锚点、关页即停）、`o` 目录、`l` 链接与 `#锚点`、`b`/`Backspace` 返回、`@` 交接选区给当前输入/BTW/新 Agent（含相对路径、rev、源行/过滤后真实行号/`TextArea` 选区或压缩非连续原始记录与列名；总引用 ≤2 KiB 内联，超限仅引已保存位置且超限非连续拒引，打开时绑定快照防刷新错位，保留草稿且不自动发送；模型可经 `praxis.ui.open_file(path, mode="preview", line=None)` 在所属会话发可点击提示，不抢焦点、不授额外权限）、`Esc` 返回来源会话、`Ctrl+X w` 关闭）、`/files`（`nucleo` 模糊搜→快看→`Enter` 固定不重读，软链规范路径去重、`@` 引用）、`/preview <路径[:行]>`、`/edit <路径[:行]>`、`/diff` 中 `o`/`p` 快看、点击路径快看（拖动复制）、`/artifacts <ID>` 只读归档预览（截断保留合法 UTF-8 前缀）、CLI `praxis open <路径[:行]> [--preview]`（同入口支持 JSON 树与 `o` 路径定位、`.mmd`/`.mermaid` 与 `.svg` 预览↔源码、`.png`/`.jpg`/`.webp`/`.gif` 只读缩放 `+`/`-`/`0` 与 `c` 复制引用及元数据降级、`.diff`/`.patch` 着色、`.log` `F` 无损过滤）、`/expand [n]`、`/copy`、`/diff [提交]` 与 `/diff turn t1 [t2] [-- 路径]`、`/revert` |
| 上下文管理与提炼 | `/context [history]`、`/usage`、`/fold [seq]`、`/unfold`、`/pin <seq>`、`/unpin <seq>`、`/compact`、`/reload`、`/refine [global]`、`/distill [global] <goal>`（支持 `global` / `--global` 写入全局 `<config_dir>/skills/`） |
| 拷问 | `/grill <主题>` |
| 目标 | `/goal`、`/goal [--check "<COMMAND>"] <text>`、`/goal clear` |
| 自主模式 | `/auto [unlimited] [interval=10m] [turns=20\|0\|none\|unlimited\|inf] [time=1h\|0\|none\|unlimited\|inf] [cost=<美元\|none\|unlimited\|inf>] [<目标>]`、`/auto off`（除预算耗尽、目标完成、用户/Daemon 停止外，目标无 `--check` 且 Todo 全部完成时以 `all todos done` 停止，或触发 `goal_blocked` 时以 `blocked: <reason>` 停止） |
| Todo | `/todo`：打开编辑弹窗（`a` 新增、`e`/`Enter` 编辑、`p` 设置阶段、`d` 删除、`Space` 切换状态、`Shift+↑/↓` 移动、`Esc` 关闭） |
| 模式 | `/plan`：切换 build / plan 模式；`/plan <任务>`（含 `/plan重构认证` 等无空格非 ASCII 写法）直接切入 plan 模式并立即发送（若已在 plan 模式且忙碌则入队排队，在 build 模式忙碌时报错）；状态栏（及侧栏）在 plan 模式下显示 `plan` |
| 权限 | `/permissions`（别名 `/permission`）：打开选择框选择 `只读` / `低权限模式` / `自动` / `完全访问` 并标出当前值（选 `自动` 可勾选网络、GPU 与额外可写目录），也支持 `/permissions <名称> [--network\|--no-network] [--gpu\|--no-gpu] [--writable <path>]`；状态栏与侧栏显示当前有效预设及扩展授权，切换后同步刷新会话能力与上下文窗口 |
| 项目信任 | `/trust` 打开选择框，`/trust on`、`/trust off` 设置当前项目，`/trust all on`、`/trust all off` 设置主机默认值；信任状态保存在 `<state_dir>/trust.toml`（修改项目配置文件不自动失效） |
| 夜间迭代 | `/overnight time=8h interval=10m <目标>` 可跨 Todo 批次续跑。两种模式均从上次自动回合开始计时，忙时只在结束后续一次。`/auto interval=0` 清除间隔，`/overnight off` 停止。 |
| 只读环境状态 | `/config`、`/skills`、`/mcp` |

## 代码分层与测试

TUI 代码拆分为三层：状态层（[`state.rs`](../../crates/praxis-tui/src/state.rs)、[`app.rs`](../../crates/praxis-tui/src/app.rs)、[`board.rs`](../../crates/praxis-tui/src/board.rs)）纯内存处理终端输入与 RPC 帧并产出渲染数据与副作用清单；渲染层（[`view.rs`](../../crates/praxis-tui/src/view.rs)、[`cell.rs`](../../crates/praxis-tui/src/cell.rs)、[`term.rs`](../../crates/praxis-tui/src/term.rs)）将记录增量写入终端回滚区并绘制底部区域，或绘制全屏布局与全屏视图；驱动层（[`driver.rs`](../../crates/praxis-tui/src/driver.rs)）运行异步事件循环并管理终端模式与 RPC 连接。端到端测试固定使用 inline 模式（它们读取回滚区）；全屏布局的点击、选择复制由状态层测试直接驱动。

自动化测试（[`crates/praxis-tui/src/tests.rs`](../../crates/praxis-tui/src/tests.rs) 与 [`tests/tui/`](../../tests/tui)）直接驱动状态层并借助 `vt100` 仿真终端校验屏幕行与回滚区输出，结合 `insta` 快照覆盖首帧不等待 Daemon、流式 Markdown 分块提交、执行摘要含 `outputId`、宽度变化后按新宽度重写回滚区、弹窗优先拦截 `Esc`、后台收件箱状态同步以及 `tui-tabs/` 按 `project` 恢复等核心场景。

## ACP Agent 标签页

TUI 通过 `/agent`、`/agent <profile>` 和 `Ctrl+X a` 选择并启动外部 ACP Agent。打开后的 ACP 会话复用现有 `TabEntry::Session` 状态机，不引入第二套标签页状态：标签栏在昵称旁显示 `[acp:<profile>]`，状态栏显示 `acp:<profile>`，`/sessions` 选择器同样标记 ACP 后端；外部 Agent 发出的权限请求通过现有 `Popup::Confirm`（`ACP 权限确认`）交由用户显式同意或拒绝。
