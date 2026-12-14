# Praxis

Praxis 是一个终端代码代理，提供交互式 TUI、单轮 CLI 调用与跨终端后台会话，用于在工作区中执行命令、读写与修改文件、检索代码、查看 Git 状态以及调用 MCP 服务。支持 Linux 的 `x86_64`、`aarch64` 架构与 macOS 的 `x86_64`、`aarch64` 架构，遵循 [MIT License](LICENSE)。

## 安装

运行时需要在 `PATH` 中提供 `Git`、`ripgrep` 与 `Bash`，使用 Python 工具时还需要 `python3`。`Bash` 的路径可在全局配置 `execution.shell` 中指定，默认 `/bin/bash`。发布的 Linux 二进制（musl 目标）完全静态链接，不依赖任何动态库，SQLite 与 TLS 均已编入；macOS 二进制仅链接系统自带库。

从 [GitHub Releases](https://github.com/nerdneilsfield/praxis/releases) 下载对应平台的 `praxis-<version>-<target>.tar.gz` 与 `SHA256SUMS`。其中 `<version>` 为发布版本号，如 `0.1.0`；`<target>` 取 `linux-x86_64`、`linux-aarch64`、`macos-x86_64` 或 `macos-aarch64`。

校验归档并将可执行文件安装到 `$HOME/.local/bin`；在 Linux 下将 `shasum -a 256 -c -` 替换为 `sha256sum -c -`：

```bash
grep "praxis-<version>-<target>.tar.gz" SHA256SUMS | shasum -a 256 -c -
bundle="$(mktemp -d)"
tar -xzf "praxis-<version>-<target>.tar.gz" --strip-components=1 -C "$bundle"
mkdir -p "$HOME/.local/bin"
install -m 755 "$bundle/praxis" "$HOME/.local/bin/praxis"
export PATH="$HOME/.local/bin:$PATH"
praxis --help
```

命令成功后输出版本号与子命令列表。若需从源码编译或配置开发环境，见 [开发指南](docs/development.md)。

## 快速开始

Praxis 以当前用户权限在工作区中执行模型生成的代码与本地命令，且运行时不提供容器或系统沙箱；使用时应接入可信模型网关与工作区，如需过滤环境变量或拦截待执行代码，可在全局 `[execution]` 中配置 `env_exclude` 与 `pre_execute`。

1. **配置模型认证（二选一）**：

   - 登录订阅或内置账户：运行以下命令完成 OAuth 授权或录入 API key，凭据保存于 `$HOME/.config/praxis/auth.json`（Unix 权限 `0600`）。支持 OAuth 登录的账户包括 `openai-codex`、`github-copilot`、`kimi-coding`、`zcode`、`minimax-code` 与 `minimax-code-global`；内置 API key provider（如 `clinepass`）及自定义目录项也可用同一命令保存密钥，或直接导出对应环境变量。未显式设置默认模型且无自定义 `models.json` 时，Praxis 自动选用首个已登录账户的默认模型。

     ```bash
     praxis auth login openai-codex
     ```

   - 或接入直连网关：在 `$HOME/.config/praxis/config.toml` 配置默认模型与 OpenAI Responses API 的 `/v1` 根路径，并导出密钥环境变量；连接无鉴权本地网关时，将 `api_key_env` 设为空字符串 `""`。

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
   model.effort = default (default)
   model.name = gpt-5.4 (/home/user/.config/praxis/config.toml)
   model.base_url = https://gateway.example/v1 (/home/user/.config/praxis/config.toml)
   ...
   ```

3. **发起第一轮对话**：进入目标项目目录后直接运行 `praxis` 打开 TUI，或在终端执行单轮命令：

   ```bash
   praxis exec "说明这个仓库的入口与主要模块"
   ```

   首次在交互终端进入尚未记录信任状态的工作区时，Praxis 询问是否信任该项目。任务完成后，`stderr` 打印新建会话编号 `session <id>`，`stdout` 输出回答文本。

## 常见用法

```bash
praxis                                      # 打开当前工作区 TUI
praxis auth login minimax-code                   # 完成 MiniMax Code (China) OAuth 登录
praxis auth status                          # 查看全部已配置账户的登录状态
praxis models --refresh                    # 立即更新本地远端模型目录缓存
praxis models                              # 列出可用模型、协议与单价
praxis exec --session <id> "继续修复测试"  # 在已有会话中续接任务
praxis sessions                             # 列出当前工作区的会话编号
praxis session <id> revert                # 确认后撤销最近一轮工作区文件改动
```

在 TUI 内可输入 `/login` 打开账户选择框，`Ctrl+E` 切换编辑框高度（自适应、半屏、全屏），`Ctrl+O` 展开或折叠工具调用结果；完整命令与按键列表见 [CLI 与 TUI 手册](docs/cli-and-tui.md)。

## 高频配置

配置优先级从高到低为：命令行选项（如 `--model`、`--base-url`、`--config`）、环境变量（`PRAXIS_*`）、配置文件（`models.json` 与 `config.toml`）、状态目录的 `catalog.cache` 模型缓存，最后是内置目录与默认值。

OAuth 账户、订阅套餐、多模型目录 `models.json` 与 `config.toml` 全量参数见 [配置参考](docs/configuration.md)；工作区信任、`AGENTS.md`、自动检查、自定义技能与 `mcp.json` 见 [工作区与扩展](docs/workspace.md)。

## 文档

- [CLI 与 TUI 手册](docs/cli-and-tui.md)：工作区与守护进程机制、登录与目录命令、斜杠命令与 TUI 按键。
- [配置参考](docs/configuration.md)：优先级规则、`auth.json`、内置账户与订阅套餐、模型目录更新、`config.toml`、`models.json` 与 `.praxis/project.toml`。
- [工作区与扩展](docs/workspace.md)：信任管理、`AGENTS.md` 与记忆文件、自动检查、自定义技能与基于 `mcp.json` 的 MCP 服务。
- [开发指南](docs/development.md)：源码编译、测试、基准测试与静态检查、代码模块、Code Mode 接口与交叉打包流程。

## 许可证

Praxis 采用 [MIT License](LICENSE)。
