# 开发指南

## 构建环境与源码安装

Praxis 使用稳定版 Rust（edition `2024`），依赖由 Cargo 管理并锁定在 [Cargo.lock](../Cargo.lock)。开发环境需要安装以下工具：

- 稳定版 Rust 工具链（含 `rustfmt` 与 `clippy`）
- 运行与测试依赖：`git`、`ripgrep`、`bash`、`sqlite3`、`python3`

在 Ubuntu / Debian 上配置构建与运行环境：

```bash
sudo apt-get update
sudo apt-get install -y \
  build-essential curl git pkg-config unzip \
  ripgrep sqlite3
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
  | sh -s -- -y --profile minimal --default-toolchain stable \
      -c rustfmt -c clippy
. "$HOME/.cargo/env"

# 运行 stdio MCP 集成测试夹具时安装 Bun
curl -fsSL https://bun.sh/install | bash
export PATH="$HOME/.bun/bin:$PATH"
```

SQLite 由 `rusqlite` 的 `bundled` 特性静态编入二进制，无需系统 `libsqlite3`；HTTP 与 TLS 使用 `rustls`，不链接 OpenSSL。编译与本地安装：

```bash
# 构建嵌入静态资源的 Web UI（完整版与 praxis-remote 均需提前构建 web/dist/）
bun --cwd web install --frozen-lockfile && bun --cwd web run build
cargo build --release --locked
cargo install --path . --locked

# 只编译连接远端 Daemon 的瘦客户端 praxis-remote（含本地 Web UI 网关，不编入本机执行引擎、SQLite 与 Daemon）
cargo build --release --no-default-features --features web --locked
```

### Web UI 前端开发

前端源码位于 `web/`，常用脚本定义在 [`web/package.json`](../web/package.json)：

```bash
bun --cwd web run dev        # 启动 Vite 开发服务器
bun --cwd web run typecheck  # 运行 tsc -b --noEmit 类型检查
bun --cwd web run build      # 类型检查并构建 web/dist/ 静态资源
bun --cwd web run gen:types  # 从 praxis daemon schema 生成 TypeScript 类型
bun --cwd web run test       # 运行前端 Bun 测试
```

## 测试、基准与静态检查

持续集成检查命令与 [`.github/workflows/ci.yml`](../.github/workflows/ci.yml) 一致：

```bash
cargo fmt --all -- --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

`tests/` 下的集成测试会在临时目录启动子进程、连接 `127.0.0.1` 回环模拟网关，并运行 `tests/skills_mcp.rs` 与 `tests/reconnect.rs` 中的 Bun stdio MCP 测试夹具；运行全量测试需环境允许本地回环监听、子进程创建和 `bun`。在 macOS 上另设 `macos-sandbox` 任务执行 `cargo test --locked --test sandbox` 验证 Seatbelt 沙盒行为（Linux 下的 Landlock 与 seccomp 测试随默认 `cargo test` 运行）。

在内存有限的 Linux 开发机上，用 [`scripts/cargo-slot.sh`](../scripts/cargo-slot.sh) 代替直接运行 `cargo`，例如 `scripts/cargo-slot.sh test -j2 -- --test-threads=2`。脚本用文件锁保证整台机器同一时间只有一个 cargo 在运行，把它放进上限 6 GB、不使用 swap 的 systemd scope（需要 `flock` 与用户级 systemd），以 `nice -n 10` 降低优先级，并在 cargo 退出后杀掉 scope 内遗留的测试 Daemon 进程，结束时打印本次运行的内存峰值。在 macOS 上使用 [`scripts/cargo-slot-macos.sh`](../scripts/cargo-slot-macos.sh)（通过 `flock` 与 `nice -n 10` 在多个 worktree 间串行化 `cargo` 调用，并行度由 Cargo 自行决定，不适用 Linux 的 systemd scope 与 `-j2` 限制）。开发构建只保留行号调试信息以控制 `target/` 体积，并通过 `sccache`（需要已安装，端口默认 4227）在多个 worktree 之间共享编译好的依赖；设置 `RUSTC_WRAPPER=` 为空可以关闭 sccache。只编 `--lib` 跑单测前，先用 `scripts/cargo-slot.sh build -j2` 编出 `target/debug/praxis`，否则沙盒启动器找不到二进制，依赖程序副作用的用例会一直挂起。

长会话恢复与上下文预算基准测试位于 [`benches/session_resume.rs`](../benches/session_resume.rs)，通过构造 512 轮历史的 SQLite 会话测量 `Session::resume` 与 `Session::context_stats` 耗时：

```bash
cargo bench --bench session_resume
```

## 代码结构

调用路径从 [`src/lib.rs`](../src/lib.rs) 与 [`src/main.rs`](../src/main.rs) 进入，主要模块分工如下：

| 路径 | 职责 |
| --- | --- |
| `src/lib.rs` / `src/ops.rs` / `src/history_types.rs` | crate 入口与共享协议类型；默认启用的 `local` feature 控制本机执行核心、Daemon 与认证存储，关闭时只编译 `praxis-remote` 瘦客户端 |
| `src/main.rs` | `clap` CLI 参数定义、首次项目信任提示、本地 `daemon`/`auth`/`host`/`acp` 入口与 RPC 客户端分发 |
| `src/daemon.rs` / `src/daemon/queue.rs` | Daemon 进程管理、单写者会话锁、事件广播、收件箱调度与队列控制、Bridge 托管与决策超时 |
| `src/rpc/` | JSON-RPC 2.0 协议层：`types.rs`、`schema.rs`、`server.rs`、`handlers.rs`、`client.rs`、`proxy.rs`、`format.rs` |
| `src/tui/` | 基于 inline 回滚区、`ratatui` 与 `crossterm` 的多标签页与看板 TUI（`app.rs`、`state.rs`、`board.rs`、`term.rs`、`driver.rs`、`commands.rs` 等） |
| `src/web_ui/` | 内嵌 Web UI HTTP/WebSocket 网关（`mod.rs`、`assets.rs`、`auth.rs`、`media.rs`、`upstream.rs`、`ws.rs`）：鉴权配对、`/ws` RPC 中继、媒体流与静态资源托管 |
| `src/acp.rs` / `src/acp_client.rs` | 基于 `agent-client-protocol` 的 stdio ACP 服务端适配器（`praxis acp`）与 Daemon 持有的长生命周期外部 ACP 客户端 |
| `src/mcp_server.rs` | 暴露给外部 ACP 会话的 stdio MCP 协作服务端（`praxis mcp serve`） |
| `src/agent.rs` | 单会话回合循环、`TurnOp`/`ControlOp` 执行与 `--foreground` 本地子会话运行 |
| `src/exec.rs` | `praxis exec`、`attach`、`revert` 的 RPC 与前台事件格式化及退出码映射 |
| `src/config.rs` / `src/config/catalog.rs` / `src/config/metadata.rs` / `src/builtin-models.json` | 全局 `config.toml`、`models.json`、`mcp.json`、远端 `catalog.cache`、模型元数据补全（`model-metadata.json`）与自定义模型同步、目录合并及 `trust.toml` 信任读写 |
| `src/auth.rs` / `src/auth/{codex,minimax,zcode}.rs` | `auth.json` 与 `active-accounts.json` 读写、多账户切换、OAuth 授权刷新与 API key 管理 |
| `src/provider.rs` / `src/provider/{chat,cooldown,quota}.rs` | 基于 `genai` 的多协议模型调用适配器、冷却退避、用量与配额快照解析及错误处理 |
| `src/context.rs` / `src/context_budget.rs` / `src/checkpoint.rs` | `AGENTS.md`/`MEMORY.md` 入口快照、技能目录阈值裁剪、工作视图预算裁剪与压缩检查点 |
| `src/history.rs` / `src/history/{fork,recap,search,search_query}.rs` / `migrations/001.sql`..`021.sql` | SQLite WAL 持久化、迁移（至 `SCHEMA_VERSION = 23`）、事件读写、FTS5 全文检索、会话分叉与摘要、`handoffs`、崩溃恢复、锁、收件箱、组、回调、定时任务、ACP 会话字段与 `project` 列 |
| `src/portable.rs` | 会话可移植导出、导入预览与安全导入 |
| `src/pty.rs` | Daemon 持有的交互式 PTY 终端管理与回滚缓冲区 |
| `src/undo.rs` | 会话文件基线对比与还原，限制边界见 [核心设计](design/core.md) |
| `src/mode.rs` / `src/todo.rs` / `src/schedule.rs` | `build` / `plan` 模式定义与规则、Todo 规范化及 `at`/`every`/`cron` 定时调度解析与格式化 |
| `src/hooks.rs` / `src/python/hooks_runner.py` | 命令钩子与 Python 钩子的规划、进程组运行及退出码 / JSON 判定解析 |
| `src/sandbox.rs` / `src/sandbox/*.sbpl` | 隐藏子命令 `praxis sandbox`：Linux Landlock + seccomp 与 macOS Seatbelt 沙盒启动器 |
| `src/runtime.rs` / `src/host.rs` / `src/python/praxis/__init__.py` | 持久化 Bash/Python 解释器、`PRAXIS_HOST`（`fd:99`）与 `SCM_RIGHTS` 回连服务及内嵌 `praxis` Python 库 |
| `src/web.rs` / `src/web_search.rs` | 网页抓取与本地解析（`web.fetch` / `scrape` / `map`）及统一 `web.search` 能力路由与结果归一 |
| `src/logging.rs` / `src/cli_style.rs` / `src/images.rs` | 结构化日志与轮转检索、终端 ANSI 着色门控、消息图片缩放与 `blobs/` 内容哈希去重 |
| `src/cancel.rs` / `src/process.rs` / `src/worktree.rs` | 进程组取消、后台进程生命周期管理与子会话 Git worktree 操作 |
| `src/refine.rs` / `src/skills.rs` / `src/mcp.rs` / `src/diagnostics.rs` / `src/inspect.rs` / `src/inspect/diff.rs` | 记忆整理/提炼、技能发现、基于 `rmcp` 的 MCP 客户端、`doctor` 检查与工作区 Git diff 检视 |
| `benches/session_resume.rs` | 512 轮历史 `resume` 与 `context_stats` Criterion 微基准 |

### 协议与运行时扩展入口

| 扩展接口 | 使用入口 | 规范文档 |
| --- | --- | --- |
| Bash 宿主接口 | 回合内运行 `praxis host --help`，如 `praxis host history read --after 12` | [核心设计](design/core.md) |
| 内嵌 Python `praxis` 库 | Python 解释器自动将 [`src/python/praxis/__init__.py`](../src/python/praxis/__init__.py) 注入 `sys.path` 并预导入 | [Python 库设计](design/python.md) |
| Daemon JSON-RPC Schema | 运行 `praxis daemon schema` 输出全部方法、参数与通知类型的 JSON Schema | [RPC 规范](design/rpc.md) |

## 交叉编译与打包

在 Ubuntu 上交叉编译静态链接的 `linux-x86_64` 与 `linux-aarch64` 归档（`*-unknown-linux-musl`）需安装 `Zig`（[`.github/workflows/release.yml`](../.github/workflows/release.yml) 固定版本为 `0.17.1`）与 `cargo-zigbuild`（`0.25.0`），并复用 [`.cargo/config.toml`](../.cargo/config.toml) 中的 `zig-linux` 别名：

```bash
cargo install cargo-zigbuild --version 0.25.0 --locked
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
cargo zig-linux
./scripts/package-release.sh x86_64-unknown-linux-musl
./scripts/package-release.sh aarch64-unknown-linux-musl
```

在 macOS 上交叉编译并打包两个 Apple Silicon 与 Intel 架构归档：

```bash
rustup target add x86_64-apple-darwin aarch64-apple-darwin
cargo zigbuild --release --locked \
  --target x86_64-apple-darwin \
  --target aarch64-apple-darwin
./scripts/package-release.sh x86_64-apple-darwin
./scripts/package-release.sh aarch64-apple-darwin
```

[`scripts/package-release.sh`](../scripts/package-release.sh) 将 `target/<triple>/release/praxis`（省略参数时取 `target/release/praxis`）、`LICENSE` 与 `README.md` 打包为 `praxis-<version>-<os>-<arch>.tar.gz`；传入 `--remote` 时将 `--no-default-features --features web` 构建的二进制打包为 `praxis-remote-<version>-<os>-<arch>.tar.gz`（Windows 下生成含 `praxis-remote.exe` 的 `.zip`）。标签格式 `v*` 推送或工作流手动触发时，由 `.github/workflows/release.yml` 统一构建四种 Unix 架构的完整版与瘦客户端归档以及 `x86_64-pc-windows-msvc` 的 `praxis-remote` 归档并生成 `SHA256SUMS` 发布到 GitHub Releases。每个架构的完整版与瘦客户端分在并行的 job 中构建，并用 `Swatinem/rust-cache` 缓存依赖；标签运行读不到其他标签保存的缓存，只能读默认分支的缓存，所以 `master` 推送时同一套构建也会运行（只构建、不发布）来保存缓存。随后 `homebrew` 任务用 [`scripts/homebrew-cask.sh`](../scripts/homebrew-cask.sh) 与 [`scripts/scoop-manifest.sh`](../scripts/scoop-manifest.sh) 按 `SHA256SUMS` 生成 `Casks/praxis.rb`、`Casks/praxis-remote.rb` 与 `bucket/praxis-remote.json`，推送到 [nerdneilsfield/homebrew-apps](https://github.com/nerdneilsfield/homebrew-apps)；推送使用仓库 secret `TAP_GITHUB_TOKEN`。
