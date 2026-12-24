<p align="center">
  <img src="docs/assets/praxis-banner.jpg" alt="Praxis — More intelligence, less harness." width="100%" />
</p>

# Praxis

> **More intelligence, less harness.**<br>
> **More work accomplished, less attention required.**

Praxis 是一个面向编程智能体的通用运行环境。它让模型能把想法写成程序，直接作用于真实环境，再根据结果改变做法。模型越强，同一套运行环境就应该让它完成越多有用的工作。

我们追求的是用户认可的成果，以及为取得这些成果付出的计算、注意力和重复劳动。用户决定想完成什么，并且可以随时改变目标；模型决定如何行动，可以现场写程序、推翻自己的计划；运行时提供能力与反馈；界面让人随时接手，也可以放手几小时后再回来。这些取舍的完整论述见[设计哲学](docs/design/SPEC.md)。

Praxis 用 Rust 编写，支持 Linux 与 macOS 的 `x86_64`、`aarch64` 架构，采用 [MIT License](LICENSE)。交互式 TUI、终端内快速对话 `praxis chat`、单轮命令 `praxis exec`、常驻 Daemon、嵌入式 Web 工作台（`praxis web`）、Electron 桌面端（Praxis Desktop）、编辑器 ACP 服务与内嵌 `praxis` Python 库共用同一套会话历史和执行核心，可在本地多标签页、分屏工作区、看板以及经 SSH `--remote` 连接的远端终端之间接续同一项工作。

模型拿到的系统提示很短，只说明两个常驻解释器（Bash 与 Python），并建议优先使用 code mode：用一段异步 Python 程序完成整个多步任务，并发、循环和后处理都写在程序里，只打印下一步决策需要的内容。`praxis` 库的各项能力不放在提示里，而是写成随二进制发布的内置技能（`praxis-python`、`praxis-agents`、`praxis-host`、`praxis-interpreters`、`praxis-charts`、`praxis-handoff`、`web-search`、`praxis-workflow`、`praxis-acp`、`praxis-forum`），模型按需读取；同名的全局或项目技能会覆盖内置技能。

用户可以在同一个会话里按任务需要调整协作方式：通过 `praxis grill` 或 `/grill` 让模型先调研代码再发起结构化提问澄清方案，通过 `/plan` 进入只读的 `plan` 模式拟定分阶段的 Todo 步骤并等待批准后再切换到 `build` 模式执行，也可以在设置目标与检查命令后开启自主模式 `/auto`（模型看得到时间预算的截止时间，等待 CI、部署等外部进度时用 `praxis.sleep` 休息而不消耗 Token，有新消息立即醒来；`openai-codex` 还可用 `persistent` 推理强度）或由 `praxis schedule` 按日程唤醒会话。模型执行的命令、钩子和后台进程运行在 `[sandbox]` 隔离环境中；用 `read-only`、`default`、`auto`、`full-access` 四个权限预设（`/permissions` 或 `--permissions`）可以按会话调整隔离与审批方式；模型自身跨会话调用不能改动它们，具备 `control` 权限的远程渠道可通过 `control/apply` 调整。需要越出隔离时，模型通过 `escalate` 向用户申请单次放行。会话还可以借助内置 `web.fetch`、`web.scrape`、`web.map`、经 CRW/Firecrawl MCP 透传的 `web.crawl` 与统一 `web.search`（默认请求头 `User-Agent` 可通过 `[web].user_agent` 覆盖）、Route A Markdown 持久记忆（`praxis memory` / `/memory` / `/digest` / `praxis.memory`）、内置端口转发与反向代理（`praxis ports` / `/ports` / `praxis.ports` / `/api/ports/{id}/`）、历史查询、跨会话全局论坛（`praxis forum` / `praxis.forum` / Web `论坛` 页签）与子会话编排完成调研和修改，回答里的 vega-lite 与 mermaid `pie` / `xychart` 代码块会在 TUI 中画成图表；Web 与桌面端还提供图片/Mermaid/代码全屏缩放灯箱、HTML/SVG 沙箱实时预览、大文件分片断点续传与流式下载、划词评论、Needs-You 注意力收件箱、Prompt Apps、执行 Trace 与缓存成本瀑布流、每轮 Checkpoint Diff/回退、双模型 Arena 并排对比、微应用固定、一键引用核验、Advisor/Committee 评审、Handoff 发起、子代理轨道、分屏工作区、Distill 技能向导与 IM/飞书一键推送。

离开电脑之后，会话仍由 Daemon 持有：编辑器通过 `praxis acp`（模型、模式与推理强度作为会话配置项暴露给编辑器）接入同一个会话，[Paseo](https://paseo.sh) 经 [paseo-praxis](https://github.com/nerdneilsfield/paseo-praxis) 插件走同一条 ACP 通道；飞书与 Telegram 分别通过独立的 Bridge 进程 [praxis-feishu](https://github.com/nerdneilsfield/praxis-feishu) 与 `praxis-telegram`（随 `praxis-feishu` 仓库同源分发）接入，只能操作本机已信任的项目；[magpie-praxis](https://github.com/nerdneilsfield/magpie-praxis) 则把 magpie 的模型、指令、MCP 服务与技能写进 Praxis 的全局配置。

运行 `praxis bots`，或在 Web、Desktop 打开 **[Bots](docs/bots.md)**。工作区 Bot 在当前目录处理文件、协调本工作区的 Chat。全局 Bot 可跨项目查阅同一台 Daemon 上的 Chat、分派任务并汇总回报。飞书和 Telegram 经主机授权后也可用 `/bots` 继续对话。

## 安装

运行时需要在 `PATH` 中提供 `git`、`ripgrep`（`rg`）与 Bash（默认 `/bin/bash`，可在配置中修改）；使用 Python 工具时还需要 `python3`。发布的 Linux 归档基于 musl 静态链接，已编入 SQLite 与 rustls；macOS 二进制仅链接系统库。

macOS 与 Linux 推荐用 Homebrew 安装。先添加 tap，再安装：

```bash
brew tap nerdneilsfield/apps
brew install --cask nerdneilsfield/apps/praxis
```

如果只需要从本机经 SSH 连接远端 Daemon（不需要本机执行核心与 Daemon，支持 Windows、macOS 与 Linux，也支持 `praxis-remote --remote <host> web` 在本地启动 Web UI 连接远端 Daemon），可安装瘦客户端 `praxis-remote`（仅需系统 `PATH` 中有 `ssh`）：

```bash
# macOS / Linux (Homebrew)
brew install --cask nerdneilsfield/apps/praxis-remote
```

```powershell
# Windows (Scoop)
scoop bucket add nerdneilsfield https://github.com/nerdneilsfield/homebrew-apps
scoop install nerdneilsfield/praxis-remote
```

如需独立桌面客户端 **Praxis Desktop**（内置连接配置与多主机切换；macOS/Linux 自带完整本机 Daemon 与核心，Windows 内置 `praxis-remote` 经 SSH 接远端）：

```bash
# macOS (Homebrew)
brew install --cask nerdneilsfield/apps/praxis-desktop
```

```powershell
# Windows (Scoop)
scoop install nerdneilsfield/praxis-desktop
```

每次发布新版本后，release 工作流会自动更新 tap 里的 cask 与 Scoop 清单，用 `brew upgrade --cask praxis`（或 `praxis-remote` / `praxis-desktop`）、`scoop update praxis-remote`（或 `praxis-desktop`）即可升级，用 `brew uninstall --cask praxis` 卸载。

不用 Homebrew / Scoop 时，从 [GitHub Releases](https://github.com/nerdneilsfield/praxis/releases) 下载对应平台的 `praxis-<version>-<target>.tar.gz`、`praxis-remote-<version>-<target>.tar.gz`（Windows 为 `praxis-remote-<version>-windows-x86_64.zip`）、桌面安装包（`.dmg` / `.AppImage` / `.deb` / `.exe`）与 `SHA256SUMS`。其中 `<version>` 为发布版本号（例如 `0.7.1`），`<target>` 取 `linux-x86_64`、`linux-aarch64`、`macos-x86_64` 或 `macos-aarch64`。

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

> 警告：模型生成的命令与钩子默认在 `[sandbox]`（`workspace-write`、`approval = "never"`，即 `auto` 权限预设）限制下运行，Linux 使用 Landlock 与 seccomp，macOS 使用 Seatbelt，只允许写入工作区、`/tmp`、`$TMPDIR` 及显式配置的 `writable_roots`，禁止联网与新建 Unix socket。但读权限仍覆盖当前操作系统用户可读的文件，且 `full-access` 预设（或 `[sandbox].mode = "off"`）、批准 `escalate` 越权请求，以及受信任项目 `.praxis/mcp.json` 中的本地 `stdio` MCP 启动命令都不经过此限制。只在信任的项目中执行 `praxis trust allow`，并在全局 `[execution].env_exclude` 中过滤需要隔离的环境变量。

1. 配置模型认证（或直接接入本地模型平台）

   登录订阅或内置账户时，运行以下命令完成 OAuth 授权或录入 API key，凭据保存在 `$HOME/.config/praxis/auth.json`（Unix 权限 `0600`）。支持 OAuth 的账户包括 `openai-codex`、`github-copilot`、`kimi-coding`、`zcode`、`minimax-code` 与 `minimax-code-global`；Praxis 在远程机器上时，把浏览器地址栏里的最终回调 URL 粘贴回终端即可完成 `openai-codex` 登录。API key 账户覆盖 OpenRouter、Vercel AI Gateway、OpenCode Zen 等路由商，DeepSeek、Moonshot、Google Gemini、xAI、Mistral、智谱、阿里百炼、小米 MiMo 等直连 API，阿里云百炼、火山方舟、曙光 SCNet 等 Coding Plan，以及 Groq、Together、Fireworks、DeepInfra、Cerebras、SiliconFlow 等推理平台；同时支持 **Ollama、LM Studio、llama.cpp、oMLX、Splash、vLLM、SGLang** 等本机回环推理平台自动发现与免 API Key 直连（自动绕过系统 HTTP 代理），完整列表见[配置参考](docs/configuration.md#api-key-账户与内置订阅)。传入 `--account <名称>` 可为同一 provider 保存多个账户并用 `praxis auth use` 切换，接入兼容网关可直接运行 `praxis auth login --custom`；未显式设置默认模型与 `base_url` 时，Praxis 按内置顺序选用首个已登录启用账户的默认模型。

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

   进入项目目录后直接运行 `praxis` 打开 TUI，运行 `praxis chat` 在终端回滚区开启快速对话，运行 `praxis grill "<主题>"` 让模型先调研再逐轮提问确认方案细节，或运行单轮脚本命令：

   ```bash
   praxis exec "说明这个仓库的入口与主要模块"
   ```

   在交互终端首次访问尚未授权的项目时，Praxis 会询问是否信任该项目；信任后加载全局 `~/.agents/AGENTS.md`、配置目录指令与记忆，以及受信任项目的 `AGENTS.md`、`AGENTS.local.md`、记忆、`.agents/skills/`、`.praxis/hooks/` 与 `.praxis/mcp.json`。技能目录中内置技能排在最前，目录超过上下文窗口的 2% 时其余技能缩略为名称清单。随时可在 TUI 里用 `/trust` 或 CLI `praxis trust allow|deny` 管理项目信任。`exec` 完成后，`stderr` 输出 `session <id>`、`turn <turn_id>` 与程序首行进度，`stdout` 输出回答文本。

## 常见用法

```bash
praxis init --global                           # 生成全局默认配置，已有文件不覆盖
praxis init                                    # 生成当前仓库的 .praxis/project.toml 与 AGENTS.md
praxis                                         # 打开当前工作区 TUI
praxis chat "解释 auth 模块的多账户切换"       # 在终端回滚区开启快速对话
praxis grill "重构发布打包流程"                # 先调研再逐轮结构化提问确认方案
praxis --remote devbox --workspace /srv/repo   # 经 SSH 接入远端 Daemon
praxis web --bind 0.0.0.0:3847 --trust-clients "192.168.14.0/24"  # 启动 Web 工作台并允许局域网免密访问
praxis-remote --remote devbox web --open       # 在本机启动 Web UI 连接远端 Daemon（支持全部 --trust-proxies / --trust-clients / PRAXIS_WEB_*）
praxis auth login --custom gateway             # 接入自定义 provider 并拉取模型列表
praxis auth login openai-codex --account work  # 为同一 provider 登录命名账户并启用
praxis models --refresh                        # 刷新远端目录缓存与自定义 provider 列表
praxis exec --session <id> "继续修复测试"      # 在指定会话继续运行
praxis exec --permissions read-only "审阅当前改动"  # 新会话以只读权限运行
praxis sessions --all                          # 列出全部项目会话及子会话（含 --archived 显示已归档）
praxis session <id> archive                    # 归档会话（unarchive 恢复）
praxis session <id> distill --global "发布检查" # 提炼可复用技能到全局 skills 目录
praxis forum list                              # 浏览全局多 Agent 论坛帖子
praxis memory list                             # 查看全局与项目 Markdown 持久记忆
praxis memory mode auto                        # 切换记忆召回模式（auto / pinned / off）
praxis ports forward 3000 --label dev-ui       # 经 Daemon 转发本机端口并在 Web 代理预览
praxis session <id> plan                       # 切换 build / plan 只读规划模式
praxis session <id> todo show                  # 查看当前会话的任务清单
praxis session <id> goal --check "cargo test" "修复全部测试"
praxis session <id> auto --turns 10 --time 30m # 在目标与检查命令下自主推进多轮
praxis schedule add --cron "0 9 * * 1-5" "检查夜间 CI 失败原因"
praxis session <id> revert                     # 确认后撤销最近一轮文件改动
praxis groups                                  # 查看当前会话组
```

工具调用 `praxis.progress("处理", current=3, total=10)` 时，TUI 在状态栏原位显示「处理 3/10」。重连后恢复当前进度，模型重试按服务端截止时间倒计时。`praxis.notify("报告已生成", level="info")` 会在会话历史中留下一条通知，不触发新回合。`praxis exec` 将这些提示写到 stderr，使用 `--json` 时输出 `progress_updated`、`model_retry` 和 `session_notice` 事件。

在 TUI 内可输入 `/login` 管理多账户或接入自定义 provider，用 `/plan`、`/todo`、`/goal`、`/auto`、`/schedule` 与 `/grill` 控制规划、目标与定时任务，用 `/memory`、`/digest`、`/ports`、`/trace`、`/verify`、`/attention`、`/advisor` 与 `/handoff --open` 管理记忆、端口转发、执行追踪、引用核验、跨标签页待处理提醒与只读顾问评审，用 `/archive`、`/unarchive` 与 `/sessions archived` 管理会话归档，用 `/distill global <目标>` 提炼全局技能，用 `/permissions` 切换权限预设，用 `/trust` 查看或变更项目信任，用 `/jobs` 查看后台程序及已运行时间，用 `/models refresh` 刷新模型列表、本地推理平台模型、上下文窗口与价格，按 `F1`（或在输入框为空时按 `?`）打开帮助，按 `Alt+E`（或 `Ctrl+X z`）切换编辑框高度，按 `Ctrl+O` 在精简（默认）、折叠、轻度展开和完全展开之间切换执行、思维链与每回合文件改动 diff 的详情，所有选择列表支持模糊搜索与 `PgUp` / `PgDn` 翻页，按 `Ctrl+V` 或 `/image <path>` 附上图片，按 `Ctrl+T` 浏览完整记录，按 `Ctrl+G` 打开多会话看板，按 `Ctrl+X` 再按 `n`/`w`/`1..9`/`h`/`l` 新建、关闭、切换标签页（`Ctrl+X e` 在外部编辑器里改草稿）。配置全局或项目 `[[hooks]]` 与 Python 钩子后，Praxis 会在执行前后与回合结束前自动运行检查；模型也可在沙盒内通过 `web.fetch` 抓取网页并在工作区内继续分析。完整命令与快捷键见 [CLI 与 TUI 手册](docs/cli-and-tui.md)。

## 配置优先级

同名配置的生效优先级从高到低依次为：命令行选项（如 `--workspace`、`--config`、`--state-dir`、`--model`、`--effort`、`--base-url`）、环境变量（`PRAXIS_*`）、用户配置文件（`models.json` 与 `config.toml`）、状态目录的 `catalog.cache` 缓存，以及内置目录、模型元数据缓存与默认值。传入 `--remote` 或 `PRAXIS_REMOTE` 时，客户端转而使用远端主机上的配置与状态目录。

## 文档导航

- [设计哲学](docs/design/SPEC.md)：Praxis 的理念与取舍标准，以及 Core、CLI、TUI、Web、Daemon、RPC、ACP、Python 库、Agents、Orchestration、Bridge 各篇规范的分工。
- [CLI 与 TUI 手册](docs/cli-and-tui.md)：Daemon 与 `--remote` 机制、完整子命令（含 `chat`、`grill`、`plan`、`todo`、`goal`、`auto`、`schedule`、`permissions`）、文件撤销、TUI 多标签页、看板、图表与快捷键。
- [配置参考](docs/configuration.md)：优先级规则、`auth.json` 多账户与自定义 provider、目录同步缓存、`config.toml`（含 `[sandbox]` 与权限预设、`[goal]`、`[decisions]`、`[[hooks]]`）、`models.json` 与 `.praxis/project.toml`。
- [工作区与扩展](docs/workspace.md)：项目信任与配置摘要、`AGENTS.md` / `AGENTS.local.md` 与记忆整理、内置与自定义技能、钩子、MCP 服务与 `praxis acp`。
- [开发指南](docs/development.md)：编译环境、`scripts/cargo-slot.sh` 与 sccache、CI 检查、基准测试、代码模块、`praxis host` / 内嵌 Python `praxis` 库与交叉打包。

## 许可证

Praxis 采用 [MIT License](LICENSE)。
