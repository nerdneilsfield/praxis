# Praxis 统一 Web Search 实施计划

## 目标

让模型在 Codex/Magpie OAuth、普通 API、Grok API 和无原生搜索的 Provider 上都能使用统一搜索能力。优先使用 Provider Hosted Search，其次使用 MCP/Magpie，最后使用 Praxis 配置的搜索后端。TUI、Bridge、praxis-feishu 共享同一套搜索事件、结果和引用。

## 参考取舍

- Codex 按 backend policy、登录权限和 thread search preference 决定搜索，不按模型名硬编码。搜索动作区分 search、open page、find in page，并持久化结构化 WebSearch item。
- Grok Build 同时检查全局 backend_search、模型 hosted tool allowlist 和凭据，条件全部满足才注入 hosted tool。
- OpenCode 对 hosted tool 透传 Provider tool-call/tool-result，providerExecuted 时跳过本地 dispatch，继续请求保留 Provider 所需事件。
- Prime Agent 把 Serper/MCP 搜索作为独立凭据和 skill，原生模型搜索不可用时仍可工作。

## 设计

### 能力模型

按 provider、endpoint、API、model 和 auth kind 缓存能力，不只按模型名缓存。

```text
Unknown | Hosted(tool_name) | Mcp | PraxisBackend | Unsupported(reason)
```

Provider 能力探测成功后缓存。探测失败只标记当前 route，不影响普通模型请求。一次模型请求中只暴露一种搜索后端，不能在 hosted tool 失败后静默替换工具集合继续重放同一请求。

### 统一结果

内部统一 `WebSearchResult`、`WebCitation` 和 `WebSearchEvent`，至少包含 backend、query、title、url、snippet、published_at、citations、session/turn/call id。Provider Hosted Search 结果保留原始引用信息，MCP/Praxis backend 也转换为相同结构。

事件包括 `web_search_started`、`web_search_call`、`web_search_result`、`web_search_finished` 和失败事件。事件可回放，但搜索结果不重复塞进系统提示词。

### 后端选择

```text
web.mode = auto | hosted | mcp | praxis | off

auto:
  已知 Hosted 支持 -> Hosted
  否则有 MCP/Magpie -> MCP
  否则有 Praxis backend -> Praxis
  否则明确返回不可用
```

Hosted tool 通过 Provider 原生请求字段发送。Provider 执行的调用标记 `provider_executed=true`，不进入本地工具 runtime。MCP/Praxis 作为普通工具执行并返回结构化结果。

### 权限和引用

- 搜索权限独立于模型登录和文件权限。
- Provider OAuth 只提供 Provider 允许的能力，Praxis 不扩大权限。
- 搜索结果中的 URL 可打开、复制和引用。
- TUI 显示搜索卡片和来源，Bridge/飞书显示分页卡片。
- 搜索结果引用进入模型上下文时保留 URL 和标题，避免只传无来源摘要。
- 后台 Agent 可搜索，但不抢前台焦点。

## 有序任务

### S1：能力与统一类型

新增 route capability、搜索结果、引用和事件类型，补 Provider 能力缓存与配置 `web.mode`。不改变已有普通请求。

### S2：Provider Hosted Search

为 OpenAI Responses、xAI Responses 和兼容 Hosted Search 的 route 接入工具声明、流式 call/result 解析和 continuation。未知工具、401、参数拒绝只记录为能力失败并按现有错误语义返回。

### S3：MCP/Magpie 与 Praxis fallback

增加统一 `praxis.web.search` 工具，接入现有 MCP/Magpie 和配置的搜索 backend。工具错误以可恢复 tool-result 返回，让模型能自行改用另一后端。

### S4：历史、TUI、Bridge、飞书

持久化结构化搜索事件，TUI 显示搜索进度和 citations，Bridge/RPC 暴露分页结果，praxis-feishu 增加搜索卡片和引用按钮。搜索结果可打开文件工作台的 URL/引用视图。

### S5：测试与文档

覆盖 Magpie/Codex Hosted、Grok Hosted、普通 API fallback、MCP fallback、无能力、旧卡片陈旧引用、Provider tool continuation、引用保留和权限拒绝。更新 core、rpc、python、bridge、feishu docs 与 web-search skill。

## 验收

- 同一模型通过 Hosted route 可搜索并保留引用。
- 同一模型通过普通 API 不支持 Hosted 时可走 MCP/Praxis fallback。
- 搜索能力未知时只探测一次并缓存 route 结果。
- Hosted tool 不会被本地 runtime 重复执行。
- 搜索失败不会破坏当前回合，模型能看到结构化错误。
- TUI/Bridge/飞书显示同一来源和 URL。
- 无搜索能力时明确提示，不伪造结果。
- `--no-default-features`、严格 clippy、Rust/Feishu 全量测试通过。

## 当前进度

设计已完成，等待上下文预算任务完成后串行实现。基线为 `275e520`。
