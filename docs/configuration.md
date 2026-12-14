# 配置参考

## 文件位置与优先级

全局配置默认为 `$HOME/.config/praxis/config.toml`。当通过 `--config` 或 `PRAXIS_CONFIG` 指定其他路径时，同目录下的 `models.json`、`mcp.json`、`auth.json`、`AGENTS.md`、`memories/MEMORY.md` 与 `skills/` 同步切换到该配置目录；远端同步的模型目录缓存 `catalog.cache` 位于状态目录（默认 `$HOME/.local/state/praxis`）。

同名配置按以下顺序覆盖，由高到低生效：

1. 命令行选项：`--workspace`、`--config`、`--state-dir`、`--model`、`--base-url`
2. 环境变量：`PRAXIS_CONFIG`、`PRAXIS_STATE_DIR`、`PRAXIS_MODEL`、`PRAXIS_BASE_URL`
3. 配置文件：`models.json` 与 `config.toml`
4. 状态目录中的 `catalog.cache` 远端同步缓存
5. 内置模型目录与默认值

## 账户认证与内置订阅

登录凭据保存在与 `config.toml` 同级的 `auth.json` 中（Unix 下权限设为 `0600`）。运行 `praxis login <provider>`（或在 TUI 输入 `/login`）可完成对应账户授权；运行 `praxis logout <provider>` 移除凭据，运行 `praxis auth status` 查看全部状态。

未显式指定 `--model`、`PRAXIS_MODEL` 或 `[model].name`，且未使用自定义 `models.json` 或 `--base-url` / `[model].base_url` 时，Praxis 按内置顺序选择第一个已登录账户的默认模型。

### OAuth 账户

下列 6 个账户使用 OAuth 授权，运行时始终绑定内置官方服务地址，不受 `--base-url` 与 `PRAXIS_BASE_URL` 覆盖：

| 账户标识 | 显示名称 | 协议 | 默认模型 | 官方端点 |
| --- | --- | --- | --- | --- |
| `openai-codex` | OpenAI Codex | `openai-codex-responses` | `gpt-6.2-sol` | `https://chatgpt.com/backend-api/codex` |
| `github-copilot` | GitHub Copilot | `openai-completions` | `gemini-4-hydrogen` | `https://api.individual.githubcopilot.com` |
| `kimi-coding` | Kimi Code | `openai-completions` | `kimi-for-coding` | `https://api.kimi.com/coding/v1` |
| `zcode` | ZCode · Z.AI Coding Plan | `openai-completions` | `glm-5.4` | `https://api.z.ai/api/coding/paas/v4` |
| `minimax-code` | MiniMax Code · China | `anthropic-messages` | `MiniMax-M4` | `https://agent.minimax.cn/mavis/api/v1/llm/v1` |
| `minimax-code-global` | MiniMax Code · Global | `anthropic-messages` | `MiniMax-M4` | `https://agent.minimax.io/mavis/api/v1/llm/v1` |

其中 `zcode` 继承 `zai` 的模型列表并在每次请求时使用本地保存的业务令牌向 Z.AI 换取项目访问令牌；`minimax-code` 与 `minimax-code-global` 分别继承 `minimax-cn` 与 `minimax` 的模型列表并走各自的官方账户 OAuth 设备码授权流。

### API key 账户与内置订阅

内置目录中其余 provider（以及用户在 `models.json` 中添加的自定义 provider）均采用 API key 方式认证。凭据按以下顺序读取：

1. `auth.json` 中通过 `praxis login <provider>` 保存的密钥
2. `api_key_env` 指定的环境变量（未显式覆盖时使用下表默认环境变量）
3. `models.json` 中该 provider 声明的 `apiKey`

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
| `opencode-go` | OpenCode Go | `openai-completions` | `glm-5.4` | `OPENCODE_API_KEY` |

## 模型目录同步与缓存

Praxis 将远端拉取的模型列表写入状态目录下的 `catalog.cache`。ClinePass 从官方推荐端点仅同步 `clinePass` 列表，其余内置 provider 从 `pi.dev` 同步模型条目，使用 HTTP `ETag` 与 4 s 单次请求超时，默认缓存有效期为 4 小时。远端目录同步结果仅更新内置已知 provider 下的模型列表、上下文窗口、输出上限与单价，`zcode`、`minimax-code` 与 `minimax-code-global` 自动同步对应上游目录的更新。

刷新触发规则如下：

- 手动强制刷新：运行 `praxis update --models`。
- 启动后台刷新：打开 TUI 时在后台按 4 小时有效期执行非强制刷新，不阻塞界面启动。
- 命令按需刷新：执行 `/models`、无参 `/model` 或指定尚未出现在本地目录中的订阅模型标识（如 `cline-pass/...`）时触发刷新；仅当明确指定的订阅模型在本地缺失时强制请求远端，非订阅或直连模式不触发联网刷新。

## 全局 `config.toml`

Praxis 对 `config.toml` 使用严格字段校验，未知字段会报错拒绝加载。MCP 服务列表配置在同目录的 `mcp.json` 中，详见 [工作区与扩展](workspace.md)。

| 节与键 | 默认值 | 说明 |
| --- | --- | --- |
| `[model].name` | 无 | 默认模型名或模型目录中的 `<provider>/<id>` 标识 |
| `[model].effort` | 无 | 推理强度：`none`、`minimal`、`low`、`medium`、`high`、`xhigh`、`max` |
| `[model].base_url` | 无 | 直连或非 OAuth 模型根地址；传入直连地址且选择非目录模型时使用 OpenAI Responses API |
| `[model].api_key_env` | `"PRAXIS_API_KEY"` | 读取模型密钥的环境变量名；直连模式下设为空字符串时不要求环境变量 |
| `[model].context_window` | `128000` | 默认模型上下文窗口上限 |
| `[model].reserve_output_tokens` | `16384` | 为响应预留的输出 token 上限，须小于 `context_window` |
| `[execution].bun` | `"bun"` | Bun 可执行文件名或绝对路径 |
| `[execution].shell` | `"/bin/bash"` | 执行 Shell 命令使用的路径 |
| `[execution].timeout_ms` | `120000` | 单次工具执行、`pre_execute` 钩子、MCP 调用与子会话共享的超时毫秒数 |
| `[execution].result_bytes` | `16384` | 单次执行结果的截断字节上限 |
| `[execution].pre_execute` | `[]` | 执行前检查命令及参数数组，经 `stdin` 接收待执行 JS 代码，非零退出码拒绝执行 |
| `[execution].env_exclude` | `[]` | 从模型 Shell 与 MCP 子进程移除的环境变量列表，支持精确名与 `*` 通配符 |
| `[memory].warn_lines` | `100` | 创建会话或 `/reload` 时的记忆文件行数提醒阈值 |
| `[memory].warn_tokens` | `1500` | 创建会话或 `/reload` 时的记忆文件 token 提醒阈值 |
| `[workspaces."<abs_path>"].memory_dir` | 无 | 为指定绝对路径工作区覆盖项目记忆目录，须为工作区内相对路径且不含 `..` |

`[execution]` 仅存在于全局配置中，项目仓库内的配置文件无法修改 `pre_execute` 与 `env_exclude`。

## 多模型目录 `models.json`

在全局 `config.toml` 同目录创建 `models.json`，可用于覆写内置 provider、补充自定义模型条目、设置模型单价、自定义请求头以及命令取密钥。`models.json` 与 `catalog.cache`、内置目录合并加载，相同 `<provider>/<id>` 条目以用户 `models.json` 为准；非 OAuth provider 仍可通过 `--base-url` 或 `PRAXIS_BASE_URL` 覆盖接口根地址。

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
            "output": 10.0
          }
        }
      ]
    }
  }
}
```

目录字段与解析规则如下：

- **标识解析**：目录中的模型以 `<provider>/<id>` 注册；通过 `[model].name`、`--model`、`PRAXIS_MODEL` 或 `/model` 选择时，可传入 `<provider>/<id>`，当某个 `id` 在目录中唯一时也可直接传入 `<id>`。
- **接口与参数继承**：每个 provider 声明 `baseUrl`、`api`、`defaultModel`、`apiKey`、`apiKeyEnv` 与 `headers`，单个模型条目可覆写 `baseUrl` 与 `api`，并可选设置 `name`、`contextWindow`（默认 `128000`）、`maxTokens`（默认 `16384`）与 `cost`；`api` 取值为 `"openai-responses"`、`"openai-completions"`、`"anthropic-messages"` 或 `"openai-codex-responses"`。
- **凭据与请求头展开**：`apiKey` 与 `headers` 字符串支持 `$VAR` 或 `${VAR}` 环境变量展开，或以 `!` 开头通过 `/bin/sh -c` 执行命令并取去除首尾空白的标准输出，例如 `"!pass show api/openai"`。目录引用到的环境变量名会自动加入子进程环境变量过滤列表，解析后的密钥与请求头值不写入 `history.db`。
- **费用单位**：`cost` 下的 `input`、`cacheRead`、`cacheWrite` 与 `output` 单位均为美元 / 百万 token。

## 项目配置 `.praxis/project.toml`

项目配置文件位于受信任工作区的 `.praxis/project.toml`，仅接受 `[memory]` 与 `[check]` 两节：

```toml
[memory]
dir = ".praxis/memories"

[check]
command = ["cargo", "test", "--locked"]
on = "workspace_changed"
repair_rounds = 1
```

其中 `memory.dir` 必须为工作区内的相对路径且不含 `..`；`check.on` 设为 `"workspace_changed"`，`check.repair_rounds` 默认为 `0`，最高为 `1`。
