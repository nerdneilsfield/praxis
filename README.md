# Praxis

Praxis 是一个终端代码代理，提供交互式 TUI、单轮 CLI 调用与跨终端后台会话，用于在本地工作区执行命令、读写与修改文件、检索代码、查看 Git 状态以及调用 MCP 服务。支持 Linux 的 x86_64、ARM64 架构与 macOS 的 x86_64、Apple Silicon 架构，遵循 [MIT License](LICENSE)。

## 安装

运行时需要在 `PATH` 中提供 `Bun`、`Git`、`ripgrep` 与 `Bash`，也可通过全局配置 `execution.bun` 指定 `Bun` 可执行文件的绝对路径。官方发布归档在构建时已编入 SQLite，无需系统 SQLite 运行库。

从 [GitHub Releases](https://github.com/nerdneilsfield/praxis/releases) 下载对应平台的归档文件 `praxis-<version>-<target>.tar.gz` 与 `SHA256SUMS`。其中 `<version>` 为发布版本号，例如 `0.1.0`；`<target>` 取 `linux-x86_64`、`linux-aarch64`、`macos-x86_64` 或 `macos-aarch64`。

校验归档并将可执行文件安装到 `$HOME/.local/bin`，Linux 下将 `shasum -a 256 -c -` 替换为 `sha256sum -c -`：

```bash
grep "praxis-<version>-<target>.tar.gz" SHA256SUMS | shasum -a 256 -c -
bundle="$(mktemp -d)"
tar -xzf "praxis-<version>-<target>.tar.gz" --strip-components=1 -C "$bundle"
mkdir -p "$HOME/.local/bin"
install -m 755 "$bundle/praxis" "$HOME/.local/bin/praxis"
export PATH="$HOME/.local/bin:$PATH"
praxis --help
```

命令成功后输出版本号与子命令帮助。若直接从当前仓库源码编译，安装稳定版 Rust 工具链后运行：

```bash
cargo install --path . --locked --features bundled-sqlite
```

## 快速开始

Praxis 以当前用户权限在工作区中执行模型生成的代码与本地命令，使用时应接入可信模型网关。如需过滤敏感环境变量或拦截待执行代码，可在全局 `[execution]` 中配置 `env_exclude` 与 `pre_execute`。

1. **写入全局配置并导出密钥**：在 `$HOME/.config/praxis/config.toml` 配置默认模型与 OpenAI Responses API 的 `/v1` 根路径。Praxis 向该路径下的 `/responses` 发送请求，随后读取环境变量中的密钥；连接无鉴权本地网关时，将 `api_key_env` 设为空字符串 `""`。

   ```toml
   [model]
   name = "gpt-5.4"
   base_url = "https://gateway.example/v1"
   api_key_env = "PRAXIS_API_KEY"
   ```

   ```bash
   export PRAXIS_API_KEY="<your_api_key>"
   ```

2. **核对生效配置**：确认配置路径与字段已正确加载，该命令输出不含密钥值。

   ```bash
   praxis config show --sources
   ```

   输出类似如下，末尾括号标注各项配置来源：

   ```text
   workspace = /path/to/repo (default)
   config = /home/user/.config/praxis/config.toml (default)
   state_dir = /home/user/.local/state/praxis (default)
   project.trust = unset (trust state)
   project.enabled = false (trust state)
   model.name = gpt-5.4 (/home/user/.config/praxis/config.toml)
   model.effort = default (default)
   model.base_url = https://gateway.example/v1 (/home/user/.config/praxis/config.toml)
   ...
   ```

3. **发起第一轮对话**：进入目标项目目录后直接运行 `praxis` 启动 TUI，或执行 `praxis run` 运行单轮任务。

   ```bash
   praxis run "说明这个仓库的入口与主要模块"
   ```

   首次在交互终端进入尚未记录信任状态的工作区时，Praxis 会提示确认是否信任该项目。任务结束后，`stderr` 打印新建会话编号 `session <id>`，`stdout` 输出模型回答。

## 日常使用

### 工作区与会话

未传入 `--workspace` 时，Praxis 在 Git 仓库中自动定位仓库根目录，在非 Git 目录中使用当前目录。会话历史、模型选择与文件变更快照保存在默认状态目录 `$HOME/.local/state/praxis` 下的 `history.db` 中。

在 TUI 中首次提交消息时，若后台尚未运行服务，Praxis 会自动启动守护进程；关闭 TUI 时进行中的回合在后台继续执行，终端会打印重连命令 `praxis --session <id> tui`。守护进程从其启动环境读取凭据变量，应在导出环境变量的同一终端启动 TUI 或 `daemon start`。直接运行单轮 CLI 命令且后台未启动服务时，命令在当前进程执行。

### CLI 与斜杠命令

全局选项位于子命令之前，包括 `--workspace <dir>`、`--config <file>`、`--state-dir <dir>`、`--session <id>`、`--model <name>` 与 `--base-url <url>`。其中 `--session <id>` 用于续接当前工作区的已有会话；以 `/` 开头的命令既可作为 CLI 参数执行，也可在 TUI 输入框内直接发送。

| 命令 | 说明 |
| --- | --- |
| `praxis` / `praxis tui` | 在当前工作区打开 TUI，加 `--session <id>` 恢复指定会话 |
| `praxis run "<prompt>"` | 新建会话或配合 `--session <id>` 续接会话并执行一轮任务 |
| `praxis sessions` | 列出当前工作区的全部会话编号 |
| `praxis /models` | 列出配置中的模型、协议、上下文窗口与单价，加 `--session <id>` 标出当前模型 |
| `praxis /model [<name>]` | 查看模型，或配合 `--session <id>` 切换并持久化该会话的模型 |
| `praxis /effort [<level>]` | 查看或设置推理强度：`none`、`minimal`、`low`、`medium`、`high`、`xhigh`、`max` |
| `praxis --session <id> usage` / `/usage` | 查看上下文占用、请求次数、缓存命中率、费用、首 token 延迟与工具耗时 |
| `praxis --session <id> context` / `/context` | 查看当前输入 token 估算与可用预算 |
| `praxis --session <id> compact` / `/compact` | 压缩较早的已完成回合以释放上下文空间 |
| `praxis --session <id> /reload` | 重新加载入口文件、信任状态、项目技能及 `config.toml` 中的 MCP 服务 |
| `praxis --session <id> /refine` | 基于当前会话整理工作区记忆，展示 diff 并确认后写入；在 TUI 输入 `/refine global` 或在 CLI 传入 `"/refine global"` 整理全局记忆 |
| `praxis --session <id> undo` | 展示变更路径并确认后，撤销最近一次已完成且改动工作区文件的普通回合，还原文件内容与权限，每会话保留最近 16 个快照 |
| `praxis daemon start` | 显式启动后台守护进程，供多客户端共享 |
| `praxis attach <session_id> [--after <n>]` | 以 JSON 行格式订阅会话事件与流式文本，`--after <n>` 仅读取序号大于 `<n>` 的事件 |
| `praxis cancel <session_id> <turn_id>` | 取消指定会话中正在执行的回合及关联子进程 |
| `praxis config show [--sources]` | 输出合并后的生效配置及配置来源 |

### TUI 按键

| 场景 | 按键 | 作用 |
| --- | --- | --- |
| 输入与排队 | `Enter` | 发送任务，运行中发送的新输入进入队列 |
| 输入与排队 | `Shift+Enter` / `Alt+Enter` / `Ctrl+J` | 插入换行 |
| 输入与排队 | `Ctrl+Z` | 取出最近一条排队输入放回编辑框 |
| 输入与排队 | `↑` / `↓` | 在首行或末行翻阅输入历史，也可配合 `Alt` 使用 |
| 取消与清空 | `Esc` / `Ctrl+C` | 取消运行中的回合，未执行的排队输入退回 `↑` 历史；空闲时 `Ctrl+C` 清空输入 |
| 会话与视图 | `Ctrl+P` | 打开工作区会话列表，用 `↑` / `↓` 选择、`Enter` 切换、`Esc` 关闭 |
| 会话与视图 | `Ctrl+O` | 展开或折叠工具调用输出 |
| 会话与视图 | `PageUp` / `PageDown` / 鼠标滚轮 | 滚动会话记录，按 `Ctrl+End` 跳回底部 |
| 会话与视图 | `Ctrl+Q` | 退出 TUI |
| 写入确认框 | `y` / `n` / `Esc` | 同意或拒绝写入 diff；`Ctrl+C` 拒绝并取消回合，`PageUp`/`PageDown`/`↑`/`↓` 滚动 diff |

## 工作区配置与扩展

### 信任管理

工作区信任控制 Praxis 是否读取项目内的 `AGENTS.md`、项目记忆、项目技能与 `.praxis/project.toml` 检查命令；模型执行的 Shell 命令仍以当前用户权限运行。

```bash
praxis trust
praxis trust status
praxis untrust
```

执行 `praxis untrust` 撤销信任后，曾在受信任状态下创建的会话需要重新执行 `praxis trust` 才能恢复。

### 指令文件、记忆与自动检查

Praxis 在创建会话时读取全局配置目录 `$HOME/.config/praxis/` 下的 `AGENTS.md` 与 `memories/MEMORY.md`；在受信任工作区同时读取仓库根目录的 `AGENTS.md` 与 `<memory_dir>/MEMORY.md`，`<memory_dir>` 默认为 `.praxis/memories`。修改入口文件后，在会话中执行 `/reload` 即可重新加载；执行 `/refine` 或 `/refine global` 会先展示完整 diff，输入 `y` 或 `yes` 后写入记忆文件。

在受信任的工作区创建 `.praxis/project.toml`，可自定义记忆目录与代码修改后的自动检查命令：

```toml
[memory]
dir = ".praxis/memories"

[check]
command = ["cargo", "test", "--locked"]
on = "workspace_changed"
repair_rounds = 1
```

其中 `on` 设为 `"workspace_changed"`，`repair_rounds` 默认为 `0`，设为 `1` 时会在检查失败后自动进入一轮修复。

### 自定义技能

每个技能是一个包含 `SKILL.md` 的目录，文件顶部通过 YAML front matter 声明名称与触发说明。Praxis 依次搜索全局 `$HOME/.agents/skills`、全局配置同级目录 `skills/` 以及受信任工作区的 `.agents/skills/`：

```markdown
---
name: review
description: Review changes for correctness and regressions
---

Inspect the diff and callers, then report concrete defects.
```

若某个技能只由人工参照而不交给模型检索，在 front matter 中添加 `disable-model-invocation: true`。

### MCP 服务

在全局 `config.toml` 中通过 `[mcp.servers.<name>]` 以 stdio 方式接入 MCP 服务。服务在工作区根目录启动，子进程环境中自动移除模型密钥变量以及 `execution.env_exclude` 匹配的变量。修改服务配置后在会话中执行 `/reload` 即可生效：

```toml
[mcp.servers.files]
command = "bun"
args = ["/absolute/path/to/mcp-files.ts", "/path/to/repo"]
```

## 配置参考

### 覆盖优先级

同名配置按以下顺序覆盖，由高到低生效：

1. 命令行选项：`--workspace`、`--config`、`--state-dir`、`--model`、`--base-url`
2. 环境变量：`PRAXIS_CONFIG`、`PRAXIS_STATE_DIR`、`PRAXIS_MODEL`、`PRAXIS_BASE_URL`
3. 配置文件：`models.json` 与 `config.toml`
4. 内置默认值

全局配置文件与模型目录始终位于同一目录；通过 `--config` 或 `PRAXIS_CONFIG` 指定其他配置文件时，同目录下的 `models.json`、`AGENTS.md`、`memories/MEMORY.md` 与 `skills/` 同步切换。

### 全局 `config.toml`

| 节与键 | 默认值 | 说明 |
| --- | --- | --- |
| `[model].name` | 无 | 默认模型名或 `models.json` 中的模型标识 |
| `[model].effort` | 无 | 推理强度：`none`、`minimal`、`low`、`medium`、`high`、`xhigh`、`max` |
| `[model].base_url` | 无 | OpenAI Responses API `/v1` 根地址，未配置 `models.json` 时生效 |
| `[model].api_key_env` | `"PRAXIS_API_KEY"` | 读取模型密钥的环境变量名，空字符串时不发送认证头 |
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
| `[workspaces."<abs_path>"].memory_dir` | 无 | 为指定绝对路径工作区覆盖项目记忆目录，须为工作区内相对路径 |
| `[mcp.servers.<name>]` | 无 | MCP 服务启动命令 `command` 与参数数组 `args` |

### 多模型目录 `models.json`

需要管理多个模型、自定义请求头、外部命令取密钥或统计 token 费用时，在全局 `config.toml` 同目录创建 `models.json`。目录非空时，所选模型按目录解析，模型级 `baseUrl`、`api`、`contextWindow`、`maxTokens` 与 `cost` 取自该文件；命令行 `--base-url` 与环境变量 `PRAXIS_BASE_URL` 仍可覆盖 `baseUrl`。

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

目录中的模型以 `<provider>/<id>` 注册；通过 `[model].name`、`--model`、`PRAXIS_MODEL` 或 `/model` 指定模型时，可传入 `<provider>/<id>`，当某个 `id` 在目录中唯一时也可直接使用 `<id>`。单条模型配置中可覆写所在 provider 的 `baseUrl` 与 `api`，目前实现的协议值为 `"openai-responses"`。

`apiKey` 与 `headers` 的字符串支持用 `$VAR` 或 `${VAR}` 展开环境变量，或以 `!` 开头执行 Shell 命令获取标准输出，例如 `"!pass show api/openai"`。`apiKey` 中引用到的第一个环境变量会自动加入子进程环境变量过滤列表，解析后的密钥与自定义请求头不写入 `history.db`。`cost` 中的 `input`、`cacheRead` 与 `output` 单位均为美元 / 百万 token。

## 许可证

Praxis 采用 [MIT License](LICENSE)。
