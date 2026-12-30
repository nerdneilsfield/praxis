<p align="center">
  <img src="docs/assets/praxis-banner.jpg" alt="Praxis — More intelligence, less harness." width="100%" />
</p>

# Praxis

> **More intelligence, less harness.**<br>
> **More work accomplished, less attention required.**

Praxis 让你从终端、浏览器或桌面端操作同一个编程智能体。在项目目录里打开 Chat，交给它一项任务，随后可以到手机上看进度、回复审批，或回到电脑审查文件改动。Daemon 在项目所在的主机上执行任务。关闭客户端后，已受理的后台回合可以继续运行。

[安装](#安装) · [首次运行](#快速开始) · [工作台图解](docs/workbench.md) · [如何提问与追问](docs/asking.md) · [升级核对清单](docs/upgrade.md) · [完整文档](docs/README.md) · [安全与排障](docs/security-and-troubleshooting.md)

![示例项目 atlas 的桌面宽屏工作台，左侧选择项目和会话，中间审查搜索改动，底部输入框可调整权限](docs/assets/workbench-desktop.png)

*截图使用示例数据。当前入口见[工作台手册](docs/workbench.md)。*

## 从哪里开始

| 想做的事 | 入口 |
| --- | --- |
| 在一个仓库里查代码、改文件、运行测试 | [Chat 与工作区](docs/workbench.md) · [终端命令](docs/cli-and-tui.md) |
| 用一个助手跟进多个任务或主机 | [创建 Bot、授权、派发与接手](docs/bots.md) |
| 从手机访问或同时连接多台主机 | [直连与 Relay 配对](docs/relay.md) |
| 选择模型、接入外部 Agent，或使用自己的网关 | [模型与配置](docs/configuration.md) · [ACP 与扩展](docs/workspace.md) |
| 理解常驻 Bash、Python、工具调用和子会话 | [执行核心](docs/design/core.md) · [Python SDK](docs/design/python.md) · [设计哲学](docs/design/SPEC.md) |

完整版提供 Linux（x86_64、aarch64）和 macOS（Apple Silicon）安装包。Windows 可用瘦客户端或 Desktop 连接远端主机。Praxis 使用稳定版 Rust 构建，采用 [MIT License](LICENSE)。

## 怎么问，下一句问什么

需求还没想清楚时，在 Web 或 Desktop 点 **BTW → Grill Me**，或输入 `/btw grill`。下面是一个开场例子。

> 我想从聊天左栏直接打开常用 Bot，回来时草稿不能丢。先查现有行为，只问会改变方案的问题。给出推荐、理由和备选。

选好后点「生成提示词」，核对内容再交给当前 Chat、队列或新草稿。任务完成后，试着追问「假设这几项测试全都通过，我在实际使用时仍可能在哪一步失败？」

[阅读提问手册，按场景选用 28 条问法和追问](docs/asking.md) · [了解模型、只读范围和多话题](docs/workbench.md#旁路讨论)

## 生态集成

离开电脑后，会话仍由 Daemon 持有：编辑器可通过 `praxis acp`（暴露模型、模式、推理强度与权限配置项）接入同一会话，[Paseo](https://paseo.sh) 经 [paseo-praxis](https://github.com/nerdneilsfield/paseo-praxis) 复用同一 ACP 通道；飞书与 Telegram 通过独立 Bridge 进程 [praxis-feishu](https://github.com/nerdneilsfield/praxis-feishu) 与 `praxis-telegram` 接入受信任项目；[magpie-praxis](https://github.com/nerdneilsfield/magpie-praxis) 可将 magpie 的模型、指令、MCP 与技能写入 Praxis 全局配置。

## 安装

本机运行需要 `PATH` 中具备 `git`、`ripgrep`（`rg`）与 Bash（默认 `/bin/bash`）；使用 Python 工具时还需要 `python3`。发布的 Linux 归档基于 musl 静态链接并内置 SQLite 与 rustls，macOS 二进制仅链接系统库。

### Homebrew（macOS / Linux）与 Scoop（Windows）

安装完整版 CLI、TUI、Daemon 与嵌入式 Web 工作台：

```bash
brew tap nerdneilsfield/apps
brew install --cask nerdneilsfield/apps/praxis
```

仅经 SSH 连接远端 Daemon（支持在本机启动 Web UI 连接远端主机，仅依赖 `ssh`）时，安装瘦客户端 `praxis-remote`：

```bash
# macOS / Linux
brew install --cask nerdneilsfield/apps/praxis-remote
```

```powershell
# Windows (Scoop)
scoop bucket add nerdneilsfield https://github.com/nerdneilsfield/homebrew-apps
scoop install nerdneilsfield/praxis-remote
```

安装独立桌面客户端 **Praxis Desktop**（支持本机、SSH、直连 URL 与 Relay/Hosted 多主机连接；macOS/Linux 内置完整本机 Daemon，Windows 内置 `praxis-remote`）：

```bash
# macOS
brew install --cask nerdneilsfield/apps/praxis-desktop
```

```powershell
# Windows (Scoop)
scoop install nerdneilsfield/praxis-desktop
```

升级可使用 `brew upgrade --cask praxis`（或 `praxis-remote` / `praxis-desktop`）与 `scoop update praxis-remote`（或 `praxis-desktop`）。

### 从 GitHub Releases 手动安装

从 [GitHub Releases](https://github.com/nerdneilsfield/praxis/releases) 下载对应平台的归档与 `SHA256SUMS`。将 `<version>` 替换为下载文件名中的版本号，将 `<target>` 替换为 `linux-x86_64`、`linux-aarch64` 或 `macos-aarch64`。以下为 macOS 校验与安装示例（Linux 下将 `shasum -a 256 -c -` 改为 `sha256sum -c -`）：

```bash
grep "praxis-<version>-<target>.tar.gz" SHA256SUMS | shasum -a 256 -c -
bundle="$(mktemp -d)"
tar -xzf "praxis-<version>-<target>.tar.gz" --strip-components=1 -C "$bundle"
mkdir -p "$HOME/.local/bin"
install -m 755 "$bundle/praxis" "$HOME/.local/bin/praxis"
export PATH="$HOME/.local/bin:$PATH"
praxis --help
praxis --version
```

`praxis --help` 输出命令行用法与子命令列表，`praxis --version`（或 `-V`）输出当前版本号。源码构建与交叉打包见[开发指南](docs/development.md)。

## 快速开始

> **Caution:** 新安装的普通 Chat、工作区 Bot 与全局 Bot 默认使用 `auto` 权限预设：网络、Unix socket 与 GPU 默认开启，模型请求在沙箱外执行命令时会自动放行，该命令可以读写当前系统账户有权访问的文件。如需在越出工作区前逐条确认，请将权限切换为 `low`（`/permissions low` 或 `--permissions low`）；需要只读分析时使用 `read-only`。已有配置中的 `[sandbox]` 设置保持不变。详见[执行权限与安全模型](docs/security-and-troubleshooting.md)。

### 1. 配置模型认证或本机推理平台

使用内置 OAuth 订阅或 API key 账户时，运行登录命令将凭据写入 `$HOME/.config/praxis/auth.json`（Unix 权限 `0600`）：

```bash
praxis auth login openai-codex
```

Praxis 支持 `openai-codex`、`github-copilot`、`kimi-coding`、`zcode`、`minimax-code`、`minimax-code-global` 等 OAuth 账户，OpenAI、Anthropic、Google、DeepSeek、OpenRouter 等 API key 账户，以及自定义兼容网关（`praxis auth login --custom`）。传入 `--account <NAME>` 可为同一 provider 保存多个命名账户。若本机已启动 Ollama、LM Studio、llama.cpp、oMLX、Splash、vLLM 或 SGLang，Praxis 会自动探测并免 API key 直连，且自动绕过系统代理。完整列表见[配置参考](docs/configuration.md#账户认证与内置订阅)。

也可直接在 `$HOME/.config/praxis/config.toml` 配置兼容 OpenAI Responses API 的直连端点（无鉴权本地网关将 `api_key_env` 设为 `""`）：

```toml
[model]
name = "gpt-5.4"
base_url = "https://gateway.example/v1"
api_key_env = "PRAXIS_API_KEY"
```

```bash
export PRAXIS_API_KEY="<your_api_key>"
```

### 2. 核对生效配置

```bash
praxis config show --sources
```

该命令不输出密钥内容，行尾括号标注每项配置的生效来源。预期可见工作区路径、配置文件路径、状态目录、项目信任状态与已解析的模型信息。

### 3. 完成第一次任务

进入项目目录后，选一个入口。首次运行会调用你配置的模型，可能产生费用。想先了解代码时，可以使用下面的只读命令。

- 打开交互式 TUI：`praxis`
- 在终端回滚区发起快速对话：`praxis chat "说明这个仓库的入口与主要模块"`
- 在浏览器打开嵌入式工作台：`praxis web --open`
- 执行单轮非交互命令并将最终回答写到标准输出：

```bash
praxis exec --permissions read-only "说明这个仓库的入口与主要模块"
```

在交互终端首次访问尚未信任的项目时，Praxis 会询问是否信任该项目。信任后才会加载工作区内的 `AGENTS.md`、`AGENTS.local.md`、项目记忆、`.agents/skills/`、`.praxis/hooks/` 与 `.praxis/mcp.json`。`praxis exec` 完成后，`stderr` 输出 `session <id>`、`turn <turn_id>` 与执行进度，`stdout` 输出最终回答。

## 常见用法

以下命令按需选择。`init` 会写入配置，`revert` 会还原文件。需要跨设备登录时，请先看[配对与撤销](docs/relay.md)。

```bash
praxis init --global                             # 生成全局默认配置并探测本机外部 ACP Agent
praxis init                                      # 生成当前项目的 .praxis/project.toml 与 AGENTS.md
praxis grill "重构发布打包流程"                  # 先调研代码再逐轮结构化提问确认方案
praxis bots                                      # 打开或创建工作区 Bot / 全局 Bot
praxis --remote devbox --workspace /srv/repo     # 经 SSH 接入远端主机上的 Daemon
praxis web --open                                # 在本机浏览器打开工作台
praxis-remote --remote devbox web --open         # 在本机启动 Web UI 连接远端 Daemon
praxis relay status                              # 查看已注册站点和连接器状态
praxis agent list                                # 查看可用外部 ACP Agent profile
praxis external list codex                       # 列出可读取、导入或续接的外部 Codex 会话
praxis models --refresh                          # 刷新模型目录、本地平台与价格元数据
praxis exec --permissions read-only "审阅改动"   # 以只读权限新建会话执行单轮任务
praxis sessions --all                            # 列出全部项目会话及子会话
praxis session "$SESSION_ID" revert              # 先将 SESSION_ID 设为目标会话 ID，核对差异后再确认
praxis doctor                                    # 检查工作区、配置、信任、Daemon 与外部工具
```

在 TUI 或 Web 中可直接通过输入框切换权限预设（`/permissions` 或输入框权限按钮），使用 `/plan` 进入只读规划，使用 `/goal`、`/auto`、`/overnight` 与 `/schedule` 推进长任务，使用 `/memory`、`/ports`、`/forum`、`/handoff`、`/btw`、`/compact` 管理记忆、端口转发、跨会话论坛、交接与上下文。

在 Web 和 Desktop 中输入 `/toolbox` 打开[工具箱与收藏](docs/workbench.md#工具箱与收藏)，保存常用端口、脚本和模型组合。`/config` 可以设置聊天和生图默认模型，`/fingerprint` 可对原生模型或临时 ACP 会话采样。开始采样可能产生费用，结果仅供参考。

长任务可以用 `/overnight time=8h interval=10m 优化搜索性能`。两次自动回合从开始时间算至少间隔 10 分钟，当前回合超时未结束时不会积压续跑请求。

## 配置优先级

同名配置的生效优先级从高到低依次为：命令行选项（如 `--workspace`、`--config`、`--state-dir`、`--model`、`--effort`、`--base-url`、`--permissions`）→ 环境变量（`PRAXIS_*`）→ 配置文件（`models.json` 与 `config.toml`）→ 状态目录缓存（`catalog.cache`）→ 内置模型目录 → 模型元数据缓存（`model-metadata.json`）→ 默认值。传入 `--remote` 或 `PRAXIS_REMOTE` 时，客户端在远端主机上按同一顺序解析配置。详见[配置参考](docs/configuration.md)。

## 文档导航

完整索引、按角色查阅路径以及历史文档说明见 **[文档目录](docs/README.md)**。

| 文档 | 内容 |
| --- | --- |
| [文档目录](docs/README.md) | 全部现行文档、设计规范与历史档案的统一导航 |
| [工作台、Web、移动端与桌面端](docs/workbench.md) | Chat 与输入框生命周期、权限切换、排队与收件箱、上下文与计费、子代理、Praxis Desktop 多主机与窗口并排 |
| [Bots 使用指南](docs/bots.md) | 工作区 Bot 与全局 Bot、Chat 交给 Bot、定时任务、跨主机投递与接手、渠道访问 |
| [配对、Relay 与多主机部署](docs/relay.md) | Owner 配对与设备撤销、浏览器书签、Hosted Web、Docker Compose 与二进制部署、反向代理 |
| [CLI 与 TUI 手册](docs/cli-and-tui.md) | 全部命令行子命令、退出码、文件撤销、TUI 全屏/inline 交互、快捷键与斜杠命令 |
| [配置参考](docs/configuration.md) | 文件位置与优先级、OAuth/API key/本地模型、故障切换与配额停靠、`config.toml`、`models.json`、钩子与超时 |
| [工作区、扩展与 ACP](docs/workspace.md) | 项目信任、`AGENTS.md` 与 Route A 持久记忆、内置与自定义技能、MCP 服务、目标阻塞、ACP 服务端与客户端 |
| [安全模型与故障排查](docs/security-and-troubleshooting.md) | Owner / Bridge / 沙箱 / Bot 委派安全边界，以及按症状定位的故障排查步骤 |
| [开发指南](docs/development.md) | Cargo workspace 19 个库的分工、Web/Desktop 前端开发、测试与 CI 检查、macOS/Linux 构建脚本、交叉打包 |
| [设计哲学与现行规范](docs/design/SPEC.md) | 设计哲学及 Core、CLI、TUI、Daemon、RPC、Web、ACP、Python、Agents、Orchestration、Bridge 各篇规范 |

## 许可证

Praxis 采用 [MIT License](LICENSE)。
