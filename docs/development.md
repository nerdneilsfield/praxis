# 开发指南

本文面向 Praxis 贡献者与二次开发者，涵盖 Rust Cargo workspace 结构、Web 与 Desktop 前端开发、测试与 CI 检查、资源受限机器构建脚本、基准测试与发布打包。

## 构建环境与源码编译

Praxis 使用稳定版 Rust（edition `2024`），依赖由 Cargo 管理并锁定在 [Cargo.lock](../Cargo.lock)。基础开发环境需要：

- 稳定版 Rust 工具链（含 `rustfmt` 与 `clippy`）
- 运行与集成测试依赖：`git`、`ripgrep`（`rg`）、`bash`、`sqlite3`、`python3`
- 构建 Web UI、Desktop 或运行 stdio MCP 集成测试夹具：`bun`

Ubuntu / Debian 环境准备示例：

```bash
sudo apt-get update
sudo apt-get install -y \
  build-essential curl git pkg-config unzip \
  ripgrep sqlite3 fonts-noto-cjk
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
  | sh -s -- -y --profile minimal --default-toolchain stable \
      -c rustfmt -c clippy
. "$HOME/.cargo/env"

curl -fsSL https://bun.sh/install | bash
export PATH="$HOME/.bun/bin:$PATH"
```

SQLite 由 `rusqlite` 的 `bundled` 特性静态编入，无需系统 `libsqlite3`；HTTP 与 TLS 使用 `rustls`，不链接 OpenSSL。非 macOS 平台默认启用 `mimalloc` 分配器；macOS 使用系统分配器以降低混合 Native/ACP 短生命周期线程下的常驻内存占用（见 [`src/main.rs`](../src/main.rs)）。

### 编译完整版与瘦客户端

完整版与 `praxis-remote` 均通过 `rust-embed` 嵌入 `web/dist/`，编译 Rust 二进制前需先构建 Web 静态资源：

```bash
# 1. 构建嵌入式 Web UI 静态资源
(cd web && bun install --frozen-lockfile && bun run build)

# 2. 编译并安装完整版 praxis（默认特性 local + web）
cargo build --release --locked
cargo install --path . --locked

# 3. 仅编译 SSH 瘦客户端 praxis-remote（含本地 Web UI 网关，不含 SQLite、本地执行核心与 Daemon）
cargo build --release --no-default-features --features web --locked
```

## Web UI 与 Desktop 前端开发

### Web 工作台（`web/`）

前端基于 Bun + Vite + React 19 + TypeScript + Tailwind CSS v4，脚本定义在 [`web/package.json`](../web/package.json)：

```bash
cd web
bun install --frozen-lockfile
bun run dev        # 启动 Vite 热更新开发服务器
bun run typecheck  # tsc -b --noEmit 类型检查
bun run build      # 类型检查并生成 web/dist/
bun run gen:types  # 从 praxis daemon schema 重新生成 src/rpc/types.generated.ts
bun test           # 运行前端 Bun 测试
```

前后端分离热更新调试时，同时启动本机网关与 Vite（`praxis web --bind 127.0.0.1:3847 --dev-origin http://localhost:5173 --no-auth`）。改动 RPC 协议后，先构建根包，再到 `web/` 运行 `PRAXIS_BIN=../target/debug/praxis bun run gen:types`。

### Praxis Desktop（`desktop/`）

桌面端基于 Electron + TypeScript，脚本定义在 [`desktop/package.json`](../desktop/package.json)：

```bash
cd desktop
bun install --frozen-lockfile
bun run typecheck     # TypeScript 类型检查
bun run test          # 运行桌面端 Bun 测试
bun run check:bridge  # 校验 desktop 与 web 之间的桥接类型定义是否同步
bun run gen:bridge    # 重新生成桥接类型定义
bun run dev           # 构建并启动 Electron 开发实例
```

## 测试、静态检查与资源受限构建脚本

完整 CI 检查与 [`.github/workflows/ci.yml`](../.github/workflows/ci.yml) 一致：

```bash
# 1. 格式与 Clippy
cargo fmt --all -- --check
cargo clippy --locked -p praxis -p 'praxis-*' --all-targets -- -D warnings

# 2. 四组特性与核心 crate 编译矩阵检查
cargo check --locked -p praxis --no-default-features
cargo check --locked -p praxis --no-default-features --features local
cargo check --locked -p praxis --no-default-features --features web
cargo check --locked -p praxis-client -p praxis-core -p praxis-protocol

# 3. 全量第一方 Rust 测试（含集成测试，需允许本地 127.0.0.1 监听、子进程与 bun）
cargo test --locked -p praxis -p 'praxis-*'

# 4. Python SDK 与 Rust 文档引擎，使用上一步构建的本地二进制
PRAXIS_BIN="${CARGO_TARGET_DIR:-target}/debug/praxis" python3 -IS -m unittest discover -s tests/python
```

- macOS 上另设 `macos-sandbox` 任务运行 `cargo test --locked --test sandbox` 校验 Seatbelt 沙箱行为；Linux 下的 Landlock 与 seccomp 测试随默认 `cargo test` 运行。
- 单独验证纯回合状态机逻辑可运行 `cargo test --locked -p praxis-core`。

### macOS 与 Linux 的 `cargo-slot` 包装脚本

- **macOS**：使用 [`scripts/cargo-slot-macos.sh`](../scripts/cargo-slot-macos.sh)，通过 `flock` 与 `nice -n 10` 在多个 worktree 间串行化 Cargo 调用，同一时间只跑 1 个 Cargo，编译并行度由 Cargo 自行决定。
- **Linux（低内存开发机）**：使用 [`scripts/cargo-slot.sh`](../scripts/cargo-slot.sh) 并加 `-j2`（测试加 `-- --test-threads=2`），例如 `scripts/cargo-slot.sh test -j2 -- --test-threads=2`。脚本在单一槽位内启动 6 GB 内存上限、禁用 swap 的 systemd scope，退出时清理遗留测试 Daemon 并打印内存峰值。
- **新 worktree 跑单测前先编二进制**：仅编 `--lib` 跑单测前，先编出 `target/debug/praxis`（Linux：`scripts/cargo-slot.sh build -j2`；macOS：`scripts/cargo-slot-macos.sh build`），否则 `praxis sandbox` 启动器找不到二进制会退回测试二进制，导致依赖程序副作用的用例挂起。
- 开发 profile 仅保留行号调试信息（`debug = "line-tables-only"`）以控制 `target/` 体积；如安装了 `sccache` 可在多 worktree 间共享编译缓存，设 `RUSTC_WRAPPER=` 可临时关闭。

### 基准测试

长会话恢复与上下文预算基准测试位于 [`benches/session_resume.rs`](../benches/session_resume.rs)，通过构造 512 轮历史的 SQLite 会话测量 `Session::resume` 与 `Session::context_stats`：

```bash
cargo bench --bench session_resume
```

## 代码结构（Cargo Workspace）

根清单 [`Cargo.toml`](../Cargo.toml) 声明工作区成员 `relay` 与 `crates/praxis-*`。CLI 入口位于 [`src/main.rs`](../src/main.rs)，由根包 `praxis` 按 `local` / `web` 特性组装终端与后台服务；[`crates/praxis-daemon/build.rs`](../crates/praxis-daemon/build.rs) 生成客户端与 Daemon 共用的构建标识。

| 包 | 路径 | 职责 |
| --- | --- | --- |
| `praxis` | [`src/`](../src) | 根二进制、CLI 参数解析、进程组装与特性路由 |
| `praxis-protocol` | [`crates/praxis-protocol`](../crates/praxis-protocol) | JSON-RPC 值类型、方法定义、协议版本与可选 Schema 生成 |
| `praxis-client` | [`crates/praxis-client`](../crates/praxis-client) | 客户端传输、重连、订阅与协议握手 |
| `praxis-core` | [`crates/praxis-core`](../crates/praxis-core) | 纯回合推进、工具调用排序、去重与中断恢复 |
| `praxis-context` | [`crates/praxis-context`](../crates/praxis-context) | 上下文输入预算、检查点与统计 |
| `praxis-provider` | [`crates/praxis-provider`](../crates/praxis-provider) | 原生模型请求、历史投影、重试、冷却与配额缓存 |
| `praxis-acp-backend` | [`crates/praxis-acp-backend`](../crates/praxis-acp-backend) | 外部 ACP 客户端会话、文件与终端回调 |
| `praxis-runtime` | [`crates/praxis-runtime`](../crates/praxis-runtime) | 持久化 Bash/Python 解释器内核 |
| `praxis-documents` | [`crates/praxis-documents`](../crates/praxis-documents) | PDF、Office、Markdown、离线 HTML 与文档预览 |
| `praxis-execution` | [`crates/praxis-execution`](../crates/praxis-execution) | 取消信号、OS 沙箱、PTY 终端与端口转发 |
| `praxis-tools` | [`crates/praxis-tools`](../crates/praxis-tools) | 技能、钩子、MCP 客户端、网页抓取与搜索 |
| `praxis-workspace` | [`crates/praxis-workspace`](../crates/praxis-workspace) | Git 操作、worktree、文件快照与撤销恢复 |
| `praxis-store` | [`crates/praxis-store`](../crates/praxis-store) | SQLite 连接、[迁移](../migrations)（`001`–`035`，v37）、事件、投递与检索 |
| `praxis-schedule` | [`crates/praxis-schedule`](../crates/praxis-schedule) | 时间表达式解析与触发时间计算 |
| `praxis-config` | [`crates/praxis-config`](../crates/praxis-config) | 配置解析、模型目录、元数据缓存、账户认证与权限选项 |
| `praxis-policy` | [`crates/praxis-policy`](../crates/praxis-policy) | 传输主体（`Principal`）、会话权限预设、主机默认信任与项目例外、Owner 帧净化及 Bridge 访问规则 |
| `praxis-logging` | [`crates/praxis-logging`](../crates/praxis-logging) | 结构化日志、轮转、过滤与敏感信息脱敏 |
| `praxis-daemon` | [`crates/praxis-daemon`](../crates/praxis-daemon) | 会话与收件箱协调、RPC 服务与处理、宿主工具、Relay 连接器、跨机投递 |
| `praxis-tui` | [`crates/praxis-tui`](../crates/praxis-tui) | 终端状态机、渲染、主题、图表与快照测试 |
| `praxis-web` | [`crates/praxis-web`](../crates/praxis-web) | 嵌入静态资源、WebSocket 代理、认证、媒体与端口反代 |
| `praxis-relay` | [`relay/`](../relay) | 独立部署的 Relay v2 密文中继服务，不依赖主机业务 crate |

仓库其余主要目录：

- [`src/python/praxis/__init__.py`](../src/python/praxis/__init__.py)：内嵌异步 Python SDK（单测位于 [`tests/python/`](../tests/python)）。
- [`src/skills/builtin/`](../src/skills/builtin)：10 个随二进制发布的内置技能。
- [`web/`](../web)：嵌入式 Web 工作台与 Hosted Web 前端源码。
- [`desktop/`](../desktop)：Electron 桌面客户端与连接中心源码。

### 扩展接口与架构记录

| 入口 | 用途 | 规范与记录 |
| --- | --- | --- |
| Bash 宿主接口 | 回合内执行 `praxis host --help` | [核心设计](design/core.md#哪些能力仍然需要宿主) |
| 内嵌 Python `praxis` 库 | 解释器自动注入 `sys.path` 并预导入 | [Python 库设计](design/python.md) |
| Daemon JSON-RPC Schema | `praxis daemon schema` 导出完整接口契约 | [RPC 规范](design/rpc.md) |
| 全系统重构主计划（历史架构依据） | Workspace 拆分原则、调用链分析与验收反例 | [2026-12-26-workspace.md](plans/2026-12-26-workspace.md) |

## 交叉编译与发布打包

在 Ubuntu 上交叉编译静态链接的 `linux-x86_64` 与 `linux-aarch64` 归档（`*-unknown-linux-musl`）需安装 `Zig`（[`.github/workflows/release.yml`](../.github/workflows/release.yml) 固定版本 `0.17.1`）与 `cargo-zigbuild`（`0.25.0`），并复用 [`.cargo/config.toml`](../.cargo/config.toml) 中的 `zig-linux` 别名：

```bash
cargo install cargo-zigbuild --version 0.25.0 --locked
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
cargo zig-linux
./scripts/package-release.sh x86_64-unknown-linux-musl
./scripts/package-release.sh aarch64-unknown-linux-musl
```

在 macOS 上交叉编译并打包 Apple Silicon 与 Intel 归档：

```bash
rustup target add x86_64-apple-darwin aarch64-apple-darwin
cargo zigbuild --release --locked \
  --target x86_64-apple-darwin \
  --target aarch64-apple-darwin
./scripts/package-release.sh x86_64-apple-darwin
./scripts/package-release.sh aarch64-apple-darwin
```

[`scripts/package-release.sh`](../scripts/package-release.sh) 打包完整版 `praxis-<version>-<os>-<arch>.tar.gz`；传入 `--remote` 时打包 `--no-default-features --features web` 产物为 `praxis-remote-<version>-<os>-<arch>.tar.gz`（Windows 为 `.zip`）。推送 `v*` 标签或手动触发 `.github/workflows/release.yml` 时，工作流会统一构建各平台归档与 `SHA256SUMS` 发布至 GitHub Releases，并由 [`scripts/homebrew-cask.sh`](../scripts/homebrew-cask.sh) 与 [`scripts/scoop-manifest.sh`](../scripts/scoop-manifest.sh) 自动更新 [nerdneilsfield/homebrew-apps](https://github.com/nerdneilsfield/homebrew-apps)。Relay 与 Hosted Web 容器镜像由独立工作流按 `relay-v*` / `web-v*` 标签发布，见[配对、Relay 与多主机部署](relay.md#本地构建与发布容器镜像)。
