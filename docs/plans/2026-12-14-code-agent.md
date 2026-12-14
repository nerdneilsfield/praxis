# Praxis 开发计划 · M5–M12

目标是让 Praxis 在终端里独立完成读代码、修改、运行、纠错和交付。沿用 Rust 宿主、Bun Code Mode、SQLite 和单一 execute 入口。交互和脚本共享会话及执行逻辑。

每个里程碑先比较相关 Agent 的源码。主代理负责设计取舍、整合和提交，多位子代理按任务顺序实现。优先使用 scnet DeepSeek 和 GLM 5.3 Flash。每个里程碑交给现有 Antigravity CLI 窗口审阅，修复后复审，再进入下一项。先完成离线开发，真实模型评测单独安排。

## 已交付

### M5 · 已通过 · 编程与纠错
模型自主选择工作方法。JavaScript 异常按原调用编号回传，模型可以继续修正代码并执行。参考 FreeHand 的 run_turn 和 jcode 的 response_recovery。提交 5849e7f。

### M6 · 已通过 · Code Mode
支持文件读写、精确补丁、搜索、Git 状态与差异，以及跨工具调用的后台任务。参考 jcode 的 edit 和 Prime Agent 的 persistent_shells，后台进程由当前回合管理。提交 c8f4932、33e9cca、04b2657。

### M7 · 已通过 · 项目信任和撤销
采用 FreeHand 的项目级信任，模型自主执行。用户可设置执行前 Hook 和环境过滤。参考 FreeHand 快照与 OpenCode 的 revert，按回合撤销文件变更，保留用户原有工作。提交 2d6bc69、f4971eb、60b9c19、fc3e230。

## 实施顺序

### M8 · 已通过 · 长上下文
模型负责归纳，Rust 负责预算和历史。/context 显示用量，/compact 用上一份摘要、新历史和近期原文生成可继续工作的交接。普通请求优先缩减旧工具输出，保留成对调用和近期对话。参考 Prime Agent 的近期状态、[OpenCode v2 的检查点](https://github.com/anomalyco/opencode/blob/abe58486108b6112f0089965a1e696ce82ae693f/packages/core/src/session/compaction.ts) 及 jcode、FreeHand 的历史切分。

### M9 · 已通过 · Rust TUI
用 Ratatui、Crossterm 和现成编辑、Markdown 组件实现终端界面。参考 jcode 的输入、流式消息、工具卡和会话选择，结合 Prime Agent 的 Markdown 渲染与 FreeHand 的粘贴交互。支持多行编辑、历史、滚动、代码高亮、折叠工具结果、差异确认、追加任务、取消、后台执行和会话恢复。

### M10 · 已通过 · 模型与用量
CLI 和 TUI 共享模型列表、切换和推理强度。展示上下文、缓存命中、费用估算、首字延迟和工具耗时。复用成熟的流式协议与请求库。

### M11 · 已通过 · Skills、MCP 与子代理
模型按任务读取技能、调用 MCP 工具、委派子任务。用官方 Rust SDK 接入 stdio MCP 和 JSON-RPC。子代理独立持有上下文，向主会话返回结果，跟随父任务取消。

### M12 · 已通过 · 实际开发任务与交付
在临时 Rust 项目中运行 `cargo test --offline --quiet`，复现折扣取整和余数分配错误。Praxis 读取 4 个文件，修改 `src/discount.rs` 和 `src/split.rs`，保持原测试不变。两项测试从失败变为通过，退出码从 101 变为 0，项目检查通过。

在 macOS 上使用本地 Responses 预设网关和 Bun 1.4.5，共完成 9 个回合、13 次请求、3 次实际执行。显式 `compact` 将估算上下文从 3651 降至 1569 tokens，重启 CLI 后同一会话再次运行测试通过。预设响应指定工具调用和摘要，这次验收覆盖执行和恢复流程，真实模型的决策质量另行评测。

## 进度与证据

M8 · 42ed82b、1acfc29、9d4b9fe、360f096 删除两项旧版测试，23de977 合并建表 SQL，38 项离线测试通过。Antigravity 已通过。

M9 · 348c30a、3e6c711、85d3b55，39 项测试与专项 PTY 验证通过。Antigravity 已通过。

M10 · fa57040、d407e3b、06c5066，41 项测试和本地网关验收通过。Antigravity 已通过。

M11 · a0e17d0、30c6e83、9f1b725，46 项测试通过，600 ms 父超时实测 668 ms 退出。Antigravity 已通过。

M12 · ac936be、e6033a7、572252e，macOS 与 Ubuntu ARM64 各 46 项测试通过，完成两端打包、解包运行及 macOS 安装验证。GitHub Actions 未触发。Antigravity 已通过。
