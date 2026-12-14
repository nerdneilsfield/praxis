# Praxis · 从 M21 到有效工作的成本

[总规范](../design/SPEC.md) 定义目标和边界。这里记录从 M21 出发的交付顺序。开发使用真实 Rust、Bun、工作区与终端，用预设响应替换付费模型。常规使用产生的事件直接用于观察成本。

## 为什么按这个顺序

[MiniMax Code 论文 §2 与表 4](https://arxiv.org/html/2612.13801v1) 同时报告质量和开销。程序化调用在内部编程任务上减少 23% 的 Token 和 28% 的请求，平均分从 49.1 到 51.1。GDPval 的对应降幅为 44% 和 36%，平均分从 81.9 到 80.2。超时和提前结束计入结果。Praxis 用这些结果选择观察方向，收益以自己的任务和验收结果为准。

M21 已具备单一 execute、输出引用、会话快照、压缩、按需读取 Skills 和 MCP、后台订阅和终端仿真。接下来的第一步是让用户看见每次操作的代价，再减少数据搬运和人工值守，最后把重复工作留成可复用的程序。

## 独立审阅后的实施顺序

M22 完成后先交付 M23 的宿主执行与数据读取，再交付 M24 的跨终端操作和通知。M25 与 M26 按用户需求继续。以下判断区分实现现状、下一步工作和需要真实模型回答的问题。

- **当前事实**。Bun 根据调用 ID 关联 Promise，Rust 的 converse 循环同步完成 dispatch 后才读取下一条消息。独立调用目前会串行等待。已启动的后台进程可以重叠运行。委派继承外层执行期限，可能超时。串行等待本身不足以判定死锁。
- **质量比较**。离线仿真回答操作是否正确、是否多发请求。对于“更强的模型是否能直接提高完成率”，用用户认可的真实任务、固定输入和既定验收条件比较。分别固定模型比较运行时、固定运行时比较模型。报告验收通过数、失败原因、时间、费用和人工介入，保留返工与超时。日常开发不自动请求付费模型。
- **默认行为**。保留显式压缩和用户主动提炼。达到上下文边界时先让用户看见剩余预算、可取回的结果和压缩入口。自动压缩会增加推理请求，不能仅凭上下文缩短就设为默认。

## M22 · 已实现 · P0 · 一次压缩花了多少

**使用场景**　用户完成两轮工作，执行压缩，继续提问，再查看用量。

**交付**　沿用 model_usage。记录回合、压缩、记忆整理的用途，分开显示总输入、缓存命中、未命中、输出、首字延迟和费用。压缩沿用主请求系统提示与工具声明，把交接要求附在历史末尾。账单保留前一请求、压缩和下一请求的顺序，按用途数出额外的压缩请求。模型未返回的统计保持未知。费用按供应商报告的用量和配置价格计算。

**验收**　同一会话中压缩与普通请求共享稳定前缀，压缩无工具调用。查询用量无额外推理。已知输入 3000、缓存命中 2400 时，未命中为 600。未报告命中时不显示零命中率。没有缩短历史的压缩也记录实际请求。

**源码对照**　[prefix-freeze](https://github.com/MiniMax-AI/minimax-code/blob/787f87af8420e55fb7f3c51e254db696e6eb3ab2/packages/harness/src/agent-host/execution/turn-state-layer/prefix-freeze.ts)、[checkpoint-shared-prefix](https://github.com/MiniMax-AI/minimax-code/blob/787f87af8420e55fb7f3c51e254db696e6eb3ab2/packages/harness/src/compaction/execution/checkpoint-shared-prefix.ts)、[session-cache-metrics](https://github.com/MiniMax-AI/minimax-code/blob/787f87af8420e55fb7f3c51e254db696e6eb3ab2/packages/tui/src/application/session-cache-metrics.ts)。MiniMax 的汇总把普通输入、缓存读和写相加。Praxis 先按适配器的字段语义归一化，避免把已包含在总输入中的命中量再加一次。

## M23 · P0 · 在输出所在处完成计算

**使用场景**　一次构建产生大量重复错误。程序筛选、去重，只把关键行交给模型。后续追查可以从上次位置继续读取。

**先处理宿主调度**　让同一程序的独立只读调用能够并发，结果按原调用 ID 返回。会话事件仍由单个写入者排序。用一个慢读取和一个快读取验证快调用可以先返回，核对取消后没有遗留工作。对工具失败采用语言已有的局部错误处理能力。执行前缀中的 SDK 说明与实际函数语义一同维护。

**再处理输出**　扩展现有输出查询，返回读取位置和结束标志。复用进程读取的游标语义。Skills 与 MCP 在现有发现入口接受过滤和数量限制，按名称获取所需定义。程序消费的数据、终端预览和最终返回模型的内容分别处理。

**验收**　同一份日志分段读取与一次读取顺序一致。筛选结果可追溯到原始输出。安装更多未使用的能力后，普通请求的系统提示和工具声明保持相同，未使用的 MCP 进程没有启动。比较同一任务的执行结果和进入模型的字节数。

**源码对照**　[ptc-tool-executor](https://github.com/MiniMax-AI/minimax-code/blob/787f87af8420e55fb7f3c51e254db696e6eb3ab2/packages/agent-core/src/pi-turn-runner/ptc-tool-executor.ts) 分离子调用显示与程序结果，[bounded-tool-search](https://github.com/MiniMax-AI/minimax-code/blob/787f87af8420e55fb7f3c51e254db696e6eb3ab2/packages/agent-tools/src/mcp-disclosure/bounded-tool-search.ts) 限制发现结果。使用现有 Code Mode 函数，避免再建一个工具注册中心。

## M24 · P0 · 离开终端也知道何时回来

**使用场景**　用户同时运行多个项目。打开状态页，先看到等待决定的会话，再看受阻、进行中和最近完成的工作。

**先修跨端操作**　另一个终端查看运行中会话的用量、上下文和已有答复时，不应抢占写锁。分叉只使用已完成的历史。失效的套接字不代表服务在线。空状态下查询未知会话不创建数据库。TUI 对命令参数错误就地提示，明确提供发送斜杠原文的方式。

**再处理通知**　服务从已有回合事件和待确认操作生成状态，携带工作区、任务摘要、下一步和可恢复的会话 ID。CLI 与 TUI 使用同一排序和状态定义。进度只更新原位置。同一事项只有一条提示，用户正在看的会话不重复提醒。状态来自执行记录，无须协调模型。

**验收**　同时运行两个会话，其中一个等待确认，另一个连续执行多次工具。第一项始终是待决定的问题。处理后提示消失，重新连接不重复通知。结束时分开展示完成结果、检查结论和未解决问题。分别记录任务历时、等待决定时长和介入次数，不把等待时长等同人的注意力。

**源码对照**　[terminal-notifications](https://github.com/MiniMax-AI/minimax-code/blob/787f87af8420e55fb7f3c51e254db696e6eb3ab2/packages/tui/src/tui/platform/terminal-notifications.ts) 使用焦点和事件标识去重。Praxis 在状态查询和当前终端内先实现这组语义。

## M25 · P1 · 给执行中的工作补充约束

**使用场景**　构建运行期间，用户补充“保持 ABI 兼容”。构建继续，模型在下一次决策前看到原话。

**交付**　区分普通排队任务与面向当前回合的补充消息。由服务持有补充消息，在工具结果配对完成后的请求边界交付。界面区分待交付与已交付。需要跨压缩保留的约束由用户显式标记和解除，沿用历史序号，保留原文。

**验收**　发送、断开、重连后，补充内容只进入下一次模型输入一次，原构建只运行一次。回合已结束时展示未交付状态，用户可以将它用作下一条输入。压缩后仍能查看有效约束及来源。

**源码对照**　[queue-steer-workflow](https://github.com/MiniMax-AI/minimax-code/blob/787f87af8420e55fb7f3c51e254db696e6eb3ab2/packages/local-runtime-v2/src/application/conversation/queue-steer-workflow.ts) 与 [delivery](https://github.com/MiniMax-AI/minimax-code/blob/787f87af8420e55fb7f3c51e254db696e6eb3ab2/packages/local-runtime-v2/src/service/turn-system/execution/steering/side-message/delivery.ts) 区分队列项目、目标回合和实际交付。Praxis 复用会话写入者与有序事件。

## M26 · P1 · 一次工作留下一个可独立运行的工具

**使用场景**　用户输入 `/distill 把双目标定误差分析整理为 Python 工具`，再换一份标定文件直接运行。

**交付**　优先使用仓库已有脚本、Git 与 Skill。distill 是用户主动发起的便捷入口，不另建脚本仓库、提案服务或后台代理。沿用当前会话、执行模型与文件变更预览，由用户决定保存脚本或带说明的 Skill。提案展示输入、输出、调用方式、路径和示例。默认放在项目作用域。普通回合不触发提炼，模型无须把代码变成常驻提示。知识整理继续使用 refine。

**验收**　新会话能发现已接受的 Skill，另一份输入可在没有模型和原始历史时从命令行独立运行。拒绝提案不落盘。比较同一单位下的累计节省和创建、维护、装载成本，记录实际复用情况。

**源码对照**　[ptc-script-save](https://github.com/MiniMax-AI/minimax-code/blob/787f87af8420e55fb7f3c51e254db696e6eb3ab2/packages/agent-tools/src/desktop/ptc-script-save.ts) 将运行过的程序保存成可调用文件。Praxis 优先使用普通项目文件、Git 和已有 Skills，保留语言选择。

## 后续取舍

- P2。若压缩实际等待显著，结合 M22 的数据决定是否异步。若多任务确实需要协调，先评估现有委派与 M24 的状态聚合能否解决。
- P3。独立应用来自已被反复使用的程序和明确的交互需求。
- 暂缓 Marketplace 和内置多模型调度。供应商路由沿用网关。
