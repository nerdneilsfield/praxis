# Praxis · 从 M21 到有效工作的成本

[总规范](../design/SPEC.md) 定义目标和边界。这里记录从 M21 出发的交付顺序。开发使用 Rust、真实 shell、工作区与终端，用预设响应驱动模型调用。M23.1 前由 Bun 执行 JavaScript。常规使用产生的事件直接用于观察成本。

## 为什么按这个顺序

[MiniMax Code 论文 §2 与表 4](https://arxiv.org/html/2612.13801v1) 同时报告质量和开销。程序化调用在内部编程任务上减少 23% 的 Token 和 28% 的请求，平均分从 49.1 到 51.1。GDPval 的对应降幅为 44% 和 36%，平均分从 81.9 到 80.2。超时和提前结束计入结果。Praxis 用这些结果选择观察方向，收益以自己的任务和验收结果为准。

M21 已具备单一 execute、输出引用、会话快照、压缩、按需读取 Skills 和 MCP、后台订阅和终端仿真。M22 展示每次操作的代价。M23 让用户中断后继续工作，让模型看到超时结果和上下文占用，并允许双方主动折叠输出。M24 让另一个终端在任务执行中查看现场。

## M22 · 已实现 · P0 · 一次压缩花了多少

**使用场景**　用户完成两轮工作，执行压缩，继续提问，再查看用量。

**交付**　沿用 model_usage。记录回合、压缩、记忆整理的用途，分开显示总输入、缓存命中、未命中、输出、首字延迟和费用。压缩沿用主请求系统提示与工具声明，把交接要求附在历史末尾。账单保留前一请求、压缩和下一请求的顺序，按用途数出额外的压缩请求。模型未返回的统计保持未知。费用按供应商报告的用量和配置价格计算。

**验收**　同一会话中压缩与普通请求共享稳定前缀，压缩无工具调用。查询用量无额外推理。已知输入 3000、缓存命中 2400 时，未命中为 600。未报告命中时不显示零命中率。没有缩短历史的压缩也记录实际请求。

**源码对照**　[prefix-freeze](https://github.com/MiniMax-AI/minimax-code/blob/787f87af8420e55fb7f3c51e254db696e6eb3ab2/packages/harness/src/agent-host/execution/turn-state-layer/prefix-freeze.ts)、[checkpoint-shared-prefix](https://github.com/MiniMax-AI/minimax-code/blob/787f87af8420e55fb7f3c51e254db696e6eb3ab2/packages/harness/src/compaction/execution/checkpoint-shared-prefix.ts)、[session-cache-metrics](https://github.com/MiniMax-AI/minimax-code/blob/787f87af8420e55fb7f3c51e254db696e6eb3ab2/packages/tui/src/application/session-cache-metrics.ts)。MiniMax 的汇总把普通输入、缓存读和写相加。Praxis 先按适配器的字段语义归一化，避免把已包含在总输入中的命中量再加一次。

## M23 · 已实现 · P0 · 中断后继续工作

用户在构建中途改变方向。取消停止回合，保留已完成调用、结果和可撤销的文件变更。恢复时只为缺少结果的调用补上 interrupted 或 unknown，下一轮从实际现场继续。

模型可以为单次调用指定等待时间。超时返回 timedOut、elapsedMs 和 outputId，模型决定下一步。若用户也配置了执行期限，取两者中较短的时间，超时结果同样返回模型。

每轮向模型报告上下文占用、已知费用和缓存命中情况。用显式折叠替代 fit 对旧输出的静默改写。用户和模型共用同一工作视图，凭 outputId 或事件序号取回原文。遇到窗口溢出时展示折叠和 /compact 入口。

**验收**　改完文件后中断下一次调用，继续对话时模型能看到已完成的结果和中断位置，用户能查看差异并撤销。单次等待超时后，模型收到耗时和输出引用，回合继续。折叠后按引用能读回原文，SQLite 原始事件不变，折叠本身不发起模型请求。

## M23.1 · P1 · 让工作区直接运行程序

**执行入口**　采用 [Core 的目标接口](../design/core.md)。Rust 按会话复用 Bash 与 Python，普通命令、仓库脚本和一次性程序共享执行记录、超时、取消、输出归档与撤销。模型通过 shell 和 python 分别使用两个独立的命名空间。已有程序需要 Bun 时仍可自行调用。

**宿主能力**　把输出、历史、进程、Skills、MCP 和委派接到同一个 Praxis CLI。子命令通过当前回合连接访问宿主，独立查询直接读 SQLite。直接运行和 Daemon 模式共用 Rust 处理函数。替换执行入口时一并移除旧 worker、重复的文件与 Git 包装、工具声明和专用提示，避免两套接口长期并存。

**并发与日志**　程序用语言自带的并发能力安排独立工作。宿主在等待命令结束时仍能同时处理来自该程序的请求。输出按字节游标续读，程序可只返回聚合结果。

**验收**　同一条命令在前台与后台都能完成。一个脚本并发访问历史和慢速外部服务，先完成的读取可以先消费。取消时终止该回合的活动任务。分段读取编译日志与一次读取结果一致，未匹配行也推进游标。普通命令和宿主子命令在未安装 Bun 的环境中也能运行。启动后台任务的 shell 退出后，下一次调用仍能读取它的输出。

**源码对照**　[ptc-tool-executor](https://github.com/MiniMax-AI/minimax-code/blob/787f87af8420e55fb7f3c51e254db696e6eb3ab2/packages/agent-core/src/pi-turn-runner/ptc-tool-executor.ts) 分离子调用显示与程序结果，[bounded-tool-search](https://github.com/MiniMax-AI/minimax-code/blob/787f87af8420e55fb7f3c51e254db696e6eb3ab2/packages/agent-tools/src/mcp-disclosure/bounded-tool-search.ts) 限制发现结果。

## M23.2 · P1 · 能力发现、委派和上下文

**目录**　非空时才提供 Skill 名称和一句用途、MCP 服务名称。会话开始、显式重载或压缩时更新目录，窗口内的变更从尾部告知。具体工具定义按需查询。

**委派**　`praxis delegate` 可指定模型和推理强度，省略时继承。开始执行时记录 childSessionId，按子会话归属记录用量，父任务可展开查看。

**上下文**　展示前缀、对话、工具结果分项及主要结果的 seq。压缩成功时结束旧窗口的折叠范围，保留回合重新显示原文。模型通过同一套会话命令调整视图。

**验收**　无扩展时没有目录文本，未调用的 MCP 服务不启动。父调用超时后仍能找到子会话。折叠到 20 再压缩 1–10 后，11–20 的保留回合可直接读取原始结果。原始历史和成本记录均保留。

## M24 · P1 · 跨终端接手与通知

**使用场景**　用户同时运行多个项目。打开状态页，先看到等待决定的会话，再看受阻、进行中和最近完成的工作。

**已接入跨端查询**　另一个终端通过 SQLite WAL 读取状态、用量、上下文和历史，无需等待会话写锁。MCP 连接复用共享的 Tokio 运行时。分叉复制已提交的历史，包括已取消回合的调用和结果，排除运行中的回合。

**待实现的通知**　服务从已有回合事件和待确认操作生成状态，携带工作区、任务摘要、下一步和可恢复的会话 ID。CLI 与 TUI 使用同一排序和状态定义。进度只更新原位置。同一事项只有一条提示，用户正在看的会话不重复提醒。状态来自执行记录，无须协调模型。

**验收**　同时运行两个会话，其中一个等待确认，另一个连续执行多次工具。第一项始终是待决定的问题。处理后提示消失，重新连接不重复通知。结束时分开展示完成结果和未解决问题。分别记录任务历时、等待决定时长和介入次数，不把等待时长等同人的注意力。

**源码对照**　[terminal-notifications](https://github.com/MiniMax-AI/minimax-code/blob/787f87af8420e55fb7f3c51e254db696e6eb3ab2/packages/tui/src/tui/platform/terminal-notifications.ts) 使用焦点和事件标识去重。Praxis 在状态查询和当前终端内先实现这组语义。

## M25 · queue、steer、redirect 已实现，pin、unpin 未实现 · P1 · 给执行中的工作补充约束

**使用场景**　构建运行期间，用户补充“保持 ABI 兼容”。构建继续，模型在下一次决策前看到原话。

**交付**　Daemon 持有已提交消息。queue 排入下一回合，steer 绑定当前回合，redirect 在取消结算后开启指定的新任务。Core 在工具结果配对后和最终答复提交前接收补充。pin 与 unpin 以原消息 seq 调整后续视图。完整语义见 [Daemon](../design/daemon.md)。

**验收**　另一终端补充要求后断开，原构建只运行一次，补充原文只追加一次。准备结束时收到新要求仍能继续。取消后能找回未交付消息，改向后能读取先前产物，旧队列保留且不自行续跑。固定的原话在压缩后保留一份并可追到来源。

**源码对照**　[queue-steer-workflow](https://github.com/MiniMax-AI/minimax-code/blob/787f87af8420e55fb7f3c51e254db696e6eb3ab2/packages/local-runtime-v2/src/application/conversation/queue-steer-workflow.ts) 与 [delivery](https://github.com/MiniMax-AI/minimax-code/blob/787f87af8420e55fb7f3c51e254db696e6eb3ab2/packages/local-runtime-v2/src/service/turn-system/execution/steering/side-message/delivery.ts) 区分队列项目、目标回合和实际交付。Praxis 复用会话写入者与有序事件。

## M26 · P2 · 一次工作留下一个可独立运行的工具

**使用场景**　用户输入 `/distill 把双目标定误差分析整理为 Python 工具`，再换一份标定文件直接运行。

**交付**　优先使用仓库已有脚本、Git 与 Skill。distill 是用户主动发起的便捷入口，不另建脚本仓库、提案服务或后台代理。复用 refine 的会话请求、差异预览和选择写入流程，由用户决定保存脚本或带说明的 Skill。提案展示输入、输出、调用方式、路径和示例。默认放在项目作用域。普通回合不触发提炼，模型无须把代码变成常驻提示。知识整理继续使用 refine。

**验收**　新会话能发现已接受的 Skill，另一份输入可在没有模型和原始历史时从命令行独立运行。拒绝提案不落盘。比较同一单位下的累计节省和创建、维护、装载成本，记录实际复用情况。

**源码对照**　[ptc-script-save](https://github.com/MiniMax-AI/minimax-code/blob/787f87af8420e55fb7f3c51e254db696e6eb3ab2/packages/agent-tools/src/desktop/ptc-script-save.ts) 将运行过的程序保存成可调用文件。Praxis 优先使用普通项目文件、Git 和已有 Skills，保留语言选择。

## P2 · 终端与后台服务

CLI 提供 --json，/rewind 单独回退对话视图。daemon stop --when-idle 等待当前工作结束。

## 后续取舍

- P2。若压缩实际等待显著，结合 M22 的数据决定是否异步。若多任务确实需要协调，先评估现有委派与 M24 的状态聚合能否解决。
- P3。独立应用来自已被反复使用的程序和明确的交互需求。
- 供应商路由沿用网关。
