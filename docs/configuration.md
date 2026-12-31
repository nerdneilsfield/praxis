# 配置参考

Web 和 Desktop 可在[模型与全局配置](workbench.md#模型与全局配置)中修改主机的默认值。`/config` 将聊天模型、推理强度、备用顺序和超时写入全局 `config.toml`，将生图默认值与单个模型的 Fast 选项写入同目录的 `models.json`。TUI 的 `/config` 只展示配置。

[模型指纹](workbench.md#独立更新参考数据)的参考库按需缓存到状态目录的 `lmfpd/data.bin`。自建镜像可在 Daemon 环境中设置 `PRAXIS_FINGERPRINT_SOURCE` 指向提供清单和分块文件的 HTTPS 目录。

## 文件位置与优先级

全局配置默认为 `$HOME/.config/praxis/config.toml`。当通过 `--config` 或 `PRAXIS_CONFIG` 指定其他路径时，同目录下的 `models.json`、`mcp.json`、`auth.json`、`active-accounts.json`、`AGENTS.md`、`memories/MEMORY.md` 与 `skills/` 同步切换到该目录；`$HOME/.agents/AGENTS.md` 始终作为更宽泛的全局指令单独加载，不受 `--config` 或 `PRAXIS_CONFIG` 影响。项目受信任时，工作区根目录的 `AGENTS.md` 之后还会加载同目录的 `AGENTS.local.md`。远端同步的模型目录缓存 `catalog.cache` 与模型元数据缓存 `model-metadata.json` 保存在状态目录（默认 `$HOME/.local/state/praxis`）。

本机第一次启动（TUI、`exec`、`chat`、`models` 以及其他会加载配置的命令）时，如果全局目录里还没有 `config.toml`、`AGENTS.md` 和 `skills/`，Praxis 会创建它们。`--remote` 不在本机创建，由远端 daemon 自己处理。`praxis init` 在当前项目根（Git worktree 归主检出）创建 `.praxis/project.toml` 和 `AGENTS.md`；`praxis init --global` 创建上述全局文件，并逐个打印路径。已有文件默认不会被覆盖，目录已经存在也不算错误。传入 `--update`（`praxis init --global --update` 或 `praxis init --update`）时，会将新版默认配置中缺失的节、键以及本机新探测到的外部 ACP Agent profile 无损合并进现有配置文件，同时保留已有注释和用户修改。首次生成或 `--update` 全局 `config.toml` 时，会自动探测本机已安装的 `opencode`、`kimi`、`command-code`、`agy`、`copilot`、`gemini`、`goose`、`qwen`、`factory-droid`（默认附带 `inject_mcp = false`）、`cursor`、`traecli`、`kilo`、`minimax-code`、`auggie`、`cline`、`kiro`、`qoder`、`junie`、`codebuddy-code`、`devin`、`grok`、`hermes`、`vtcode`、`stakpak`、`amp`、`codex`、`claude`、`pi`、`zcode`、`dsh`、`glm-acp-agent` 与 `mistral-vibe`（需在 `PATH` 或常用本地目录存在对应命令，其中部分通过 `npx` 启动）并写入对应的 `[agents.profiles.<name>]`。

配置值按以下优先级由高到低生效：

1. 命令行选项：`--workspace`、`--config`、`--state-dir`、`--model`、`--effort`、`--base-url`
2. 环境变量：`PRAXIS_CONFIG`、`PRAXIS_STATE_DIR`、`PRAXIS_MODEL`、`PRAXIS_BASE_URL`、`PRAXIS_REMOTE`、`PRAXIS_DELIVERY_LISTEN`（开启跨主机 Bot 投递监听的地址与端口）、`PRAXIS_RELAY_*`（[中继部署与主机注册环境变量](relay.md#relay-环境变量)）、`PRAXIS_LOG`、`PRAXIS_LOG_FILE_LEVEL`、`PRAXIS_LOG_STDERR`、`PRAXIS_LOG_STDOUT`、`PRAXIS_LOG_FILE`、`RUST_LOG`，以及 Web 网关环境变量 `PRAXIS_WEB_TOKEN`、`PRAXIS_WEB_NO_AUTH`、`PRAXIS_WEB_UNSAFE_NO_AUTH`、`PRAXIS_WEB_TRUST_PROXY`、`PRAXIS_WEB_TRUST_PROXIES`、`PRAXIS_WEB_TRUST_CLIENT` / `PRAXIS_WEB_TRUST_CLIENTS`
3. 配置文件：`models.json` 与 `config.toml`
4. 状态目录缓存：`catalog.cache`
5. 内置模型目录
6. 模型元数据缓存 `model-metadata.json`（只补前几层都没有给出的上下文窗口、输出上限与价格）
7. 默认值

传递 `--remote <HOST>` 或 `PRAXIS_REMOTE` 时，客户端转而在远端主机上按同一顺序解析远端的配置与状态目录（仅由 `--remote` 和 `PRAXIS_REMOTE` 控制连接目标）。

Web 网关（`praxis web`）额外读取以下环境变量（命令行同名参数优先）：

| 环境变量 | 对应参数与说明 |
| --- | --- |
| `PRAXIS_WEB_TOKEN` | 对应 `--token`，指定 Web 访问令牌/密码；启用认证且未提供令牌时自动生成口令。直连登录码在 30 分钟内可重复使用，见[配对说明](relay.md#直连登录与-relay-配对怎么选) |
| `PRAXIS_WEB_NO_AUTH` | 设为真值（等效 `--no-auth`）时关闭鉴权，仅允许绑定回环地址（`127.0.0.1` / `::1`） |
| `PRAXIS_WEB_UNSAFE_NO_AUTH` | 设为真值（等效 `--unsafe-no-auth`）时在非回环地址上也关闭鉴权（不安全） |
| `PRAXIS_WEB_TAILSCALE` | 设为 `1` 等同于 `--tailscale`，使用[内置客户端提供私网 Web](relay.md#用系统-tailscale-直接访问-praxis-web)。默认需要 Web 登录，私网免登录使用 `--tailscale-no-auth` |
| `PRAXIS_WEB_CLOUDFLARE_TOKEN_FILE` | 启用[公网 Web 命名隧道](relay.md#直接发布-praxis-web-到-cloudflare)，值为隧道令牌文件路径 |
| `PRAXIS_WEB_TRUST_PROXY` | 设为真值（等效 `--trust-proxy`）时信任任意反向代理传入的 `X-Forwarded-*` 请求头 |
| `PRAXIS_WEB_TRUST_PROXIES` | 对应 `--trust-proxies`，以逗号分隔的可信代理 IP、CIDR 或主机名列表 |
| `PRAXIS_WEB_TRUST_CLIENT` / `PRAXIS_WEB_TRUST_CLIENTS` | 对应 `--trust-client` / `--trust-clients`，免登录访问的客户端 IP、CIDR、主机名列表或 `any` |

## 账户认证与内置订阅

> 警示：`auth.json` 存储 OAuth 刷新令牌与明文 API key，Unix 下文件权限设为 `0600`。将其随仓库提交或放到共享目录会泄露账户凭据；始终把 `auth.json` 保留在本机私有配置目录中。

使用 `praxis auth login [<provider>]`（或在 TUI 执行 `/login`）保存凭据，使用 `praxis auth logout <provider> [--account <name>]` 删除凭据，使用 `praxis auth status` 查看状态。在未显式指定 `--model`、`PRAXIS_MODEL`、`[model].name`，且未指定 `--base-url` 或 `[model].base_url` 时，Praxis 按内置顺序选择首个已登录启用账户的默认模型（该回退逻辑不检查 `models.json`）。

`openai-codex` 的浏览器登录在本机 `localhost:1455` 等待回调。Praxis 在远程机器上运行时，浏览器跳转到的 `localhost` 是浏览器所在的机器，回调到不了 Praxis：这时在远程终端运行 `praxis auth login openai-codex`，在本地浏览器完成登录后，把地址栏里的最终 URL 粘贴回终端即可，Praxis 校验其中的 `state` 后换取令牌；回调与粘贴哪个先到用哪个，标准输入关闭时只等待回调。TUI 的 `/login` 不读取粘贴。

同一 provider 支持保存多个账户。传入 `--account <NAME>`（非空且不含 `@` 与空白字符）会把凭据写入 `auth.json` 的 `<provider>@<NAME>` 键，省略时写入 `<provider>` 键。为保持 `auth.json` 与 Pi 凭据格式兼容，全局启用账户选择单独保存在同目录的 `active-accounts.json`（Unix 下同样设为 `0600`，未指定时默认使用 `<provider>` 键）。`praxis auth login` 完成后自动激活该账户，`praxis auth use <provider> [--account <NAME>]` 用于切换启用账户，OAuth 令牌刷新也会写回当时读取的账户条目。

自定义 provider 可运行 `praxis auth login --custom [ID] [--base-url URL] [--api FORMAT]` 接入（`ID` 非空且不含 `/`、`@` 与空白字符，可与 `--account` 同用），或在 TUI 的 `/login` 选择框中选择 `custom provider`。未提供的参数会在终端交互提示输入；`--api` 支持 `openai-responses`、`openai-completions`、`anthropic-messages`、`google-generative-ai` 与 `google-interactions`。先请求 `GET <baseUrl>/models`（读取 `data[].id`、`display_name`，以及 provider 报告的上下文窗口 `context_length`、`context_window`、`max_model_len`、`max_input_tokens` 或 `max_context_length`；两种 Google 协议改读 `models[]`，以 `pageSize=1000` 请求，只取支持 `generateContent` 的模型，`name` 去掉 `models/` 前缀作为 `id`，`inputTokenLimit` 与 `outputTokenLimit` 作为上下文窗口与输出上限）同步模型列表，成功后再将密钥按 API key 账户写入 `auth.json` 并激活，`baseUrl`、`api` 与模型列表写入 `models.json`。运行 `praxis models --refresh` 会重新同步自定义 provider 的模型列表，并保留已有条目中手动填写的名称、`fast`、上下文窗口、输出上限与价格字段。

### OAuth 账户

下列 6 个账户通过 OAuth 授权，运行时固定绑定内置官方接口地址，不受 `--base-url` 或 `PRAXIS_BASE_URL` 覆盖：

| 账户标识 | 显示名称 | 协议 | 默认模型 | 官方端点 |
| --- | --- | --- | --- | --- |
| `openai-codex` | OpenAI Codex | `openai-codex-responses` | `gpt-6.2-sol` | `https://chatgpt.com/backend-api/codex` |
| `github-copilot` | GitHub Copilot | `openai-completions` | `gemini-4-hydrogen` | `https://api.individual.githubcopilot.com` |
| `kimi-coding` | Kimi Code | `openai-completions` | `kimi-for-coding` | `https://api.kimi.com/coding/v1` |
| `zcode` | ZCode · Z.AI Coding Plan | `openai-completions` | `glm-5.4` | `https://api.z.ai/api/coding/paas/v4` |
| `minimax-code` | MiniMax Code · China | `anthropic-messages` | `MiniMax-M4` | `https://agent.minimax.cn/mavis/api/v1/llm/v1` |
| `minimax-code-global` | MiniMax Code · Global | `anthropic-messages` | `MiniMax-M4` | `https://agent.minimax.io/mavis/api/v1/llm/v1` |

`zcode` 复用 `zai` 的模型列表并在调用前以本地保存的业务令牌向 Z.AI 换取项目访问令牌；`minimax-code` 与 `minimax-code-global` 分别复用 `minimax-cn` 与 `minimax` 的模型列表，采用 PKCE OAuth 设备码授权流。

### API key 账户与内置订阅

其余内置 provider 及 `models.json` 中的自定义 provider 采用 API key 鉴权，凭据读取优先级为：1. `auth.json` 中当前启用账户（`<provider>` 或 `<provider>@<NAME>`）的密钥；2. `api_key_env` 指定的环境变量（未覆盖时使用下表默认环境变量）；3. `models.json` 中对应 provider 声明的 `apiKey`。

账户标识与 pi.dev、models.dev 的 provider id 保持一致，这样下文的目录同步和上下文窗口、价格匹配都能按 provider 命中同一模型的数据。各模型的上下文窗口、最大输出与价格取自这两份数据；预留输出取上游最大输出、上下文窗口的一半与 128000 token 三者中最小的一个，输入始终至少有半个窗口。`models.json` 中手写的 `maxTokens` 不受这个限制。

| 账户标识 | 显示名称 | 协议 | 默认模型 | 默认环境变量 |
| --- | --- | --- | --- | --- |
| `clinepass` | ClinePass | `openai-completions` | `cline-pass/glm-5.3` | `CLINE_API_KEY` |
| `openai` | OpenAI | `openai-responses` | `gpt-6.2-sol` | `PRAXIS_API_KEY` |
| `anthropic` | Anthropic | `anthropic-messages` | `claude-opus-5-5` | `PRAXIS_API_KEY` |
| `zai` | Z.AI | `openai-completions` | `glm-5.4` | `ZAI_API_KEY` |
| `zai-coding-cn` | Z.AI Coding CN | `openai-completions` | `glm-5.4` | `ZAI_CODING_CN_API_KEY` |
| `minimax` | MiniMax M Plan | `anthropic-messages` | `MiniMax-M4` | `MINIMAX_M_PLAN_API_KEY` |
| `minimax-cn` | MiniMax M Plan CN | `anthropic-messages` | `MiniMax-M4` | `MINIMAX_M_PLAN_CN_API_KEY` |
| `qwen-token-plan` | Qwen Token Plan Team | `openai-completions` | `qwen4-max` | `QWEN_TOKEN_PLAN_TEAM_API_KEY` |
| `qwen-token-plan-cn` | Qwen Token Plan Team CN | `openai-completions` | `qwen4-max` | `QWEN_TOKEN_PLAN_TEAM_CN_API_KEY` |
| `qwen-token-plan-individual` | Qwen Token Plan Individual | `openai-completions` | `qwen4-max` | `QWEN_TOKEN_PLAN_INDIVIDUAL_API_KEY` |
| `qwen-token-plan-individual-cn` | Qwen Token Plan Individual CN | `openai-completions` | `qwen4-max` | `QWEN_TOKEN_PLAN_INDIVIDUAL_CN_API_KEY` |
| `xiaomi-token-plan-ams` | Xiaomi Token Plan AMS | `openai-completions` | `mimo-v2.6-flash` | `XIAOMI_TOKEN_PLAN_AMS_API_KEY` |
| `xiaomi-token-plan-cn` | Xiaomi Token Plan CN | `openai-completions` | `mimo-v2.6-flash` | `XIAOMI_TOKEN_PLAN_CN_API_KEY` |
| `xiaomi-token-plan-sgp` | Xiaomi Token Plan SGP | `openai-completions` | `mimo-v2.6-flash` | `XIAOMI_TOKEN_PLAN_SGP_API_KEY` |
| `command-code` | Command Code | `openai-completions` | `deepseek/deepseek-v4-flash` | `CMD_API_KEY` |
| `opencode-go` | OpenCode Go | `openai-completions` | `glm-5.4` | `OPENCODE_API_KEY` |
| `openrouter` | OpenRouter | `openai-completions` | `anthropic/claude-sonnet-5.5` | `OPENROUTER_API_KEY` |
| `vercel-ai-gateway` | Vercel AI Gateway | `openai-completions` | `anthropic/claude-sonnet-5.5` | `AI_GATEWAY_API_KEY` |
| `opencode` | OpenCode Zen | `openai-completions` | `kimi-k3.1-pro` | `OPENCODE_API_KEY` |
| `groq` | Groq | `openai-completions` | `openai/gpt-oss-120b` | `GROQ_API_KEY` |
| `cerebras` | Cerebras | `openai-completions` | `gpt-oss-120b` | `CEREBRAS_API_KEY` |
| `together` | Together AI | `openai-completions` | `moonshotai/Kimi-K3.1-Pro` | `TOGETHER_API_KEY` |
| `fireworks` | Fireworks AI | `openai-completions` | `accounts/fireworks/models/glm-5p3` | `FIREWORKS_API_KEY` |
| `deepinfra` | DeepInfra | `openai-completions` | `moonshotai/Kimi-K3.1-Pro` | `DEEPINFRA_API_KEY` |
| `siliconflow` | SiliconFlow | `openai-completions` | `zai-org/GLM-5.3` | `SILICONFLOW_API_KEY` |
| `siliconflow-cn` | SiliconFlow CN | `openai-completions` | `zai-org/GLM-5.3` | `SILICONFLOW_CN_API_KEY` |
| `deepseek` | DeepSeek | `openai-completions` | `deepseek-v4-pro` | `DEEPSEEK_API_KEY` |
| `moonshotai` | Moonshot Kimi | `openai-completions` | `kimi-k3` | `MOONSHOT_API_KEY` |
| `moonshotai-cn` | Moonshot Kimi CN | `openai-completions` | `kimi-k3` | `MOONSHOT_CN_API_KEY` |
| `google` | Google Gemini API | `google-interactions` | `gemini-4-neon` | `GEMINI_API_KEY` |
| `xai` | xAI | `openai-responses` | `grok-4.7` | `XAI_API_KEY` |
| `mistral` | Mistral | `openai-completions` | `mistral-large-latest` | `MISTRAL_API_KEY` |
| `xiaomi` | Xiaomi MiMo | `openai-completions` | `mimo-v2.6-pro` | `XIAOMI_API_KEY` |
| `zhipuai` | Zhipu BigModel | `openai-completions` | `glm-5.4` | `ZHIPU_API_KEY` |
| `alibaba` | Alibaba DashScope | `openai-completions` | `qwen4-max` | `DASHSCOPE_API_KEY` |
| `alibaba-cn` | Alibaba DashScope CN | `openai-completions` | `qwen4-max` | `DASHSCOPE_CN_API_KEY` |
| `alibaba-coding-plan` | Alibaba Coding Plan | `openai-completions` | `qwen3.7-plus` | `ALIBABA_CODING_PLAN_API_KEY` |
| `alibaba-coding-plan-cn` | Alibaba Coding Plan CN | `openai-completions` | `qwen3.7-plus` | `ALIBABA_CODING_PLAN_CN_API_KEY` |
| `volcengine-coding-plan` | Volcengine Ark Coding Plan | `openai-completions` | `ark-code-latest` | `VOLCENGINE_CODING_PLAN_API_KEY` |
| `scnet-token-plan` | SCNet Token Plan | `openai-completions` | `Kimi-K2.7-Code` | `SCNET_API_KEY` |

### 本地模型平台自动发现（免 API Key）

除云端 provider 外，Praxis 支持常见本机回环（`127.0.0.1` / `localhost`）推理平台的零配置探测与免 API Key 直连。探测结果缓存在 `catalog.cache` 中，运行 `praxis models --refresh` 或 `/models refresh` 可立即刷新；访问本机回环端点（探测、刷新与模型对话请求）会自动绕过系统 `HTTP_PROXY` / `ALL_PROXY` 代理环境变量，无需手工配置 `NO_PROXY`。

| 平台标识 | 显示名称 | 默认端点 | 探测与上下文窗口提取 |
| --- | --- | --- | --- |
| `ollama` | Ollama | `http://127.0.0.1:11434/v1` | 查询 `/api/tags` + `/v1/models` 并按 `/api/show` 提取真实 `num_ctx` |
| `lmstudio` | LM Studio | `http://127.0.0.1:1234/v1` | 查询 `/api/v0/models`（读取 `max_context_length`）与 `/v1/models` |
| `llama-cpp` | llama.cpp | `http://127.0.0.1:8080/v1` | 查询 `/props`（读取 `n_ctx`）与 `/v1/models` |
| `omlx` | oMLX | `http://127.0.0.1:8000/v1` | 单次 `:8000` 探测按响应特征自动区分 `omlx` / `splash` / `vllm` / `sglang` |
| `splash` | Splash | `http://127.0.0.1:8000/v1` | 同上 `:8000` 自动识别 |
| `vllm` | vLLM | `http://127.0.0.1:8000/v1` | 同上 `:8000` 自动识别（提取 `max_model_len`） |
| `sglang` | SGLang | `http://127.0.0.1:30000/v1` | 查询 `/v1/models` 与服务特征 |

如需修改本地端口、指定自定义局域网地址或固定 `:8000` 归属平台（如明确使用 `omlx` 或 `splash`），在 `models.json` 中声明对应 provider 的 `baseUrl` 即可覆盖自动探测结果；本机回环端点无需填写 `apiKey`。

### 模型重试、故障切换与配额停靠

模型请求链路内置了单路由重试、被动配额跟踪、多账户/备用模型故障切换以及长限流自动停靠恢复（`quota_park`）：

- **超时与单路由重试**：连接超时 `30s`，响应超时与流空闲超时均为 `120s`。单路由唯一时最多重试 `5` 次，存在其他账户或 `[model].fallback` 备用候选时每个候选最多重试 `3` 次；退避间隔 `1s`–`16s`（带抖动），单路由重试总等待上限 `120s`（重试连接不复用共享连接池）。HTTP/2 异常会自动降级为 HTTP/1.1 重试，OAuth 401 会强制刷新令牌重试一次，流式输出中途断连也会在安全可回滚时重试。
- **被动配额缓存与冷却**：每次模型响应或限流错误都会被动解析响应头中的配额窗口，包括 `x-codex-primary-*`/`x-codex-secondary-*`（`5h`/`7d`）、`x-ratelimit-*`（`requests`/`tokens`）与 `anthropic-ratelimit-*`（`unified`/`requests`/`tokens`），缓存在 Daemon 内存中并通过 `praxis auth status`（或 `auth/status` RPC）展示。候选失败后会按上游重置时间或默认阶梯退避（`60s` → `180s` → `600s` → `1800s`，最长 `24h`）进入冷却；请求成功或冷却到期后再空闲 `1h` 会重置退避计数。
- **多账户与备用模型切换**：候选顺序依次展开为主模型名下所有已启用的多账户、`[model].fallback` 中配置的备用模型（及其多账户），以及模型目录中相同模型 ID 的其他可用 provider。处于冷却中的候选会被跳过；只有当全部候选均在冷却中且最短剩余冷却不超过 `120s` 时，才原地等待后继续尝试。
- **`quota_park` 自动停靠与恢复**：当全部候选因配额耗尽或长限流冷却，且存在预计恢复时间不超过 `24h`（`86400s`）的冷却候选时，Daemon 会暂停当前回合，写入 `quota_parked` 事件，并创建一次性定时唤醒（在预计解除冷却后附加 `10s` 缓冲）。到期后调度器自动发送恢复提示从中断处继续执行（不受非用户唤醒上限与 `queue_paused` 阻塞）。同一会话最多连续自动停靠 `8` 次；Daemon 停机中或 `/auto` 预算已耗尽时不再自动停靠。

## 模型目录同步与缓存

远端模型列表缓存在状态目录的 `catalog.cache` 中，请求采用 HTTP `ETag` 与 `4 s` 单次超时，默认缓存有效期为 4 小时。其中 `clinepass` 从 `https://api.cline.bot/api/v1/ai/cline/recommended-models` 仅读取 `clinePass` 列表，其余内置 provider 从 `https://pi.dev` 同步，`zcode`、`minimax-code` 与 `minimax-code-global` 继承对应上游列表变化。

以下几类情况会触发远端目录刷新：

| 刷新类型 | 触发条件与行为 |
| --- | --- |
| 手动强制刷新 | 运行 `praxis models --refresh` 或在 TUI 输入 `/models refresh`，同步远端内置目录至 `catalog.cache`、刷新自定义 provider 模型列表，并重新下载下文的上下文窗口与价格数据 |
| Daemon 定时刷新 | daemon 启动约 1 分钟后检查一次，之后每小时检查：内置目录按 4 小时有效期刷新，自定义 provider 模型列表每 24 小时同步一次（上游已下架的模型会从列表移除，已有条目手动填写的字段保留） |
| 启动后台检查 | 进入 TUI 时在后台按 4 小时有效期检查并刷新，不阻塞界面渲染 |
| 按需刷新 | 运行 `praxis models`、无参数 `/model`，或选用了尚未出现在本地目录中的订阅模型标识（如 `cline-pass/...`）时请求远端；非订阅与直连模式不联网查询 |

### 上下文窗口与价格的默认来源

很多模型条目只有 `id`（例如从自定义 provider 的 `GET /models` 同步来的列表），没有上下文窗口和价格。对这些缺失字段，Praxis 用两份公开数据补齐：[models.dev](https://models.dev/api.json) 与 LiteLLM 的 [`model_prices_and_context_window.json`](https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json)。

- 只补 `models.json`、`catalog.cache` 与内置目录都没有给出的字段：`contextWindow`、`maxTokens` 与 `cost` 中为空的各项。显式配置始终优先。
- 补上的值与手工填写的值一样用于上下文预算、用量与费用统计以及 `praxis models` 输出。`maxTokens` 取数据中的输出上限，若不小于上下文窗口则不采用；补齐后如果 `maxTokens` 不小于上下文窗口，则改为上下文窗口的一半。
- 匹配顺序：先找 models.dev 中同一 provider id 下 `id` 完全相同的条目；再按归一化名称匹配；最后按去掉后缀的名称匹配。归一化会转为小写，去掉路由前缀（`openrouter/anthropic/`、`bedrock/…/`、`us.anthropic.` 等），并把版本号中的 `.` 视同 `-`（`claude-sonnet-4.5` 与 `claude-sonnet-4-5` 相同）。去后缀会去掉 `:free`、`:thinking`、`@20250929`、Bedrock 的 `-v1:0`、`-latest`、`-thinking` 与日期（`-20250929`、`-2025-04-14`）。
- 同一名称有多个候选时，依次取 models.dev 中模型厂商自己的条目、LiteLLM 中不带路由前缀的条目、models.dev 其他条目、LiteLLM 其他条目；每个字段取第一个有值的候选。这样转售商的加价不会盖过厂商原价。
- 数据由 daemon 在后台获取：daemon 启动约 1 分钟后检查缓存，之后每小时检查一次，缓存超过 24 小时才重新下载（单次超时 60 s）。在 TUI 接入自定义 provider 时，缓存缺失或过期会先下载再报告接入成功，避免随后新建的会话按默认值固定上下文窗口；手动强制刷新也会重新下载。某个来源下载失败时保留它的旧数据。加载配置只读缓存文件，从不等待网络；离线时使用旧缓存，没有缓存时不补任何字段。
- 需要网络访问 `models.dev` 与 `raw.githubusercontent.com`。

## 全局 `config.toml`

`config.toml` 开启严格字段校验（`deny_unknown_fields`），存在未知键时拒绝加载。MCP 服务器列表另置于 `mcp.json`，见 [工作区与扩展](workspace.md)。

| 节与键 | 默认值 | 说明 |
| --- | --- | --- |
| `[model].name` | 无 | 默认模型名或 `<provider>/<id>` 标识 |
| `[model].fallback` | `[]` | 主模型限流、配额耗尽、鉴权失败或重试耗尽时，按顺序切换的备用模型列表（模型名或 `<provider>/<id>`） |
| `[model].effort` | 无 | 推理强度：`none`、`minimal`、`low`、`medium`、`high`、`xhigh`、`max`、`persistent`（仅 `openai-codex`） |
| `[model].base_url` | 无 | 直连或非 OAuth provider 接口根地址；传入非目录模型时使用 OpenAI Responses API |
| `[model].api_key_env` | `"PRAXIS_API_KEY"` | 密钥环境变量名；直连无鉴权网关时设为空字符串 `""` |
| `[model].context_window` | `128000` | 默认模型上下文窗口大小（须大于 `0` 且大于 `reserve_output_tokens`） |
| `[model].reserve_output_tokens` | `16384` | 为响应预留的输出上限，须小于 `context_window` |
| `[execution].shell` | `"/bin/bash"` | 执行 Shell 命令使用的解释器路径 |
| `[execution].timeout_ms` | 未设置 | 单次执行、MCP 调用与同步委派共享的超时上限（毫秒）。与调用参数同时设置时取较短值。两者均未设置时不限时。 |
| `[execution].result_bytes` | `16384` | 单次执行返回截断字节上限 |
| `[execution].env_exclude` | `[]` | 从模型进程与本地 MCP 子进程中移除的环境变量名列表，支持 `*` 通配 |
| `[goal].check` | 未设置 | 用户在设置目标时未指定检查命令时，`goal.done` 默认运行的检查命令；在工作区经会话 shell 于 sandbox 内执行，在本次 `goal.done` 执行的期限内运行，受 `[execution].timeout_ms` 约束 |
| `[context].auto_compact` | `0.1` | 按模型总 `context_window` 计算主动压缩阈值：预留空间取 `round(context_window * auto_compact)` 与最小保留下限 `min(16384, context_window / 4)` 中的较大值，输入达到 `context_window - 预留空间` 时触发；触发后先尝试折叠较早的未折叠工具输出，折叠后仍超阈值再执行压缩。设为 `0` 仅关闭主动阈值压缩，上游返回上下文超长时仍启用三阶段溢出恢复（模型摘要 → 全部工具输出折叠加摘要 → 紧急本地摘要）。取值须在 `[0, 1)` 内，见 [Core](design/core.md#折叠压缩与用户原话) |
| `[web].mode` | `"auto"` | 联网搜索与抓取模式：`"auto"`（优先托管搜索或 MCP，不可用时回退本地后端）、`"hosted"`、`"mcp"`、`"praxis"`、`"off"` |
| `[web].backend` | 未设置 | `[web].mode` 回退到本地模式时使用的搜索后端 ID（如 `"tavily"`、`"brave"`、`"serper"`） |
| `[web].endpoint` | 未设置 | 本地搜索后端自定义 HTTP 接口地址 |
| `[web].api_key_env` | 未设置 | 本地搜索后端使用的密钥环境变量名 |
| `[web].mcp_server` | 未设置 | 优先使用的搜索 MCP 服务名（如 `"magpie"`） |
| `[web].user_agent` | 未设置 | 覆盖宿主网页抓取与搜索请求的 `User-Agent` 请求头 |
| `[sandbox].mode` | `"workspace-write"` | 解释器和后台进程的 sandbox 默认模式：`"workspace-write"` 可写工作区、`/tmp`、`$TMPDIR` 与 `writable_roots`；`"read-only"` 只可写 `/tmp` 与 `$TMPDIR`；`"off"` 不设 sandbox。会话可以单独覆盖模式（见下文说明），plan 模式期间强制使用 `read-only` 并禁用越权（`approval = "never"`）。见 [Core](design/core.md#sandbox-与越权) |
| `[sandbox].network` | `true` | 是否允许 sandbox 内的程序联网。`auto` 开启网络时也能连接 Unix socket |
| `[sandbox].gpu` | `true` | 是否允许 sandbox 内的程序访问 GPU（Linux 开放 `/dev/nvidia*`/`/dev/dri`，macOS 开放 Metal / IOAccelerator 设备访问） |
| `[sandbox].writable_roots` | `[]` | `workspace-write` 模式下额外可写的目录，支持 `~` 与环境变量展开，展开后须为绝对路径 |
| `[sandbox].approval` | `"auto"` | 需要在沙箱外运行时，`"auto"` 自动允许，`"on-request"` 询问用户，`"never"` 直接拒绝 |
| `[workspaces."<abs_path>"].memory_dir` | 无 | 覆写对应绝对路径工作区的项目记忆目录（工作区内相对路径，不含 `..`） |
| `[tui].fullscreen` | `true` | TUI 启动即进入备用屏幕并在整个会话期间捕获鼠标；设为 `false` 使用 inline 模式，把记录写入终端回滚区并保留终端原生选择，见 [TUI 交互](cli-and-tui.md#tui-交互) |
| `[tui].theme` | `"auto"` | TUI 配色：`"auto"` 在启动时（进入原始模式前）用 OSC 11 查询终端背景色，终端不应答或无法判断时用深色；`"dark"` / `"light"` 强制指定。文字配色取自日本传统色，深色终端用浅色调（白群、藤紫、若竹、芥子、今様色），浅色终端用深色调（納戸、菫、常磐、琥珀、臙脂）；代码块底色和语法高亮主题（`crates/praxis-tui/src/theme/*.tmTheme`）同样分两套 |
| `[tui].images` | `"auto"` | TUI 图片渲染协议：`"auto"` 自动探测终端，也可设为 `"halfblocks"`、`"kitty"`、`"sixel"`、`"iterm2"` 或 `"off"` |
| `[tui].max_width` | `0` | 对话记录（正文、代码块、表格、图、工具调用详情）的最大宽度，单位列。`0` 不限制，对话占满终端；其他取值允许 40–200，超出范围时加载配置报错。对话列靠左，从第 3 列开始，左右各至少留 2 列空白。顶部标签栏，以及底部的状态行、信息栏、输入框和提示行不受它限制，占满终端宽度并在两侧各留 2 列；Overview 浮在对话列右侧的空白里，放不下时盖在对话列右上角 |
| `[tui].density` | `"auto"` | 界面留白密度：`"auto"` 在不超过 24 行的终端使用 `"compact"`，否则用 `"normal"`；`"compact"` 输入框与消息之间不留空行，`"normal"` 输入框在文字上下各留一行 |
| `[log].file_level` | `"warn"` | 日志文件级别：支持 `off`、`error`、`warn`、`info`、`debug`、`trace`（不区分大小写）或 `EnvFilter` 指令（含 `=` 或 `,`，如 `"praxis=debug,reqwest=info,warn"`）。单独指定 `info`、`debug`、`trace` 时仅开启 `praxis` 的对应级别并将第三方依赖保持在 `warn`。优先级：`PRAXIS_LOG_FILE_LEVEL` > `PRAXIS_LOG` > `RUST_LOG` > `[log].file_level`。错误与配额日志中的敏感查询参数（如 `key`、`api_key`、`token`、`secret`、`password`、`auth` 等）及 `Bearer` 令牌会自动脱敏 |
| `[log].stderr_level` | 按运行模式 | `stderr` 日志级别；未设置时 `daemon run`、`daemon proxy`、`mcp serve`、`acp` 与 `web` 为 `"warn"`，其余 CLI 命令为 `"off"`。TUI 模式下无论此项或 `PRAXIS_LOG_STDERR` 取何值都强制抑制 `stderr` 输出。优先级：`PRAXIS_LOG_STDERR` > `[log].stderr_level` |
| `[log].stdout_level` | `"off"` | `stdout` 日志级别（TUI 与 `--json` / `--jsonl` 等结构化输出命令强制禁用）。优先级：`PRAXIS_LOG_STDOUT` > `[log].stdout_level` |
| `[log].file` | `<state_dir>/logs/praxis.log` | 日志输出文件基础路径，支持 `~` 与环境变量展开；可由 `PRAXIS_LOG_FILE` 覆盖。文件级别为 `off` 时不创建文件。Unix 下日志目录权限设为 `0700`、日志文件设为 `0600`，文件行内带 `[pid=<N>]` 进程标识；`daemon/logs` RPC 仅限本机访问 |
| `[log].rotation` | `"daily"` | 日志轮转策略：`"daily"`（按天，生成如 `praxis.2026-12-17.log`）、`"hourly"`（按小时，生成如 `praxis.2026-12-17-21.log`）或 `"never"`（直接写入目标文件名） |
| `[log].max_files` | `7` | 保留的轮转日志文件数量；`0` 表示不自动清理旧文件 |
| `[agents].max_running` | 不限 | 全局同时运行中的子会话数量上限 |
| `[agents].max_wake_depth` | 不限 | 由用户回合触发的跨会话连锁唤醒深度上限 |
| `[agents].max_unattended_wakes` | 不限 | 自上次用户消息后，允许由其他会话自动唤醒开启回合的最大次数 |
| `[agents].discover_acp` | `true` | 列出和启动 ACP Agent 时探测 daemon 所在机器的可执行文件。设为 `false` 时只使用显式配置，`init --global --update` 也会跳过探测结果 |
| `[agents.profiles.<name>]` | 空 | 命名外部 ACP Agent 配置（`name`、`command`、`args`、`env`、`inject_mcp`），同名配置优先于自动探测结果。模型与客户端只能按 profile 名引用，不能传任意命令或密钥。`inject_mcp` 默认 `true`，自动向外部 ACP Agent 注入 Praxis stdio MCP（`praxis mcp serve`），HTTP 服务默认不转交。用 `http_mcp = ["docs"]` 指定要传递的服务，适配器将收到所列服务的 URL 和解析后的请求头（包括认证信息）。设为 `false` 可禁用注入 |
| `[decisions.write].timeout` | 未设置 | 写入审批等待人工应答的超时时长（`humantime` 格式，如 `"20m"`、`"90s"`） |
| `[decisions.write].on_timeout` | `"deny"` | 写入超时后的自动结论，取 `"accept"` 或 `"deny"` |
| `[decisions.undo].timeout` | 未设置 | 撤销确认等待应答的超时时长 |
| `[decisions.undo].on_timeout` | `"deny"` | 撤销超时后的自动结论，取 `"accept"` 或 `"deny"` |
| `[decisions.auto].timeout` | 未设置 | 模型请求开启自主模式（`praxis.auto.start`）等待用户批准的时长 |
| `[decisions.auto].on_timeout` | `"deny"` | 自主模式开启请求超时后的自动结论，取 `"accept"` 或 `"deny"`；默认 `"deny"`，无人应答不会开始消耗预算 |
| `[decisions.question].timeout` | 未设置 | `praxis.ask_user` 等待用户回答的超时时长；未设置时一直等到用户回答或回合取消。超时一律按拒绝结案（`accepted=false`），这一节没有 `on_timeout` |
| `[relay.proxy]` | 无 | 按注册站点名设置 HTTP(S)、SOCKS5(H) 或 `direct`，见[代理优先级](relay.md#按站点设置出站代理) |
| `[[process]]` | 无 | 托管任意程序，字段与 `[[bridge]]` 相同，见[配置示例](relay.md#通用进程托管) |
| `[relay].app_url` | 无 | `praxis relay pair` 与工作台「配对与设备」的默认可信 Hosted Web 站点来源（HTTPS 或回环 HTTP），见 [配对、Relay 与多主机部署](relay.md) |
| `[[remote]].channel` | 必填 | 允许的远程渠道标识（如 `"feishu"`、`"telegram"`） |
| `[[remote]].user` | 必填 | 该渠道允许接入的用户标识 |
| `[[remote]].allow` | `[]` | 权限集合，元素可为 `"read"`、`"message"`、`"control"`、`"decide"`；可操作的工作区为本机经 `praxis trust allow` 信任且仍存在的全部项目 |
| `[[bridge]].name` | 必填 | Bridge 标识，非空且不含 `/`；输出日志至 `<state_dir>/bridge-<name>.log`（异常退出时 Daemon 按 2s–60s 指数退避自动拉起，连续稳定运行 30s 后重置退避） |
| `[[bridge]].command` | 必填 | Bridge 启动命令 |
| `[[bridge]].args` | `[]` | 传递给 Bridge 命令的参数数组 |
| `[[bridge]].login_shell` | `true` | 用 `$SHELL`（未设置时用 `/bin/sh`）以非交互登录模式启动，加载登录配置。设为 `false` 可直接执行命令。 |
| `[[bridge]].env` | `{}` | 在继承的 Daemon 环境上为此 Bridge 设置变量。登录脚本可覆盖同名变量。 |
| `[[hooks]].event` | 必填 | 钩子触发时机：`before_execution`、`after_execution` 或 `turn_end`，见[钩子](#钩子) |
| `[[hooks]].command` | 必填 | 钩子命令，经 `[execution].shell -c` 在工作区运行，事件 JSON 写入标准输入 |

新建 Chat 和两种 Bot 共用全局默认值。`auto` 让常驻解释器在工作区运行。模型需要写入其他目录时，可用 `escalate` 直接启动一次性进程，无需确认。`full-access` 从第一条命令起关闭 Praxis 执行沙箱，进程使用当前系统账户权限。低权限模式 `low` 在收到越界执行请求时询问，可选择仅允许一次，或在当前会话中记住同一解释器的相同完整命令。重启 Daemon 后需重新授权。

已有配置中显式写入的 `approval = "never"` 或 `"on-request"` 会继续生效。要让后续新会话使用自动模式，将全局配置的 `[sandbox].approval` 设为 `"auto"`，并将 `mode` 设为 `"workspace-write"`。

`[execution]`、`[goal]`、`[web]`、`[sandbox]` 与 `[tui]` 仅存于全局配置。会话创建时记录 `[execution]` 与 `[sandbox]`；修改 `[sandbox]` 后，已有会话在 `/reload` 后改用新策略，常驻解释器随之重启，下一次执行结果带 `stateReset`（`/reload` 同时更新项目信任、入口快照、技能、`mcp.json` 与钩子，不重新读取 `[execution]` 与 `[goal]`）。会话级权限设置（`mode`、`approval` 与可选的 `network`、`gpu`、`writable_roots`）写入 `sandbox_changed` 事件而不修改全局配置：`praxis --permissions <PRESET>` 为命令新建的会话设置，`praxis session <ID> permissions <PRESET>`、TUI `/permissions` 或带 `control` 权限的远程 `control/apply` 修改已有会话；有效权限优先级为 plan 模式强制 `read-only` 与 `approval = "never"`、会话级覆盖、`[sandbox]` 默认配置（其中 `network`、`gpu` 与 `writable_roots` 在会话未显式覆盖时沿用全局配置）。策略变化后下一次执行会重建解释器；fork 与派生子会话继承该设置。模型自身调用无权直接修改 sandbox。远程 `[[remote]]` 请求须在对应工作区经 `praxis trust allow` 信任且具备匹配的 `allow` 权限：`control` 可调用 `SetPermissions`、`session/revert` 与 `session/discard`，`message` 可调用 `session/fork`，`read` 可调用 `auth/status`，`decide` 可调用 `decision/answer`（但不允许设置 `remember = true` 写入本会话长期免审）；而 `bot/*`、`relay/manage`、`daemon/logs`、`workspace/trust`（写操作）、`daemon/stop`、`terminal/*`、`workspace/fileWrite`、`workspace/gitAction` 以及覆盖 `config`/`base_url` 仍只允许本机或已配对 Owner 发起。`[[hooks]]` 在全局与项目配置中都可声明，项目文件的条目只在项目受信任时加载，排在全局条目之后运行。`[tui]` 由 TUI 进程在本机读取，修改后重新打开 TUI 即生效；使用 `--remote` 时同样读取本机配置。`[decisions]`、`[[remote]]`、`[[bridge]]` 与 `[agents]` 也仅从启动 Daemon 时传入的用户配置文件读取（项目配置文件无权修改，避免随仓库分发的配置绕过环境隔离、写入审批或远程权限边界）；修改 `[[bridge]]` 后需执行 `praxis daemon restart`。`[[remote]]`、`[decisions]` 和 `[agents]` 支持热更新。Daemon 在处理远程请求和发送订阅通知前读取当前授权。删除用户或撤销 `read` 后，已有订阅会在下次发送前终止，包括历史回放。配置解析失败时保留上一份有效授权，请修正配置后确认撤销生效。

> 警告：将 `[decisions.write].on_timeout`、`[decisions.undo].on_timeout` 或 `[decisions.auto].on_timeout` 设为 `"accept"` 后，无人及时应答时 Daemon 会自动批准文件写入、撤销或开启自主模式，可能导致未审核的变更落盘或在无人值守时消耗模型预算；在 `[[remote]]` 中授予 `"message"` 或 `"decide"` 权限允许远程用户向本机任一受信任项目提交任务或审批写入。配置前核对 `<state_dir>/trust.toml` 中受信任的项目，并按最小权限原则设置 `allow`；对无人值守的待决定事项保持默认的 `"deny"`。

示例配置：

```toml
[model]
fallback = ["anthropic/claude-sonnet-4-6"]

[web]
mode = "auto"

[tui]
fullscreen = true
theme = "auto"
images = "auto"
max_width = 0
density = "auto"

[sandbox]
mode = "workspace-write"
network = true
gpu = true
writable_roots = ["~/.cache/my-tool"]
approval = "auto"

[decisions.write]
timeout = "20m"
on_timeout = "deny"

[decisions.auto]
timeout = "10m"
on_timeout = "deny"

[agents]
# max_running = 12
# max_wake_depth = 6
# max_unattended_wakes = 50

[agents.profiles.codex]
name = "Codex CLI"
command = "codex-acp"
args = []
env = { OPENAI_API_KEY = "$OPENAI_API_KEY" }
inject_mcp = true

[[bridge]]
name = "feishu"
command = "praxis-feishu"
login_shell = true
env = { NODE_ENV = "production" }
args = ["--env-file", "/path/to/praxis-feishu.env"]

[[remote]]
channel = "feishu"
user = "ou_example_user"
allow = ["read", "message", "decide"]

[[bridge]]
name = "telegram"
command = "praxis-telegram"
login_shell = true
args = ["--env-file", "/path/to/praxis-telegram.env"]

[[remote]]
channel = "telegram"
user = "123456789"
allow = ["read", "message", "decide"]

[[hooks]]
event = "turn_end"
command = "if ! git diff --quiet --check; then echo 'whitespace errors: run cargo fmt' >&2; exit 2; fi"
```

### 外部 ACP Agent

用 `praxis agent list` 查看 daemon 发现的工具，使用 `praxis agent create pi` 或 TUI 的 `/agent pi` 新建会话。Web 的 ACP 选择器读取同一份列表。运行时探测只检查可执行文件，不会改写配置或安装软件。首次启动需要 `npx` 或 `uvx` 的适配器时可能下载依赖。

| Profile | 自动选择的启动方式 |
| --- | --- |
| `opencode` | `opencode acp` |
| `minimax-code` | `mcode acp`，也检查 `~/.minimax-code/bin/mcode` |
| `pi` | 优先 `pi-acp`，检测到 Pi 后也可用 `npx -y pi-acp` |
| `claude` | 优先 `claude-agent-acp`，检测到 Claude Code 后也可用 `npx -y @agentclientprotocol/claude-agent-acp` |
| `zcode` | 优先 `zcode-acp`，检测到 macOS 的 ZCode.app 引擎或 `ZCODE_CJS` 指向的文件后也可用 `uvx --from zcode-acp==0.9.1 zcode-acp`。需要在 ZCode 内配置可用模型。默认关闭协议 trace 和 Praxis MCP 注入 |
| `dsh` | `dsh --profile acp` |
| `mistral-vibe` | `vibe-acp` |
| `glm-acp-agent` | `glm-acp-agent` |

## 多模型目录 `models.json`

在全局 `config.toml` 同级目录创建 `models.json`（可选 `$schema` 字段），用于扩充自定义 provider、覆盖内置模型参数、定义费用单价、配置请求头或用外部命令取密钥。相同 `<provider>/<id>` 条目以用户 `models.json` 覆盖合并；非 OAuth provider 仍可用 `--base-url` 或 `PRAXIS_BASE_URL` 覆盖接口基址。

```json
{
  "providers": {
    "gateway": {
      "baseUrl": "https://gateway.example/v1",
      "api": "openai-responses",
      "apiKey": "$PRAXIS_API_KEY",
      "headers": {
        "x-project": "$PRAXIS_PROJECT"
      },
      "models": [
        {
          "id": "gpt-5.4",
          "name": "GPT-5.4",
          "contextWindow": 128000,
          "maxTokens": 16384,
          "cost": {
            "input": 2.5,
            "cacheRead": 0.25,
            "cacheWrite": 0.0,
            "output": 10.0
          }
        }
      ]
    }
  }
}
```

目录中的模型统一以 `<provider>/<id>` 注册；通过 `[model].name`、`--model`、`PRAXIS_MODEL` 或 `/model` 选择时可传入 `<provider>/<id>`，当某个 `id` 在目录中唯一时可直接传 `<id>`。每个 provider 支持配置 `name`、`baseUrl`、`defaultModel`、`api`、`apiKey`、`apiKeyEnv`、`fast` 与 `headers`（为内置 provider 设置 `baseUrl` 时，该 provider 下未在 `models.json` 列出的内置模型也改用这个地址，密钥不会发往内置地址），单个模型条目可覆盖 `baseUrl`、`api` 与 `fast`，并配置 `name`、`contextWindow`、`maxTokens` 与 `cost`；未配置时先按[模型元数据](#上下文窗口与价格的默认来源)补齐，仍无数据时 `contextWindow` 取 `128000`、`maxTokens` 取 `16384`、价格为未知；`api` 可取 `"openai-responses"`、`"openai-completions"`、`"anthropic-messages"`、`"google-generative-ai"`（Gemini `generateContent`）、`"google-interactions"`（Gemini Interactions API）或 `"openai-codex-responses"`。

### 会话 Fast 与模型默认值

在空闲会话中输入 `/fast` 或 `/fast on` 开启，`/fast off` 显式关闭，`/fast default` 恢复继承。会话覆盖保存在当前会话，优先于模型和 provider。切换主模型时清除覆盖。显式关闭也会抑制备用模型的 Fast 请求，显式开启只作用于主模型，后台标题请求不继承显式开启。

在 `models.json` 中设置布尔字段 `fast`。模型条目优先，省略时继承 provider 的设置，两处都省略时关闭。只想加速一个模型时，直接在该模型的 `id` 旁加上 `"fast": true` 即可。内置 provider 的默认值也适用于未在文件中列出的模型。

例如，下面的 `magpie` 默认请求 Fast，`group/standard` 单独关闭。把网关地址和模型 ID 换成实际值。已有配置时保留原来的 `baseUrl`、`api`、认证和模型清单，只补充 `fast`。

```json
{
  "providers": {
    "magpie": {
      "baseUrl": "https://gateway.example/v1",
      "api": "openai-responses",
      "fast": true,
      "models": [
        { "id": "group/coding" },
        { "id": "group/standard", "fast": false }
      ]
    }
  }
}
```

`praxis models` 在开启的条目旁显示 `· fast`。`praxis models --json` 与 `praxis.models()` 返回每个模型合并后的 `fast` 值。刷新自定义目录会保留仍在列表中的模型设置，新模型继承 provider 默认值。模型目录不包含会话覆盖。

Praxis 按 `api` 选择请求字段，保留原模型 ID 和推理强度。通过 magpie 等网关时，按 Praxis 连接网关所用的协议处理。

| `api` | 开启 Fast 时追加的内容 |
| --- | --- |
| `openai-responses`、`openai-completions`、`openai-codex-responses`、`google-interactions` | 请求体 `"service_tier": "priority"` |
| `anthropic-messages` | 请求体 `"speed": "fast"`，并在 `anthropic-beta` 请求头中保留已有值、追加 `fast-mode-2026-02-01` |
| `google-generative-ai` | 请求体 `"serviceTier": "priority"` |

`fast: false` 只让 Praxis 省略加速参数。网关仍可应用自己的默认策略。模型列表显示的是请求设置，实际档位、可用性、额外费用和限流由上游决定。费用估算沿用模型的 `cost`，不会自动套用加价倍数。

### 单独配置生图模型

将 `images` 合并到现有 `models.json` 顶层。示例中的模型 ID 和网关名称要换成账户实际可用的值，只保留需要的路由。图片输入能力与生图能力分别配置。当前聊天模型负责调用工具，生图模型不会因为列在 `images` 中而进入聊天菜单。

```json
{
  "images": {
    "default": "openai/gpt-image-1",
    "models": {
      "openai/gpt-image-1": "openai-images",
      "xai/grok-imagine-image": "xai-images",
      "google/gemini-2.5-flash-image": "google-generative-ai"
    },
    "magpie": ["magpie"]
  }
}
```

`images.models` 的键是 `provider/模型ID`，值选择请求协议。使用该 provider 的 `baseUrl`、API key 和请求头。OAuth 账户不能直接用作图片路由。`images.default` 可省略，省略时每次都要指定 `model`。未配置 Magpie 时删除 `magpie` 数组。

| 协议 | 请求方式 |
| --- | --- |
| `openai-images` | 生成用 `/images/generations`，有参考图时用 `/images/edits` 上传 multipart |
| `openai-responses` | `/responses` 调用 `image_generation` 工具，键中填写支持该工具的 Responses 主模型 ID |
| `xai-images` | 生成或编辑使用 Images JSON 请求，优先获取 Base64 |
| `google-generative-ai` | `generateContent` 只取最终图片，跳过思考草稿 |
| `google-interactions` | `/interactions` 读取最终 `model_output` 中的图片 |

使用新版 `magpie-praxis` 插件时，插件在自己的 provider 中写入 `"magpieImages": true`。Praxis 将它加入 `images.magpie` 的有效列表，保留已有网关和默认图片模型。手工配置时，指定 `images.magpie` 或 provider 的 `magpieImages` 任一项即可。

Magpie 复用已配置的网关 provider，其 `baseUrl` 应指向 `/v1`。`await praxis.images.models()` 按需查询 `GET /v1/models?kind=image`。例如网关返回 `group/art`，则在 Praxis 里指定 `magpie/group/art`，发往网关的 ID 仍是 `group/art`。显式配置的静态路由按 `images.models` 直接调用。

`await praxis.capabilities('images')` 显示当前权限、静态路由和默认值。它不会试用密钥或验证上游配额。仅在受信任工作区、允许写入和联网的原生会话中使用。远程 Bridge 来源、其他会话代发和钩子不能直接调用。修改配置后用 `/reload` 刷新。

**费用与数据**　只有用户明确要求生图或编辑时才调用。例如 `await praxis.images.generate("画一棵水彩松树")`。用户指定本轮第一张附件时，可传 `reference=1`。工具会把提示词和指定图片发给所选上游，每次交付一张图，不会自动换供应商。取消或超时不能保证上游停止计费。图片以会话附件保存，未知费用保持未知。查看已有图片用 `praxis.show_image`，数据图表优先使用内联卡片。

### 密钥与请求头

`apiKey` 与 `headers` 字段值支持 `$VAR` / `${VAR}` 与 `~` 展开，也支持以 `!` 开头通过 `/bin/sh -c <cmd>` 取值（如 `"!pass show api/openai"`，取标准输出并去除首尾空白）。`models.json` 引用到的环境变量名会自动加入子进程环境变量过滤清单，防止模型执行的命令或本地 MCP 服务读取用户密钥，展开后的凭据与请求头值也不会写入 `history.db`。`cost` 下的 `input`、`cacheRead`、`cacheWrite` 与 `output` 单位均为美元 / 百万 token。

`headers` 值还支持 `{session_id}`（创建模型客户端时替换为当前会话 ID）与 `{turn_id}`（每次模型请求替换为当前回合 ID）模板变量。各 provider 的会话请求头统一由目录配置声明而不在客户端代码中硬编码分支，自定义网关也可复用同一机制；例如内置 `command-code` 声明了 `CommandCode-Session-Id: "{session_id}"`（同一会话各回合保持稳定），`opencode-go` 声明了 `x-opencode-session`、`x-opencode-request` 与 `x-opencode-client: "praxis"`，`minimax-code` 与 `minimax-code-global` 声明了 `x-mavis-session-id`。

> 注意：在用户 `models.json` 中为内置 provider 配置非空 `headers` 映射会整体替换而非合并其内置请求头；覆盖 `command-code`、`opencode-go`、`minimax-code` 等内置 provider 的请求头时，必须将需要保留的 `{session_id}`、`{turn_id}` 等请求头一并写入。

## 项目配置 `.praxis/project.toml`

项目配置文件位于受信任项目根目录（git worktree 使用主检出）的 `.praxis/project.toml`，用于指定项目记忆目录与项目级命令钩子：

```toml
[memory]
dir = ".praxis/memories"

[[hooks]]
event = "after_execution"
command = "git diff --quiet --name-only --diff-filter=ACM HEAD -- '*.rs' || cargo fmt --check"
```

`memory.dir` 必须为工作区内的相对路径且不含 `..`。`[[hooks]]` 的字段与全局配置相同。

## 钩子

钩子让用户在会话的固定位置插入自己的检查或收尾。一次事件先运行全局配置的 `[[hooks]]`，再运行项目配置的 `[[hooks]]`，最后按路径顺序运行 Python 钩子：

| 事件 | 触发时机 | 能否改变会话走向 |
| --- | --- | --- |
| `before_execution` | 模型提交的每个程序运行之前 | 可以阻止程序运行 |
| `after_execution` | 程序运行之后、结果交给模型之前 | 只能补充说明 |
| `turn_end` | 模型给出最终文本、回合即将关闭时 | 可以让模型继续当前回合 |

命令钩子以 `[execution].shell -c <command>` 在工作区运行，环境变量过滤与模型程序相同，事件 JSON 写入标准输入。公共字段为 `event`、`session_id`、`turn_id`、`workspace`；执行类事件另带 `python`（是否 Python 程序）、`code`（程序正文）与模型调用时的 `call_id`，`after_execution` 再带 `exitCode`、`output` 与 `error`（程序没有正常结束时为例外说明，否则为 `null`）。

| 结束方式 | 含义 |
| --- | --- |
| 退出码 0 | 标准输出非空时，作为 note 紧跟程序输出交给模型；为空则无事 |
| 退出码 2 | `before_execution`：程序不运行，stderr 为原因；`turn_end`：回合不结束，stderr 作为 note 让模型继续；`after_execution`：程序已经运行，stderr 作为 note |
| 其他退出码 | 不影响会话，stderr（为空时取标准输出）作为 note 交给模型 |
| 超过配置的执行时限或无法启动 | 被停止，说明作为 note 交给模型 |

用户用 `!sh`、`!py` 直接运行程序（不经过模型）时没有模型读取 note，`before_execution` 与 `after_execution` 的输出改为写成 `hook_output` 事件展示给用户；`turn_end` 的输出只有让模型继续的原因会交给模型，其余同样写成 `hook_output` 事件。

Python 钩子是文件中与事件同名的函数，文件放在全局 `config.toml` 同级的 `hooks/` 目录，或项目根目录的 `.praxis/hooks/`（仅项目受信任时加载）：

```python
# .praxis/hooks/lint.py
import subprocess

def after_execution(event):
    changed = subprocess.run(
        ["git", "diff", "--name-only", "--diff-filter=ACM", "HEAD"],
        capture_output=True, text=True, check=True,
    ).stdout.split()
    files = [name for name in changed if name.endswith(".rs")]
    if not files:
        return None
    subprocess.run(["rustfmt", "--edition", "2024", *files], check=False)
    return f"formatted {len(files)} file(s): {' '.join(files)}"
```

函数返回字符串等同于命令钩子的标准输出，返回 `{"block": "原因"}` 等同于退出码 2，返回 `None` 无事。`before_execution` 与 `after_execution` 在会话的 Python 解释器中运行，可以直接使用 `praxis`；`turn_end` 在独立的 `python3` 中运行，没有宿主连接。详见 [Python 库](design/python.md#钩子)。

> 警告：钩子与模型程序一样在 `[sandbox]` 设定的 sandbox 里以当前用户权限运行；`mode = "off"` 时没有任何隔离。sandbox 只限制写入和联网，钩子仍能读取当前用户可读的所有文件。项目目录的 `[[hooks]]` 与 `.praxis/hooks/` 在 `praxis trust allow` 后生效，启用前须确认配置与脚本内容可信。


## 默认超时

在本机 TUI 输入 `/settings` 编辑全局 `config.toml` 的 `[timeouts]`。Web 的状态弹窗中可在配置页查看。单位为毫秒，`0` 关闭该项计时。保存后新会话和新连接读取新值，已有连接保留创建时的设置。

| 键 | 默认毫秒 | 计时范围 |
|---|---:|---|
| `acp_connect_ms` | 30000 | 建立连接或更新配置 |
| `acp_commands_ms` | 5000 | 等待命令目录 |
| `acp_idle_ms` | 900000 | 对话连续没有事件 |
| `acp_compact_ms` | 120000 | 压缩连续没有事件 |
| `hook_ms` | 60000 | 单个钩子 |
| `shell_ms` | 0 | 未指定单次期限的 Shell 命令 |
| `goal_check_ms` | 0 | 执行目标检查命令 |

ACP 对话和压缩收到事件后重新计时。长时间静默运行的外部任务可以在创建时覆盖默认值。`execution.timeout_ms` 是用户配置的执行上限，仍然生效。
