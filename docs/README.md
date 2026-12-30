# Praxis 文档目录

第一次使用先看[快速开始](../README.md#快速开始)。如果你从旧版升级，请先看[升级核对清单](upgrade.md)，尤其是 RPC 版本、设备授权和已有会话的权限。页面底部单列了历史方案和原型。

[模块、功能分区与验收范围](design/workspace-audit.md)

## 按场景快速查找

| 我想做什么 | 先看这里 |
| --- | --- |
| 首次安装、登录模型并完成第一次任务 | [README 快速开始](../README.md#快速开始) |
| 需求没想清楚、想追问或检查 Agent 的结论 | [如何提问与追问，含 28 条可复制的问法](asking.md) |
| 在 Web、手机或 Praxis Desktop 里高效使用 Chat、权限、队列与多主机 | [工作台、Web、移动端与桌面端](workbench.md) |
| 收藏端口、恢复微应用、复用常用命令与模型组合 | [工具箱与收藏](workbench.md#工具箱与收藏) |
| 选择默认聊天和生图模型，比较原生与 ACP 模型 | [模型与全局配置](workbench.md#模型与全局配置) · [查询模型指纹](workbench.md#查询模型指纹) |
| 用工作区 Bot 或全局 Bot 协调多个 Chat、设定时任务或跨主机派活 | [Bots 使用指南](bots.md) |
| 用手机或另一台电脑安全配对主机、部署 Relay 与 Hosted Web | [配对、Relay 与多主机部署](relay.md) |
| 查阅 CLI 子命令、退出码、文件撤销、TUI 快捷键与斜杠命令 | [CLI 与 TUI 手册](cli-and-tui.md) |
| 配置模型供应商、本地推理平台、故障切换、沙箱、钩子、超时或 Bridge | [配置参考](configuration.md) |
| 管理项目信任、`AGENTS.md`、Route A 记忆、技能、MCP 或接入 Zed 等编辑器（ACP） | [工作区、扩展与 ACP](workspace.md) |
| 理解权限边界、设备撤销与书签差异，或按症状排查故障 | [安全模型与故障排查](security-and-troubleshooting.md) |
| 熟悉根包、19 个库与 Relay 的分工、前端/桌面端开发、测试与发布打包 | [开发指南](development.md) |

## 现行用户与运维文档

| 文档 | 适用对象 | 核心主题 |
| --- | --- | --- |
| [README](../README.md) | 所有读者 | 定位、核心能力、安装、快速开始与高频命令 |
| [workbench.md](workbench.md) | 日常用户（Web / 手机 / Desktop） | 统一导航栏、Chat 与输入框生命周期、权限直切、排队与收件箱、上下文实测与压缩、子代理、Desktop 连接中心与窗口并排 |
| [bots.md](bots.md) | 日常用户与多项目协调者 | 工作区 Bot 与全局 Bot、Chat 交给 Bot、模板与定时任务、跨主机委派/审阅/接手、飞书与 Telegram 接入 |
| [relay.md](relay.md) | 跨网络访问用户与部署者 | Relay v2 端到端加密、Owner 配对与撤销、多站点管理、双入口、环境变量、Docker Compose 与二进制部署、反向代理、镜像发布 |
| [cli-and-tui.md](cli-and-tui.md) | 终端用户与脚本作者 | Daemon 与 SSH `--remote`、完整命令树、`praxis external`、退出码、文件撤销、TUI 模式、快捷键与斜杠命令 |
| [configuration.md](configuration.md) | 高级用户与运维 | 配置优先级、OAuth/API key/本地模型发现、重试/冷却/`quota_park`、`config.toml`、`models.json`、钩子与 `[timeouts]` |
| [workspace.md](workspace.md) | 团队与工具集成用户 | 项目信任、`AGENTS.md` 与 Route A 持久记忆、14 个内置技能与自定义技能、MCP、目标阻塞、ACP 服务端与客户端 |
| [security-and-troubleshooting.md](security-and-troubleshooting.md) | 所有用户与管理员 | Identity/Policy/Owner/Bridge/Sandbox/Bot 委派安全模型，以及安装、认证、网络、配对、沙箱与构建故障排查 |
| [development.md](development.md) | 贡献者与二次开发者 | Cargo workspace 与 `crates/` 结构、Web/Desktop 构建、CI 检查、`cargo-slot` 脚本、基准测试与交叉打包 |

## 现行设计规范（`docs/design/`）

设计规范说明模块边界、协议契约与实现不变量，面向开发者、插件作者与协议实现者。

| 规范 | 负责的边界 |
| --- | --- |
| [design/SPEC.md](design/SPEC.md) | 设计哲学、核心原则、衡量维度与各篇规范分工 |
| [design/core.md](design/core.md) | Core 回合状态机、常驻解释器、宿主能力、沙箱与越权、上下文折叠/压缩、工作区撤销、事件与 SQLite schema |
| [design/daemon.md](design/daemon.md) | Daemon 进程生命周期、单写者协调、收件箱、审批、自主模式、持久作业、Scoped Watch、PTY 终端、外部 ACP 池、跨机投递与导入导出 |
| [design/rpc.md](design/rpc.md) | JSON-RPC 2.0 传输、握手、`Principal` 访问边界、全部方法与订阅、错误码、Schema 导出与 SSH 远端模式 |
| [design/cli.md](design/cli.md) | CLI 架构原则、命令树、非交互 `exec` JSONL 流、`praxis-remote` 瘦客户端与 `praxis host` 契约 |
| [design/tui.md](design/tui.md) | 全屏与 inline 屏幕模型、记录渲染、事件循环、按键路由、命令面板、会话选择器与看板 |
| [design/web.md](design/web.md) | 嵌入式 Web 网关、`/ws` 透传、HTTP 控制与媒体接口、代理/客户端白名单、工作台前端架构与移动端适配 |
| [design/acp.md](design/acp.md) | 编辑器接入（`praxis acp` 服务端）与托管外部 Agent（ACP 客户端会话、权限映射与 MCP 注入） |
| [design/python.md](design/python.md) | 内嵌 `praxis` 异步 Python SDK API、Bot 跨项目派活、Python 钩子、宿主协议与异常映射 |
| [design/agents.md](design/agents.md) | 子会话派生、归属、等待、跨会话信封、防循环控制、持续回调 `watches` 与 ACP 子智能体 |
| [design/orchestration.md](design/orchestration.md) | 多会话并行编排：Git Worktree、`ask`/`reply` 提问、命名组、标签页、看板与可恢复双 Agent 工作流 |
| [design/bridge.md](design/bridge.md) | 飞书与 Telegram 等外部 Bridge 进程、信任模型、`[[remote]]` 权限矩阵、`events/watch` 与幂等语义 |

## 历史计划与归档（非现行手册）

以下目录保留项目演进过程中的阶段计划、多方评审记录与早期原型。它们用于查阅设计背景和取舍依据，**不作为当前操作手册**；若其内容与上文现行文档或源码不一致，以现行文档和源码为准。

- **`docs/plans/`**：按日期归档的功能提案、重构计划与调研记录，例如总重构主计划 [2026-12-26-workspace.md](plans/2026-12-26-workspace.md)、[2026-12-26-workbench.md](plans/2026-12-26-workbench.md)、[2026-12-26-bot-center.md](plans/2026-12-26-bot-center.md) 与 [2026-12-26-relay-pq.md](plans/2026-12-26-relay-pq.md)。
- **`docs/design/starter-kit/`**：[START.md](design/starter-kit/START.md) 与 [Praxis-v0.3.md](design/starter-kit/Praxis-v0.3.md)，记录已被 Bash/Python 解释器取代的 v0.3 Bun/JavaScript 早期原型。
