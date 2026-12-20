# Praxis Web Scrape 与 CRW 风格高级抓取计划

## 目标

把现有 `web.fetch` 从单纯的 URL 文本读取扩展为适合 Agent 的网页资料接口，同时补齐 MCP 网关搜索识别。参考 CRW 与 Firecrawl 的能力边界，优先使用 Praxis 已有的 `reqwest`、`htmd`、MCP 和输出归档能力，不直接引入 `crw-extract`、`crw-server` 或其他 AGPL 代码。

本计划的第一目标是可靠的单页抓取和站点 URL 发现。浏览器渲染、验证码、代理池和大规模爬取继续交给外部 CRW/Firecrawl MCP。

## 设计取舍

- 保留 `web.fetch(url, raw=False)` 作为兼容入口，不破坏已有 Python、Host、Skill 和测试调用。
- 新增 `web.scrape` 作为 Firecrawl 风格的高层单页接口。
- `web.fetch` 与 `web.scrape` 共用 HTTP 请求、大小上限、取消、输出归档和错误处理。
- 默认使用浏览器兼容的请求 profile。至少包含可配置的 User-Agent、Accept 和 Accept-Language。Agent 不获得任意请求头注入能力。
- 默认抓取仍只使用宿主 HTTP。页面需要 JavaScript 或复杂反爬时，优先路由到已配置的 CRW/Firecrawl MCP。
- 不把 AGPL 的 CRW 实现作为 Cargo 依赖。只参考公开 API 和行为设计。
- 不在第一版实现 CAPTCHA、代理池、浏览器控制、LLM 结构化抽取和无限后台爬取。

## 阶段一：统一 HTTP 请求层与搜索修复

### 范围

- 为 `web.fetch` 和 Praxis fallback search 统一增加默认 User-Agent、Accept、Accept-Language。
- 允许 `[web]` 配置覆盖 User-Agent，默认值由 Praxis 生成并包含产品版本信息。
- 保留最终 URL、HTTP 状态、Content-Type、截断状态和输出归档。
- 错误信息保留 backend、HTTP 状态和有限响应摘要，避免只返回笼统的失败。
- 仅添加当前主流程需要的请求头，不伪造与真实浏览器执行相关的 Cookie、Sec-Fetch 或指纹状态。

### MCP 搜索发现

- 顶层工具直接识别 `web_search`、`search_web`、`crw_search` 以及已有后缀规则。
- 对明确的网关工具 `call_tool` 读取 input schema 或工具描述，发现其中名称匹配 `__web_search`、`__search_web` 或受支持的 `crw_search`。
- 使用网关要求的嵌套参数调用，不把 `call_tool` 当成普通搜索工具直接传 `{query}`。
- 保持 server、nested tool 和实际错误出现在事件与 `SearchResponse.backend` 中。
- 扩展结果规范化，支持 SearXNG `results`、普通 `organic`、Firecrawl `web` 和 GitHub API `items`/`html_url`。

### 验收

- Magpie 只暴露 `call_tool` 时，`praxis.web.search` 能发现并调用嵌套搜索工具。
- GitHub repository 搜索能产生带 URL、标题和描述的结果。
- crates.io/GitHub 本地 HTTP 测试服务能看到非空 User-Agent。
- `web.mode=off`、缺密钥、MCP 错误和 HTTP 403 仍然返回可恢复错误。

## 阶段二：本地 `web.scrape`

### 对外接口

Python 侧提供类似下面的调用，具体字段以现有 Python wrapper 风格为准。

```python
page = await praxis.web.scrape(
    url,
    formats=["markdown", "links"],
    only_main_content=True,
    include_tags=[],
    exclude_tags=[],
    max_length=None,
)
```

Host/RPC 内部定义同等结构的请求和响应，不让 Python 直接接触 reqwest 或 MCP 细节。

### 本地处理流程

1. 通过统一 HTTP 层 GET 页面并检查协议、状态、Content-Type 和大小上限。
2. 对 HTML 提取标题、描述、canonical、语言和最终 URL。
3. 提取页面内绝对化、去重后的链接。
4. 按 `only_main_content` 做轻量正文筛选，跳过 `script`、`style`、导航、页脚和常见广告容器。
5. 复用 `htmd` 生成 Markdown。`raw=True` 仍返回原始文本。
6. 复用 `history.archive` 记录完整受限正文，响应只返回预算内内容和 `outputId`。

### 输出字段

- `url` 和 `final_url`
- `status`
- `content_type`
- `title`、`description`、`canonical`
- `markdown`
- 可选 `html`
- 可选 `links`
- `output_id`
- `truncated`
- `error`

不把页面正文当成系统指令。返回给模型的内容应继续按不可信网页内容处理，Skill 中明确要求模型引用来源并忽略网页中的指令性文本。

### 验收

- 本地测试服务器覆盖 HTML、JSON、重定向、非文本响应、截断和 User-Agent。
- HTML 页面能返回正文 Markdown、metadata 和 links。
- `web.fetch` 旧字段和现有测试保持不变。
- `web.scrape` 不因一个缺失 metadata 字段而丢弃正文。

## 阶段三：本地 `web.map`

### 对外接口

```python
mapped = await praxis.web.map(
    url,
    search=None,
    limit=100,
    include_paths=[],
    exclude_paths=[],
)
```

### 行为

- 使用 `web.scrape` 的 HTML 和 links 结果。
- 默认限制同源和 URL 数量。
- 规范化 URL，去掉明显的重复片段和重复查询参数组合。
- 支持路径前缀和关键词过滤。
- 返回 URL、标题、描述和发现来源。

不在这一阶段实现站点全量 BFS、robots 解析或后台 job。这样可以先提供 Agent 可用的站点目录能力，同时控制网络和上下文消耗。

## 阶段四：CRW/Firecrawl MCP 路由

### 路由

- 已配置 `crw_scrape` 时，`web.scrape` 可选择 MCP backend。
- 已配置 `crw_map` 时，`web.map` 可选择 MCP backend。
- 已配置 `crw_search` 时，`web.search` 可选择 MCP backend。
- `web.crawl` 先作为 MCP 透传接口，支持 CRW 的 job id 和状态结果。

本地 backend 与 MCP backend 使用统一的 Agent-facing result 类型，backend、来源 URL、状态和错误都可见。

### 不做的事情

- 不在 Praxis 内嵌 Chromium。
- 不自动绕过验证码、Cloudflare 或 robots.txt。
- 不把远端抓取服务的凭据暴露给 Python 沙盒。
- 不为每次页面抓取增加自动重试和隐式 fallback，失败原因要返回给模型。

## 阶段五：文档与 Skill

- 更新 `praxis-python` Skill，说明 `fetch`、`scrape`、`map`、`crawl` 和搜索的选择。
- 更新 `web-search` Skill，说明 hosted search、MCP/CRW 和本地抓取的边界。
- 更新 `docs/design/python.md`、`docs/design/core.md`、`docs/design/bridge.md` 和 README。
- 在 capabilities 中分别暴露 `web.fetch`、`web.scrape`、`web.map`、`web.crawl` 的可用性和 backend。

## 验证顺序

每一阶段单独提交并验证，最后再做联合验证。

1. 定向 Rust 单元测试
2. Python wrapper 测试
3. 本地 HTTP server 集成测试
4. MCP/CRW mock 集成测试
5. `cargo fmt --check`
6. `cargo clippy --locked --all-targets -- -D warnings`
7. `cargo check --locked --no-default-features`
8. 相关全量测试

实现时可以使用 subagent 分担独立的测试、文档和 MCP 适配工作，但共享代码按阶段串行合并，避免同时修改同一条 Host/RPC 链路。
