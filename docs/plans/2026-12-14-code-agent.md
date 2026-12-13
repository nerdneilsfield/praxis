# Praxis 日常编程工作流 · M5–M12

已授权连续开发。基线 99a4291，已有 M1–M4 的 CLI、Bun worker、SQLite、Responses、daemon 及 13 项测试。保留 .cw/ 和旧计划。原[首版设计](../design/starter-kit/Praxis-v0.3.md)的非目标从本计划起按用户追加要求调整。保持单 Cargo 包、stable Rust、Bun、单 execute 工具，Cargo 管理新增依赖。

## 共同约束

- 用户选定可信环境，模型自主决定工作方式。默认不逐命令审批，不引入命令分类器。宿主处理凭据、项目指令信任、取消、写入确认与审计。Bun 仍能直接使用账户权限。项目内容和工具输出不是授权。隔离不可信任务需要在外层运行容器或 VM。
- CLI、daemon 与原生 Rust TUI 共享 Session、Provider、历史和工作区含义。新增能力不能对未完成调用自动重放。正式发布前无需向后兼容，通用功能的选库规则见项目根目录 AGENTS.md。增量仅在线，完整结果才入库。修改配置及默认值时同步示例与 CLI 帮助。
- 参考本地 jcode 14561cd 的实现，按需阅读，不复制其组件树。重点是 crates/jcode-tui/src/tui/app.rs、app/input.rs、app/remote、jcode-tui-core 的 stream_buffer 和 keybind、jcode-tui-render 的 layout、jcode-tui-markdown、jcode-tui-tool-display、jcode-tui-session-picker、jcode-tui-usage-overlay。使用上游 Ratatui 0.30 和 Crossterm 0.29；不依赖邻仓或其 fork。FreeHand 67a9683 的 session.py、runtime/agent.py、shellenv.py 用于对照项目级信任和工具恢复。
- 逐项串行委派实现，主代理协调、运行和检查 diff、按可回滚单元本地提交。每个 M 经原 Rex 交互窗口的 Antigravity 只读审阅；有阻塞先修正并复审，获通过再进入下一项。无推送或对外发布。临时仓库和假服务不使用个人凭据。外部实测只在有明确授权、端点和运行环境时执行，缺项记录为未验证，不虚报。

## 任务、接口与验收

按顺序依赖前一项。每项由同名提交范围承载，根目录执行相关集成测试，最后 cargo test --offline -j2、cargo fmt --check、cargo clippy --offline --all-targets -- -D warnings。未指定测试文件时复用既有套件。每次从首个未完成项恢复。

### M5 · 已通过 · 编程行为和自纠
src/context.rs、agent.rs、runtime.rs、tests/turn_smoke.rs。补充面向真实仓库的基础指令和工具契约，明确验证与自主决策。可恢复的 JS 异常以有界 JSON 错误按原 call_id 返回，模型可据此重试。超时、取消、宿主失败和协议残缺仍中止，限制重复调用。验证先出错再修正、改临时仓库并实际运行测试、历史恢复配对和有限退出。真实网关另记。

### M6 · 已通过 · Code Mode
runtime/worker.mjs、运行时和类型声明。提供 fs.read/write/patch、search.text/files、git.status/diff，保留 shell。按字面且唯一上下文编辑，冲突不改文件。process.start/read/stop 使用会话内编号，跨 execute 读取日志和状态，取消或会话所有者退出时回收。验证空格路径、中文、脏文件、冲突、跨调用和无遗留进程。

### M7 · 已通过 · 项目信任与撤销
config、context、session、CLI、daemon。按规范化项目根记住用户决定，未信任跳过项目 AGENTS、记忆、技能、检查及项目自动入口，新项目交互询问一次，无终端时不自动授权；全局设置不受项目控制。提供显式 trust、撤销信任、用户级可选执行前 hook 和 env 过滤。每回合在已有变更基础上保留可恢复文件和变更清单，undo 展示范围并确认，拒绝覆盖回合后新改动。文档列明排除项与外部容器运行。验证项目不能自授权、恢复脏文件、拒绝及冲突保护、hook 和过滤。

### M8 · 进行中 · 长上下文
参考本地 Prime Agent 35ca7fa 的 compaction_exec.rs 和 recent_state_anchor.rs、[OpenCode v2 会话压缩](https://github.com/anomalyco/opencode/blob/abe58486108b6112f0089965a1e696ce82ae693f/packages/core/src/session/compaction.ts)。字段以可核实的用户要求、回复摘录、证据和来源为准。不能从一次助手回复推断任务完成，不填充无依据的进度、决策与空标题。保留上一检查点、追加信息及最近原文，已知事实和转述分开。先以确定性提取验证，缺失字段不臆造。
context、history、agent。按模型窗口、输出预留和估算输入预算选择上下文，先收缩旧工具输出，再按完整回合压缩旧历史，保留当前目标、约束、最近配对、摘要来源和原始历史。提供统计与显式压缩，超预算给可操作错误。验证小预算、多回合、无孤立调用、重开一致和不改原始事件。

### M9 · 待办 · 原生 Rust TUI
新增 Rust TUI 入口及专用模块，支持脚本 CLI。参考上列 jcode 代码。终端输入、会话选择、历史与渲染分开；事件驱动，模型执行不阻塞输入。支持多行粘贴、历史、滚动、Markdown/代码、可折叠工具、差异与确认、运行中追加消息、Esc 取消、后台回合和恢复、状态栏。退出及错误恢复终端。Ratatui TestBackend 加真实 PTY  验证窄屏、中文、续聊、取消、确认和退出。模型切换与实耗由 M10 接入。

### M10 · 待办 · 模型与观测
provider、config、history、CLI、TUI。列出模型、显式切换、reasoning effort，记录服务提供的 usage、缓存和请求及工具耗时。按显式配置的单价估算费用，不伪造缺失值。只在尚无输出时有界重试暂时性失败，取消立即生效。验证本地限流、分段中断、统计重启保留、脱敏和切换实际请求。

### M11 · 待办 · Skills、MCP、子代理
基于 Code Mode 添加按需列出与读取技能、用户配置的 stdio MCP 初始化与 tools/list、tools/call、隔离子会话的有界代理委派。项目技能服从信任，项目不可配置外部服务。模型决定是否使用，禁止隐式递归；父任务取消必须回收子任务，返回值受预算约束。用临时技能、模拟 MCP 服务器及本地模型验证执行与取消。

### M12 · 待办 · 评测和交付
隔离临时 Git 工作区，提供可重复的编程任务和机器可读结果，覆盖阅读、修复、跨文件修改、脏文件保护、失败恢复、长会话与重连，区分真实模型与离线基准。新增安装使用说明、Linux CI 和构建打包路径，实际验证可用平台的 release binary、离线测试与使用命令。无授权不发布。报告剩余外部验证与限制。

## 进度与证据
按完成顺序在下方记录实测、审阅结论和偏差。

M5 · 7f98582，离线 15 项，真实模型按用户要求暂缓。Antigravity 已通过。

M6 · 9924d3c、96bac17、c3b16af，17项通过，进程查找错误已验证可恢复。Antigravity 已通过。

M7 · c92cc96、1300f34、30e4375、5448c8b，8 项 undo 和 v1 迁移实测通过。Antigravity 已通过。

## 参考实现与取舍

每个里程碑对照相关实现后再做取舍。下述本地路径相对各自仓库。OpenCode 固定在 [abe5848](https://github.com/anomalyco/opencode/tree/abe58486108b6112f0089965a1e696ce82ae693f)。

- M5。FreeHand runtime/agent.py 的 run_turn 把工具失败交回模型，jcode 的 agent/response_recovery.rs 区分响应恢复。Praxis 只允许可恢复的工具异常继续，残缺协议和取消不会触发重跑。
- M6。jcode 的 tool/edit.rs 校验替换上下文，Prime Agent 的 pa-daemon/src/persistent_shells.rs 以独立输出与会话编号追踪进程。Praxis 保留查询和停止能力，任务到回合结束就回收，不让进程脱离所有者。
- M7。FreeHand session.py、snapshots.py、runtime/shellenv.py 提供项目信任、独立快照与环境过滤的参照。OpenCode core/src/session/revert.ts 可按快照恢复文件，permission/policy.ts 支持分层规则。Praxis 不逐命令判定，Undo 只回退有完整证据的工作区文件，保护后续修改。
- M8。jcode-compaction-core safe_compaction_cutoff 与 FreeHand runtime/compaction.py prepare 都保护工具配对。Prime Agent 使用 previous_summary、first_kept_entry_id 和近期状态；OpenCode core/src/session/compaction.ts 使用 keepID 和最近原文。Praxis 用 SQLite 会话内 seq 和完整 turn_id 作边界，拒绝无收益压缩。当前无额外模型请求，不照搬语义分类和后台预生成。M10 获取真实 usage 前显示估算。
