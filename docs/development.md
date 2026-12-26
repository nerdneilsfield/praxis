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
(cd web && bun install --frozen-lockfile && bun run build)
cargo build --release --locked
cargo install --path . --locked

# 只编译连接远端 Daemon 的瘦客户端 praxis-remote（含本地 Web UI 网关，不编入本机执行引擎、SQLite 与 Daemon）
cargo build --release --no-default-features --features web --locked
```

### Web UI 前端开发

前端源码位于 `web/`，常用脚本定义在 [`web/package.json`](../web/package.json)：

```bash
cd web
bun run dev        # 启动 Vite 开发服务器
bun run typecheck  # 运行 tsc -b --noEmit 类型检查
bun run build      # 类型检查并构建 web/dist/ 静态资源
bun run gen:types  # 从 praxis daemon schema 生成 TypeScript 类型
bun test           # 运行前端 Bun 测试
```

## 测试、基准与静态检查

持续集成检查命令与 [`.github/workflows/ci.yml`](../.github/workflows/ci.yml) 一致：

```bash
cargo fmt --all -- --check
cargo build --locked -p praxis
cargo test --locked -p praxis -p 'praxis-*'
cargo clippy --locked -p praxis -p 'praxis-*' --all-targets -- -D warnings
```

`tests/` 下的集成测试会在临时目录启动子进程、连接 `127.0.0.1` 回环模拟网关，并运行 `tests/skills_mcp.rs` 与 `tests/reconnect.rs` 中的 Bun stdio MCP 测试夹具；运行全量测试需环境允许本地回环监听、子进程创建和 `bun`。在 macOS 上另设 `macos-sandbox` 任务执行 `cargo test --locked --test sandbox` 验证 Seatbelt 沙盒行为（Linux 下的 Landlock 与 seccomp 测试随默认 `cargo test` 运行）。

在内存有限的 Linux 开发机上，用 [`scripts/cargo-slot.sh`](../scripts/cargo-slot.sh) 代替直接运行 `cargo`，例如 `scripts/cargo-slot.sh test -j2 -- --test-threads=2`。脚本用文件锁保证整台机器同一时间只有一个 cargo 在运行，把它放进上限 6 GB、不使用 swap 的 systemd scope（需要 `flock` 与用户级 systemd），以 `nice -n 10` 降低优先级，并在 cargo 退出后杀掉 scope 内遗留的测试 Daemon 进程，结束时打印本次运行的内存峰值。在 macOS 上使用 [`scripts/cargo-slot-macos.sh`](../scripts/cargo-slot-macos.sh)（通过 `flock` 与 `nice -n 10` 在多个 worktree 间串行化 `cargo` 调用，并行度由 Cargo 自行决定，不适用 Linux 的 systemd scope 与 `-j2` 限制）。开发构建只保留行号调试信息以控制 `target/` 体积，并通过 `sccache`（需要已安装，端口默认 4227）在多个 worktree 之间共享编译好的依赖；设置 `RUSTC_WRAPPER=` 为空可以关闭 sccache。只编 `--lib` 跑单测前，先用 `scripts/cargo-slot.sh build -j2` 编出 `target/debug/praxis`，否则沙盒启动器找不到二进制，依赖程序副作用的用例会一直挂起。

长会话恢复与上下文预算基准测试位于 [`benches/session_resume.rs`](../benches/session_resume.rs)，通过构造 512 轮历史的 SQLite 会话测量 `Session::resume` 与 `Session::context_stats` 耗时：

```bash
cargo bench --bench session_resume
```

## 代码结构

从 [`src/main.rs`](../src/main.rs) 进入 CLI。根包 `praxis` 组装终端和后台服务，`crates/praxis-daemon/build.rs` 为客户端和后台服务生成共同的构建标识。`local` 启用本地执行，`web` 启用 Web 网关。只改终端渲染时，Cargo 可以复用后台服务的编译结果。

下表中的库位于 [`crates/`](../crates)。独立中继服务位于 [`relay/`](../relay)。

| 库 | 代码职责 |
| --- | --- |
| `praxis-protocol` | RPC 值、方法、版本和可选的 Schema 生成 |
| `praxis-client` | 客户端传输、订阅和重连 |
| `praxis-core` | 回合推进、工具调用排序、去重与中断恢复 |
| `praxis-context` | 输入预算、检查点与上下文统计 |
| `praxis-provider` | 模型请求、历史投影、配额与冷却 |
| `praxis-acp-backend` | 外部 ACP 客户端、文件和终端回调 |
| `praxis-runtime` | 持久化解释器内核 |
| `praxis-execution` | 取消、沙箱、PTY 和端口转发 |
| `praxis-tools` | 技能、Hook、MCP 客户端、网页抓取 |
| `praxis-workspace` | Git worktree、文件快照和撤销恢复 |
| `praxis-store` | SQLite 连接、[迁移](../migrations)、事件、投递和查询 |
| `praxis-schedule` | 时间表达式解析、首次与后续触发时间 |
| `praxis-config` | 配置、模型目录、账户与权限选项 |
| `praxis-policy` | 身份、Owner 与远程授权规则 |
| `praxis-logging` | 结构化日志、轮转、过滤与脱敏 |
| `praxis-daemon` | 会话和队列、RPC 分发、宿主工具、存储及模型适配、跨机投递 |
| `praxis-tui` | 终端交互、渲染和会话状态 |
| `praxis-web` | 静态资源、WebSocket、登录和网关路由 |

要检查纯回合行为，可以单独运行 `cargo test --locked -p praxis-core`。要追踪工具执行，从 `crates/praxis-daemon/src/agent.rs` 进入 `praxis_core::turn::Turn`，再回到宿主的 `runtime.rs` 调用解释器。Python SDK 和内置技能分别在 `src/python/` 和 `src/skills/`。改动协议后，先构建根包，再到 `web/` 运行 `PRAXIS_BIN=../target/debug/praxis bun run gen:types`。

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
