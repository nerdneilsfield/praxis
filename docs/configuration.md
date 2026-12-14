# 配置参考

## 文件位置与优先级

全局配置默认为 `$HOME/.config/praxis/config.toml`。当通过 `--config` 或 `PRAXIS_CONFIG` 指定其他路径时，同目录下的 `models.json`、`AGENTS.md`、`memories/MEMORY.md` 与 `skills/` 会同步切换到该配置目录。

同名配置按以下顺序覆盖，由高到低生效：

1. 命令行选项：`--workspace`、`--config`、`--state-dir`、`--model`、`--base-url`
2. 环境变量：`PRAXIS_CONFIG`、`PRAXIS_STATE_DIR`、`PRAXIS_MODEL`、`PRAXIS_BASE_URL`
3. 配置文件：`models.json` 与 `config.toml`
4. 内置默认值

## 全局 `config.toml`

Praxis 对 `config.toml` 使用严格字段校验，未知字段会报错拒绝加载。

| 节与键 | 默认值 | 说明 |
| --- | --- | --- |
| `[model].name` | 无 | 默认模型名或 `models.json` 中的模型标识 |
| `[model].effort` | 无 | 推理强度：`none`、`minimal`、`low`、`medium`、`high`、`xhigh`、`max` |
| `[model].base_url` | 无 | OpenAI Responses API `/v1` 根地址，未配置 `models.json` 时生效 |
| `[model].api_key_env` | `"PRAXIS_API_KEY"` | 读取模型密钥的环境变量名，设为空字符串时不发送认证头 |
| `[model].context_window` | `128000` | 模型上下文窗口上限 |
| `[model].reserve_output_tokens` | `16384` | 为响应预留的输出 token 上限，须小于 `context_window` |
| `[execution].bun` | `"bun"` | Bun 可执行文件名或绝对路径 |
| `[execution].shell` | `"/bin/bash"` | 执行 Shell 命令使用的路径 |
| `[execution].timeout_ms` | `120000` | 单次工具执行与 `pre_execute` 钩子的超时毫秒数 |
| `[execution].result_bytes` | `16384` | 单次执行结果的截断字节上限 |
| `[execution].pre_execute` | `[]` | 执行前检查命令及参数数组，经 `stdin` 接收待执行 JS 代码，非零退出码拒绝执行 |
| `[execution].env_exclude` | `[]` | 从模型 Shell 与 MCP 子进程移除的环境变量列表，支持精确名与 `*` 通配符 |
| `[memory].warn_lines` | `100` | 创建会话或 `/reload` 时的记忆文件行数提醒阈值 |
| `[memory].warn_tokens` | `1500` | 创建会话或 `/reload` 时的记忆文件 token 提醒阈值 |
| `[workspaces."<abs_path>"].memory_dir` | 无 | 为指定绝对路径工作区覆盖项目记忆目录，须为工作区内相对路径且不含 `..` |
| `[mcp.servers.<name>]` | 无 | MCP 服务启动命令 `command` 与参数数组 `args` |

`[execution]` 仅存在于全局配置中，项目仓库内的配置无法设置或修改 `pre_execute` 与 `env_exclude`。

## 多模型目录 `models.json`

在全局 `config.toml` 同目录创建 `models.json`，可用于管理多个 provider、模型单价、自定义请求头以及命令取密钥。目录非空时，所选模型从该文件解析，`baseUrl`、`api`、`contextWindow`、`maxTokens` 与 `cost` 均取自目录条目，命令行 `--base-url` 与环境变量 `PRAXIS_BASE_URL` 仍可覆盖 `baseUrl`。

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
- **接口与参数继承**：每个 provider 声明 `baseUrl`、`api`、`apiKey` 与 `headers`，单个模型条目可覆写 `baseUrl` 与 `api`，并可选设置 `name`、`contextWindow`（默认 `128000`）、`maxTokens`（默认 `16384`）与 `cost`；`api` 用于指定请求协议，如 `"openai-responses"`。
- **凭据与请求头展开**：`apiKey` 与 `headers` 字符串支持 `$VAR` 或 `${VAR}` 环境变量展开，或以 `!` 开头通过 `/bin/sh -c` 执行命令并取去除首尾空白的标准输出，例如 `"!pass show api/openai"`。`apiKey` 中首个引用的环境变量名会自动加入子进程环境变量过滤列表，解析后的密钥与请求头值不写入 `history.db`。
- **费用单位**：`cost` 下的 `input`、`cacheRead` 与 `output` 单位均为美元 / 百万 token。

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
