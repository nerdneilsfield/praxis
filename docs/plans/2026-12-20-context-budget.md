# Praxis 上下文预算、动态状态与自动压缩实施计划

## 交付目标

修复大上下文模型过早自动压缩，并让模型能够实时查询和理解当前上下文状态。

当前 `context_window=400K`、`reserve_output_tokens=128K` 时，Praxis 将输入预算算成 272K，正常阈值约 244.8K，空回复路径更会在 136K 触发。目标是采用总窗口阈值、动态输出预算和增量估算。

交付后模型每轮能看到极短的实时状态，也能调用 `praxis.context.status()` 查询详细状态。状态不写入持久历史，不污染下一轮回放。模型可以自主决定何时压缩、是否先总结和如何控制工具输出。

范围覆盖 Rust Core、Provider request options、Context Python/Host API、TUI 状态、RPC schema、测试和设计文档。保留 ContextOverflow 三阶段恢复、模型主动压缩、用户手动压缩和现有权限边界。

## 设计与约束

### 预算语义

- `context_window` 是模型总上下文窗口。
- `reserve_output_tokens` 继续兼容现有配置，语义是模型单次请求的最大输出上限。
- 自动压缩阈值按总窗口计算。默认 `context_window - max(context_window * auto_compact, min_headroom)`，默认 auto_compact=0.10。400K 默认约 360K。
- 小窗口使用比例 headroom，整数计算使用饱和运算。
- 显式 `auto_compact=0` 关闭主动阈值压缩，但 ContextOverflow 恢复仍有效。
- 删除空回复路径中 `context_budget() / 2` 的自动压缩触发。空回复按重试和连续空回复上限处理。
- 压缩事件原因区分 `threshold`、`model_request`、`context_overflow`、`manual`。空回复重试不伪装成压缩原因。

### 动态输出预算

每次请求前计算当前 prompt 的输入预算。

- 优先使用同一 provider/model、同一上下文版本的 measured input tokens。
- 没有可靠 measured 值时使用现有估算，并加有依据的估算余量。
- `current_output_budget = min(configured_max_output, max(OUTPUT_MIN, context_window - input_budget - provider_headroom))`。
- 输入较小时保留配置的最大输出，输入接近窗口时动态收缩输出。
- compact/summary 请求独立限制输出，默认不超过 32K。
- 当前不接受 `max_tokens` 的 Codex Responses 等 API 保持原请求形状。
- Provider overflow 仍由现有恢复路径处理，动态预算失败不静默吞掉错误。

### 模型可见的上下文状态

每次模型请求动态生成短状态块，不写入历史，不作为用户消息，不参与下一轮历史回放。

建议字段为 `window`、`estimated_input`、`measured_input`、`auto_compact_at`、`remaining_before_compact`、`max_output`、`current_output_budget`。

- 只有可用值才发送。缺少 measured 值时使用 `null` 或省略，不伪造。
- 状态内容保持短小，不加入格式规则和长解释。
- 优先使用 Provider 支持的结构化 metadata/content block。Provider 不支持时降级为短 developer/system 文本块。
- 注入内容不得进入 compact 的历史输入，不应导致自身不断增加上下文。
- 每次重建请求视图时同步更新，压缩前后都反映新值。

### 查询工具

增加 `praxis.context.status()`，Host/Runtime/Python/Skill 同步。返回 context window、estimated input、measured input、automatic threshold、remaining tokens、maximum output、current output budget 和 last compaction。

工具只读，不触发模型请求、不改变历史、不改变压缩状态。现有 `praxis.context.compact(instructions=...)` 保持兼容。

系统提示词只增加一小段能力说明。具体数字只放动态状态块和工具返回，避免 BASE 变长。

### UI 与协议

- context stats 增加 measured、estimated、threshold、max output、current output budget 和 last compaction reason。旧客户端缺字段时保留现有行为。
- `/status` 和侧栏显示统一的 compact 数字。
- 时间线显示 `自动压缩 · 原因 · before → after`，模型请求、overflow、手动压缩使用不同文字。
- RPC/JSON/JSONL 保持向后兼容，新增字段使用可选序列化。
- 不为状态注入增加新的权限或文件访问能力。

## 验收映射

| ID | 行为 | 最小验收 |
|---|---|---|
| C1 | 400K/128K 不在 136K 自动压缩 | estimated=140K 时无 compact_started |
| C2 | 默认阈值使用总窗口 | 400K 得约 360K |
| C3 | 动态输出预算 | 100K 输入保留 128K，300K 输入收缩到约 100K |
| C4 | 空回复不触发半预算 compact | 空回复重试不产生 compact_started，连续上限仍生效 |
| C5 | ContextOverflow 恢复 | 现有三阶段 overflow/retry 测试通过 |
| C6 | summary 独立上限 | summary 输出不超过 32K 或配置上限 |
| C7 | 状态块动态注入 | 每次请求包含最新短状态，压缩后更新，状态块不进入历史 |
| C8 | 查询工具 | `praxis.context.status()` 返回字段，不发请求、不改历史 |
| C9 | 压缩原因可见 | 自动、手动、模型请求、overflow 在事件、TUI、RPC 中可区分 |
| C10 | 配置兼容 | 旧 reserve_output_tokens/auto_compact 配置解析不变 |
| C11 | no-default-features | remote 构建、严格 clippy、schema 通过 |
| C12 | 真实大窗口场景 | 400K 场景在 140K 不压缩，接近阈值才压缩 |

## 有序任务

### T1：预算函数和阈值

修改 `src/config.rs`、`src/context_budget.rs`、`src/agent.rs`。集中实现阈值、headroom、动态预算纯函数，删除空回复 `/2` 触发。补 C1/C2/C4/C10。

### T2：Provider 动态 output

修改 `src/provider/chat.rs` 和 request options 调用方。为支持 max_tokens 的 API 计算当前 output budget，compact summary 使用独立上限，不支持的 API 保持现状。补 C3/C5/C6。

### T3：实时状态块

修改 `src/agent.rs`、请求视图构造和必要 Provider 适配。生成短-lived context status，确保不进入历史和 compact 输入。补 C7/C12。

### T4：context.status API

修改 Host、Runtime、Python API、内置 Skill 和 schema。实现只读查询，补 C8。系统提示词只增加最小能力说明。

### T5：事件、RPC 和 TUI

修改 history、rpc format/types、TUI state/view。加入 measured/estimated/threshold/output/reason 字段与显示，补 C9。

### T6：集成和文档

更新设计文档和相关 skill。运行定向 context/chat/provider/TUI 测试，再运行 fmt、严格 clippy、no-default-features 和全量测试。

## 最终检查

使用 `scripts/cargo-slot-macos.sh` 依次执行构建、context/chat 定向测试、fmt、严格全目标 Clippy、no-default-features 检查和全量测试。

实现只在独立 worktree 进行。完成后本地提交，主 Codex 审阅合并。不要修改现有 `.DS_Store` 或无关工作树内容。

## 当前进度

计划已基于 Praxis、Codex、OpenCode V2、Prime Agent 和 Grok Build 源码核对。尚未实现。基线为 `840bd5e`。
