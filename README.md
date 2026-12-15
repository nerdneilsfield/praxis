# Praxis

> **More intelligence, less harness.**<br>
> **More work accomplished, less attention required.**

Praxis 是一个面向编程智能体的通用运行环境。它让模型能把想法写成程序，直接作用于真实环境，再根据结果改变做法。模型越强，同一套运行环境就应该让它完成越多有用的工作。

我们追求的是用户认可的成果，以及为取得这些成果付出的计算、注意力和重复劳动。用户决定想完成什么，并且可以随时改变目标；模型决定如何行动，可以现场写程序、推翻自己的计划；运行时提供能力与反馈；界面让人随时接手，也可以放手几小时后再回来。这些取舍的完整论述见[设计哲学](docs/design/SPEC.md)。

Praxis 用 Rust 编写，支持 Linux 与 macOS 的 `x86_64`、`aarch64` 架构，采用 [MIT License](LICENSE)。交互式 TUI、单轮 CLI、常驻 Daemon、编辑器 ACP 服务与内嵌 `praxis` Python 库共用同一套会话历史和执行核心，可在本地多标签页、看板以及经 SSH `--remote` 连接的远程终端之间继续同一项工作。

## 安装

运行时需要在 `PATH` 中提供 `git`、`ripgrep`（`rg`）与 Bash（默认 `/bin/bash`，可在配置中修改）；使用 Python 工具时还需要 `python3`。发布的 Linux 归档基于 musl 静态链接，已编入 SQLite 与 rustls；macOS 二进制仅链接系统库。

macOS 与 Linux 推荐用 Homebrew 安装。先添加 tap，再安装：

```bash
brew tap nerdneilsfield/apps
brew install --cask nerdneilsfield/apps/praxis
```

每次发布新版本后，release 工作流会自动更新 tap 里的 cask，用 `brew upgrade --cask praxis` 即可升级，用 `brew uninstall --cask praxis` 卸载。

不用 Homebrew 时，从 [GitHub Releases](https://github.com/nerdneilsfield/praxis/releases) 下载对应平台的 `praxis-<version>-<target>.tar.gz` 与 `SHA256SUMS`。其中 `<version>` 为发布版本号（例如 `0.2.0`），`<target>` 取 `linux-x86_64`、`linux-aarch64`、`macos-x86_64` 或 `macos-aarch64`。

校验归档后将二进制安装到 `$HOME/.local/bin`。以下为 macOS 命令示例；在 Linux 下将 `shasum -a 256 -c -` 替换为 `sha256sum -c -`：

```bash
grep "praxis-<version>-<target>.tar.gz" SHA256SUMS | shasum -a 256 -c -
bundle="$(mktemp -d)"
tar -xzf "praxis-<version>-<target>.tar.gz" --strip-components=1 -C "$bundle"
mkdir -p "$HOME/.local/bin"
install -m 755 "$bundle/praxis" "$HOME/.local/bin/praxis"
export PATH="$HOME/.local/bin:$PATH"
praxis --help
```

运行成功后输出版本号与子命令列表。源码编译与交叉打包步骤见 [开发指南](docs/development.md)。

## 快速开始

> 警告：在运行模型生成的 Bash 与 Python 代码时，Praxis 直接以当前用户权限在工作区中执行命令，不提供容器或系统沙箱，误操作或不可信输入可能损坏本地文件或读取进程环境中的敏感数据。仅在信任的项目和模型网关下运行 Praxis，并在全局 `[execution]` 中配置 `env_exclude` 过滤需要隔离的环境变量。

1. 配置模型认证（二选一）

   登录订阅或内置账户时，运行以下命令完成 OAuth 授权或录入 API key，凭据保存在 `$HOME/.config/praxis/auth.json`（Unix 权限 `0600`）。支持 OAuth 的账户包括 `openai-codex`、`github-copilot`、`kimi-coding`、`zcode`、`minimax-code` 与 `minimax-code-global`。未显式设置默认模型与 `base_url` 时，Praxis 按内置顺序选用首个已登录账户的默认模型。

   ```bash
   praxis auth login openai-codex
   ```

   接入直连网关时，在 `$HOME/.config/praxis/config.toml` 配置默认模型、OpenAI Responses API `/v1` 根路径与密钥环境变量，并导出对应环境变量；无鉴权本地网关将 `api_key_env` 设为空字符串 `""`。

   ```toml
   [model]
   name = "gpt-5.4"
   base_url = "https://gateway.example/v1"
   api_key_env = "PRAXIS_API_KEY"
   ```

   ```bash
   export PRAXIS_API_KEY="<your_api_key>"
   ```

2. 核对生效配置

   ```bash
   praxis config show --sources
   ```

   该命令不会输出密钥内容。输出片段如下（省略其余模型目录与默认执行配置行），行尾括号标注配置来源：

   ```text
   workspace = /path/to/repo (default)
   config = /home/user/.config/praxis/config.toml (default)
   state_dir = /home/user/.local/state/praxis (default)
   project.trust = unset (trust state)
   project.enabled = false (trust state)
   model.effort = default (default)
   model.name = gpt-5.4 (/home/user/.config/praxis/config.toml)
   model.base_url = https://gateway.example/v1 (/home/user/.config/praxis/config.toml)
   ```

3. 发起第一轮对话

   进入项目目录后直接运行 `praxis` 打开 TUI，或运行单轮命令：

   ```bash
   praxis exec "说明这个仓库的入口与主要模块"
   ```

   在交互终端首次访问尚未授权的项目时，Praxis 会询问是否信任该项目。执行完成后，`stderr` 输出 `session <id>`、`turn <turn_id>` 与程序首行进度，`stdout` 输出回答文本。

## 常见用法

```bash
praxis                                         # 打开当前工作区 TUI
praxis --remote devbox --workspace /srv/repo   # 经 SSH 接入远端 Daemon
praxis auth login minimax-code                 # 完成 MiniMax Code (China) OAuth 登录
praxis auth status                             # 查看各 provider 账户的登录状态
praxis models --refresh                        # 刷新远端模型目录缓存
praxis models                                  # 列出可用模型、协议与单价
praxis exec --session <id> "继续修复测试"      # 在指定会话继续运行
praxis sessions --all                          # 列出全部项目会话及子会话
praxis session <id> revert                     # 确认后撤销最近一轮文件改动
praxis groups                                  # 查看当前会话组
```

在 TUI 内可输入 `/login` 选择账户，按 `Ctrl+E` 循环切换编辑框高度（自适应、半屏、全屏），按 `Ctrl+O` 查看当前运行中执行的详情，按 `Ctrl+T` 浏览完整记录，按 `Ctrl+G` 打开多会话看板，按 `Alt+1..9` 切换标签页。完整命令与快捷键见 [CLI 与 TUI 手册](docs/cli-and-tui.md)。

## 配置优先级

同名配置的生效优先级从高到低依次为：命令行选项（如 `--workspace`、`--config`、`--state-dir`、`--model`、`--effort`、`--base-url`）、环境变量（`PRAXIS_*`）、用户配置文件（`models.json` 与 `config.toml`）、状态目录的 `catalog.cache` 缓存，以及内置目录与默认值。传入 `--remote` 或 `PRAXIS_REMOTE` 时，客户端转而使用远端主机上的配置与状态目录。

## 文档导航

- [设计哲学](docs/design/SPEC.md)：Praxis 的理念与取舍标准，以及 Core、CLI、TUI、Daemon、RPC、ACP、Python 库、Agents、Orchestration、Bridge 各篇规范的分工。
- [CLI 与 TUI 手册](docs/cli-and-tui.md)：Daemon 与 `--remote` 机制、完整子命令、文件撤销、TUI 多标签页、看板与快捷键。
- [配置参考](docs/configuration.md)：优先级规则、`auth.json`、内置账户列表、目录同步缓存、`config.toml`、`models.json` 与 `.praxis/project.toml`。
- [工作区与扩展](docs/workspace.md)：项目信任、`AGENTS.md` 与记忆整理、自定义技能、MCP 服务与 `praxis acp`。
- [开发指南](docs/development.md)：编译环境、CI 检查、基准测试、代码模块、`praxis host` / 内嵌 Python `praxis` 库与交叉打包。

## 许可证

Praxis 采用 [MIT License](LICENSE)。
