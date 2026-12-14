# Praxis

Praxis 是一个运行在终端里的代码 Agent。Rust 负责模型调用、会话、上下文、信任和终端界面，Bun 运行模型生成的 JavaScript，并通过统一的 `execute` 入口访问文件、Shell、Git、后台进程、技能、MCP 和子代理。

Praxis 不是沙箱。模型代码和项目检查以当前用户权限运行，只应在可信模型网关、可信工作区和审查过的技能或 MCP 服务中使用。

## 安装

需要稳定版 Rust、Bun、Git、ripgrep 和 Bash。从源码安装：

```bash
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$HOME/.bun/bin:$PATH"
mkdir -p "$HOME/.local/bin"
cargo install --path . --locked --root "$HOME/.local"
praxis --help
```

也可以安装对应平台的归档。以下以 Apple Silicon 为例，Linux ARM64 请将文件名换成 `praxis-0.1.0-linux-aarch64.tar.gz`。

```bash
archive=praxis-0.1.0-macos-aarch64.tar.gz
bundle="$(mktemp -d)"
tar -xzf "$archive" --strip-components=1 -C "$bundle"
mkdir -p "$HOME/.local/bin"
install -m 755 "$bundle/praxis" "$HOME/.local/bin/praxis"
"$HOME/.local/bin/praxis" --help
```

归档按构建平台生成，例如 `linux-x86_64`、`linux-aarch64` 或 `macos-aarch64`。默认原生构建使用系统 SQLite；`bundled-sqlite` feature 会把 SQLite 编入二进制。运行时还需要 `ripgrep`、`bun` 在 `PATH` 中，或通过配置的 `execution.bun` 指定 Bun 的绝对路径。

## 配置

全局配置默认位于 `$HOME/.config/praxis/config.toml`。`PRAXIS_CONFIG` 和 `--config FILE` 可以覆盖路径。

```toml
[model]
name = "main"
base_url = "https://gateway.example/v1"
api_key_env = "PRAXIS_API_KEY"
context_window = 128000
reserve_output_tokens = 16384
effort = "medium"

[models.main.pricing]
input = 1.0
cached_input = 0.1
output = 4.0

[models.fast.pricing]
input = 1.0
cached_input = 0.1
output = 4.0

[execution]
bun = "bun"
shell = "/bin/bash"
timeout_ms = 120000
result_bytes = 16384
# pre_execute = ["/path/to/execution-hook"]
# env_exclude = ["AWS_*", "*_SECRET"]

[memory]
warn_lines = 100
warn_tokens = 1500
```

`base_url` 应指向 Responses API 的 `/v1` 根路径，Praxis 会请求其下的 `/responses`。密钥只从 `api_key_env` 指定的环境变量读取，`config show` 不显示密钥。本地无鉴权网关可设为空字符串。模型条目未写的网关、密钥变量、上下文窗口和输出预留值继承 `[model]`。模型、网关和状态目录也可分别用 `--model`、`--base-url`、`--state-dir`，或 `PRAXIS_MODEL`、`PRAXIS_BASE_URL`、`PRAXIS_STATE_DIR` 覆盖。

`models.*.pricing` 的单位是美元/百万 token。`input` 是新输入，`cached_input` 是缓存命中输入，`output` 是输出；缺少所需价格时费用显示为未知。

`execution.pre_execute` 只放在全局配置中。该程序从标准输入接收模型代码，退出码非零会拒绝执行。`env_exclude` 使用精确名称或 `*` 通配符，从模型 Shell 和 MCP 子进程中移除匹配的环境变量。

项目配置位于 `.praxis/project.toml`：

```toml
[memory]
dir = ".praxis/memories"

[check]
command = ["cargo", "test", "--locked"]
on = "workspace_changed"
repair_rounds = 0
```

项目配置、项目 `AGENTS.md`、项目记忆、项目技能和检查只在工作区受信任后启用。项目检查在回合产生工作区变更后运行，`repair_rounds` 最多为 `1`。

## CLI

```bash
# 启动 TUI
praxis
praxis --workspace /path/to/repo tui

# 跑一轮任务；新会话 ID 输出到 stderr
praxis run "解释这个仓库的入口"

# 恢复同一工作区的会话
praxis sessions
praxis --session SESSION_ID run "继续修复失败测试"

# 模型与用量
praxis /models
praxis --session SESSION_ID /model fast
praxis --session SESSION_ID /effort high
praxis --session SESSION_ID usage

# 上下文、撤销和后台会话
praxis --session SESSION_ID context
praxis --session SESSION_ID compact
praxis --session SESSION_ID undo
praxis attach SESSION_ID
praxis cancel SESSION_ID TURN_ID

# 查看最终配置来源，不输出密钥
praxis config show --sources
```

同一终端中的 `praxis run`、TUI 和后续会话共享持久化历史与执行逻辑。`daemon start` 让后台客户端共享服务，`attach` 和 `cancel` 连接该服务。

## TUI

输入任务后按 `Enter` 发送。`Shift+Enter`、`Alt+Enter` 或 `Ctrl+J` 插入换行。运行中可继续输入，任务会在当前回合结束后排队。

- `Esc` 或 `Ctrl+C` 取消正在执行的回合。空闲时 `Ctrl+C` 清空输入。
- `Ctrl+O` 展开或折叠工具结果。`Ctrl+P` 打开会话选择器。
- `Ctrl+Z` 把最近一个排队任务放回输入。`Ctrl+Q` 退出。
- `PageUp` / `PageDown` 滚动记录。文件差异确认使用 `y` / `n`。

## 信任

首次在终端进入未设置信任的工作区时，Praxis 会询问是否信任。也可以显式管理：

```bash
praxis trust
praxis trust status
praxis untrust
```

信任只控制项目输入和检查，不限制 Shell。撤销信任后，恢复曾在受信任状态下创建的会话会被拒绝。

## 技能

技能是包含 YAML front matter 和 `SKILL.md` 的目录。全局搜索路径为 `$HOME/.agents/skills` 和配置文件同目录的 `skills`。项目技能位于受信任工作区的 `.agents/skills`。

```markdown
---
name: review
description: Review a change for correctness and regressions
---

Read the diff, inspect callers, then report concrete defects.
```

模型按需发现和读取技能：

```javascript
const skills = await praxis.skills.list();
const review = await praxis.skills.read("review");
return review.text;
```

## MCP

Praxis 通过 stdio 启动 MCP 服务。服务配置只接受 `command` 和 `args`，并在工作目录中启动。修改全局配置后，在已有会话中执行 `/reload`。

```toml
[mcp.servers.files]
command = "bun"
args = ["/absolute/path/to/mcp-files.ts", "/path/to/repo"]
```

模型代码先列工具，再按服务声明的 schema 调用：

```javascript
const tools = await praxis.mcp.tools("files");
const result = await praxis.mcp.call("files", "read_file", {
  path: "README.md",
});
return {tools, result};
```

`praxis.mcp.servers()` 返回已配置的服务名。MCP 子进程不会收到模型密钥变量，并受 `execution.env_exclude` 和回合超时约束。

## Linux 依赖

Ubuntu/Debian 构建环境可安装：

```bash
sudo apt-get update
sudo apt-get install -y \
  build-essential curl git pkg-config unzip \
  libsqlite3-dev ripgrep sqlite3
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
  | sh -s -- -y --profile minimal --default-toolchain stable \
      -c rustfmt -c clippy
. "$HOME/.cargo/env"
curl -fsSL https://bun.sh/install | bash
export PATH="$HOME/.bun/bin:$PATH"
mkdir -p "$HOME/.local/bin"
```

默认构建的发布二进制需要 `libsqlite3-0`；使用 `bundled-sqlite` 时不需要运行时 SQLite 库。两种构建都需要 `git`、`bash`、`ripgrep` 和 Bun。不同发行版需要提供 C 编译器和基础开发工具。发布归档不捆绑 Rust、Bun、Git、Bash 或 ripgrep。

## 检查与打包

```bash
cargo fmt --all -- --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --release --locked
./scripts/package-release.sh
```

Linux 交叉编译需要 Zig、`cargo-zigbuild` 和两个 GNU Rust target：

```bash
cargo install cargo-zigbuild --locked
rustup target add x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu
cargo zig-linux
./scripts/package-release.sh x86_64-unknown-linux-gnu
./scripts/package-release.sh aarch64-unknown-linux-gnu
```

以下命令在 macOS 上执行：

```bash
rustup target add x86_64-apple-darwin
cargo zigbuild --locked --release --features bundled-sqlite --target x86_64-apple-darwin
./scripts/package-release.sh x86_64-apple-darwin
```

`package-release.sh [triple]` 从 `target/<triple>/release/praxis` 取二进制；省略 triple 时按宿主系统与架构从 `target/release/praxis` 打包。归档包含二进制、`LICENSE` 和 `README.md`。Ubuntu CI 仍执行原生构建与打包，CI 只产出构建 artifact。

## 发布

推送与 `Cargo.toml` 中 `package.version` 完全一致的 `v数字.数字.数字` 标签会构建 Linux x86_64/AArch64 和 macOS x86_64/Apple Silicon 四个归档。全部构建成功后，release workflow 创建 GitHub Release，并附上四个归档与 `SHA256SUMS`。
