# Praxis

Praxis 是一个 Rust 编写的终端代码代理，提供交互式 TUI、单轮 CLI、常驻 Daemon、编辑器 ACP 服务与嵌入式 `praxis` Python 库。Praxis 支持 Linux 与 macOS 的 `x86_64`、`aarch64` 架构，采用 [MIT License](LICENSE)。

## 核心能力

- **跨终端后台会话**：所有会话状态和回滚快照写入 SQLite WAL，运行中的回合由 Daemon 持有，断开终端或经 SSH 连接 `--remote` 后可继续查看进度、取消或中途发送 `steer` / `redirect`。
- **多会话编排**：TUI 支持多标签页与全屏看板；模型在会话内的 Bash 解释器通过 `praxis host`、在 Python 解释器通过预导入的 `praxis` 库派生子会话、组建协作组或发起跨会话提问。
- **可控工作区变更**：所有文件读写和命令执行在工作区本地直接生效；`refine` 与 `distill` 在写盘前输出完整 diff，`revert` 输出受影响路径预览，均在终端或远程批准后修改文件。
- **多种接入入口**：支持交互式 TUI、`praxis exec` 脚本模式、`praxis acp` 编辑器协议，以及由 Daemon 托管启动的外部渠道 Bridge（如飞书）。

## 安装

运行时需要在 `PATH` 中提供 `git`、`ripgrep`（`rg`）与 Bash（默认 `/bin/bash`，可在配置中修改）；使用 Python 工具时还需要 `python3`。发布的 Linux 归档基于 musl 静态链接，已编入 SQLite 与 rustls；macOS 二进制仅链接系统库。

从 [GitHub Releases](https://github.com/nerdneilsfield/praxis/releases) 下载对应平台的 `praxis-<version>-<target>.tar.gz` 与 `SHA256SUMS`。其中 `<version>` 为发布版本号（例如 `0.1.0`），`<target>` 取 `linux-x86_64`、`linux-aarch64`、`macos-x86_64` 或 `macos-aarch64`。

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

> **Warning:** Praxis 直接以当前用户权限在工作区中执行 Bash 与 Python 代码，不提供容器或系统沙箱。仅在信任的项目和模型网关中使用，并在全局 `[execution]` 中配置 `env_exclude` 过滤需要隔离的环境变量。

1. **配置模型认证（二选一）**

   - **登录订阅或内置账户**：运行以下命令完成 OAuth 授权或录入 API key，凭据写入 `$HOME/.config/praxis/auth.json`（Unix 权限 `0600`）。支持 OAuth 的账户为 `openai-codex`、`github-copilot`、`kimi-coding`、`zcode`、`minimax-code` 与 `minimax-code-global`。未显式设置默认模型与 `base_url` 时，Praxis 按内置顺序选用首个已登录账户的默认模型。

     ```bash
     praxis auth login openai-codex
     ```

   - **接入直连网关**：在 `$HOME/.config/praxis/config.toml` 配置默认模型、OpenAI Responses API `/v1` 根路径与密钥环境变量；无鉴权本地网关将 `api_key_env` 设为空字符串 `""`。

     ```toml
     [model]
     name = "gpt-5.4"
     base_url = "https://gateway.example/v1"
     api_key_env = "PRAXIS_API_KEY"
     ```

     ```bash
     export PRAXIS_API_KEY="<your_api_key>"
     ```

2. **核对生效配置**

   ```bash
   praxis config show --sources
   ```

   该命令不会输出密钥内容。输出类似如下，行尾括号标注配置来源：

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

3. **发起第一轮对话**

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
praxis auth status                             # 查看全部内置账户的登录状态
praxis models --refresh                        # 刷新远端模型目录缓存
praxis models                                  # 列出可用模型、协议与单价
praxis exec --session <id> "继续修复测试"      # 在指定会话继续运行
praxis sessions --all                          # 列出全部工作区会话及子会话
praxis session <id> revert                     # 确认后撤销最近一轮文件改动
praxis groups                                  # 查看当前会话组
```

在 TUI 内可输入 `/login` 选择账户，按 `Ctrl+E` 循环切换编辑框高度（自适应、半屏、全屏），按 `Ctrl+O` 查看当前运行中执行的详情，按 `Ctrl+T` 浏览完整记录，按 `Ctrl+G` 打开多会话看板，按 `Alt+1..9` 切换标签页。完整命令与快捷键见 [CLI 与 TUI 手册](docs/cli-and-tui.md)。

## 配置优先级

同名配置的生效优先级从高到低依次为：命令行选项（如 `--workspace`、`--config`、`--state-dir`、`--model`、`--effort`、`--base-url`）、环境变量（`PRAXIS_*`）、用户配置文件（`models.json` 与 `config.toml`）、状态目录的 `catalog.cache` 缓存，以及内置目录与默认值。传入 `--remote` 或 `PRAXIS_REMOTE` 时，客户端转而使用远端主机上的配置与状态目录。

## 文档导航

- [CLI 与 TUI 手册](docs/cli-and-tui.md)：Daemon 与 `--remote` 机制、完整子命令、文件撤销、TUI 多标签页、看板与快捷键。
- [配置参考](docs/configuration.md)：优先级规则、`auth.json`、内置账户列表、目录同步缓存、`config.toml`、`models.json` 与 `.praxis/project.toml`。
- [工作区与扩展](docs/workspace.md)：项目信任、`AGENTS.md` 与记忆整理、自定义技能、MCP 服务与 `praxis acp`。
- [开发指南](docs/development.md)：编译环境、CI 检查、基准测试、代码模块、`praxis host` / 内嵌 Python `praxis` 库与交叉打包。
- [设计文档索引](docs/design/SPEC.md)：设计哲学与 Core、CLI、TUI、Daemon、RPC、ACP、Python 库、Agents、Orchestration、Bridge 规范。

## 许可证

Praxis 采用 [MIT License](LICENSE)。
