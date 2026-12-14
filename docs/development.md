# 开发指南

## 构建环境与源码安装

Praxis 使用稳定版 Rust 2024，依赖由 Cargo 管理并锁定在 `Cargo.lock`。开发环境需要安装以下工具：

- 稳定版 Rust 工具链，包含 `rustfmt` 与 `clippy`
- 运行时依赖：`Git`、`ripgrep`、`Bash`，Python 执行需要 `python3`

Ubuntu / Debian 上安装原生编译与运行时依赖：

```bash
sudo apt-get update
sudo apt-get install -y \
  build-essential curl git pkg-config unzip \
  libsqlite3-dev ripgrep sqlite3
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
  | sh -s -- -y --profile minimal --default-toolchain stable \
      -c rustfmt -c clippy
. "$HOME/.cargo/env"

# 运行 stdio MCP 集成测试时安装 Bun
curl -fsSL https://bun.sh/install | bash
export PATH="$HOME/.bun/bin:$PATH"
```

原生构建默认链接系统 SQLite；开启 `bundled-sqlite` feature 会将 SQLite 静态编入二进制。Linux 目标依赖在 `Cargo.toml` 中启用了 `openssl` 的 `vendored` 特性，直接通过 Cargo 编入静态 OpenSSL：

```bash
cargo build --release --locked
cargo install --path . --locked --features bundled-sqlite
```

## 测试、基准与静态检查

检查命令以 [`.github/workflows/ci.yml`](../.github/workflows/ci.yml) 为准：

```bash
cargo fmt --all -- --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

集成测试位于 `tests/` 目录，会在临时目录拉起二进制子进程并绑定 `127.0.0.1` 回环端口模拟模型网关，运行完整测试集时环境需允许本地回环通信与子进程执行。

长会话恢复与上下文预算估算的基准测试位于 [`benches/session_resume.rs`](../benches/session_resume.rs)，通过构造 512 轮历史的 SQLite 会话，测量 `Session::resume` 与 `Session::context_stats` 耗时：

```bash
cargo bench --bench session_resume
```

## 代码结构

追踪调用路径从 [`src/lib.rs`](../src/lib.rs) 与 [`src/main.rs`](../src/main.rs) 切入，各模块职责如下：

| 路径 | 职责 |
| --- | --- |
| `src/main.rs` | 参数解析、首次工作区信任提示、更新命令、认证子命令以及直连或经客户端转发的 CLI 分发 |
| `src/daemon.rs` / `src/client.rs` | 基于状态目录 `daemon.sock` 的后台服务、单写者会话锁、事件广播与断线重连 |
| `src/tui.rs` / `src/tui/editor.rs` | 基于 `ratatui` 与 `crossterm` 的 TUI 主循环、`PromptEditor` 高度状态、账户与会话弹窗以及 diff 确认 |
| `src/agent.rs` | `Session` 生命周期、斜杠命令解析、回合循环与子会话委派（`Delegation`） |
| `src/config.rs` / `src/config/catalog.rs` / `src/builtin-models.json` | 全局 `config.toml`、`models.json`、`mcp.json`、内置与远端 `catalog.cache` 合并、模型选择与信任状态加载 |
| `src/auth.rs` / `src/auth/minimax.rs` / `src/auth/zcode.rs` | `auth.json` 读写、OAuth 登录与刷新（Codex、Copilot、Kimi Code、MiniMax Code、ZCode）以及 API key 管理 |
| `src/provider.rs` / `src/provider/chat.rs` | 基于 `genai` 的多协议（Responses、Chat Completions、Anthropic Messages、Codex）流式转发、用量统计与错误映射 |
| `src/context.rs` / `context_budget.rs` / `checkpoint.rs` | `AGENTS.md` / `MEMORY.md` 入口快照、增量上下文预算裁剪与对话压缩边界 |
| `src/history.rs` / `migrations/001.sql` | WAL 模式 SQLite 持久化、崩溃未完成调用恢复、产物归档与会话事件/恢复查询 |
| `src/undo.rs` | 按回合记录与还原工作区文件快照，细节见 [undo.md](undo.md) |
| `src/runtime.rs` / `src/host.rs` | 启动 shell、管理进程组和输出，处理宿主请求 |
| `src/cancel.rs` / `src/process.rs` | 基于进程组与祖先链的回合取消、截止时间传播与后台进程生命周期管理 |
| `src/refine.rs` / `src/skills.rs` / `src/mcp.rs` | 记忆提炼、技能发现与基于 `rmcp` 的 `stdio`/`streamable-http`/`sse` MCP 客户端 |
| `benches/session_resume.rs` | 512 轮长会话 `resume` 与 `context_stats` Criterion 微基准 |

### Code Mode 运行时接口

模型用 `shell(command)` 和 `python(code)` 分别调用会话的 Bash 和 Python 3。Rust 把 stdout 和 stderr 写入同一份日志，返回退出码、输出片段和 `outputId`。在命令里运行 `praxis --help` 可以查看当前回合提供的宿主操作。例如 `praxis history read --after 12` 读取序号 12 之后的事件。详见[核心设计](design/core.md)。

## 交叉编译与打包

Ubuntu 环境下交叉编译 `linux-x86_64` 与 `linux-aarch64` 发布归档需安装 `Zig`（发布工作流固定使用 `0.17.1`）与 `cargo-zigbuild`（`0.25.0`），并复用 [`.cargo/config.toml`](../.cargo/config.toml) 中的 `zig-linux` 别名：

```bash
cargo install cargo-zigbuild --version 0.25.0 --locked
rustup target add x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu
cargo zig-linux
./scripts/package-release.sh x86_64-unknown-linux-gnu
./scripts/package-release.sh aarch64-unknown-linux-gnu
```

在 macOS 上交叉打包两个架构的命令：

```bash
rustup target add x86_64-apple-darwin aarch64-apple-darwin
cargo zigbuild --release --locked --features bundled-sqlite \
  --target x86_64-apple-darwin \
  --target aarch64-apple-darwin
./scripts/package-release.sh x86_64-apple-darwin
./scripts/package-release.sh aarch64-apple-darwin
```

[`scripts/package-release.sh`](../scripts/package-release.sh) 从 `target/<triple>/release/praxis`（省略参数时取 `target/release/praxis`）打包生成 `praxis-<version>-<os>-<arch>.tar.gz`，归档包含 `praxis`、`LICENSE` 与 `README.md`。发布工作流定义在 [`.github/workflows/release.yml`](../.github/workflows/release.yml)，推送匹配的 `v*` 标签或在该标签上触发 `workflow_dispatch` 时，构建四个目标归档并连同 `SHA256SUMS` 一并发布至 GitHub Releases。
