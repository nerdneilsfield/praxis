# Praxis

Praxis 是一个终端代码代理，提供交互式 TUI、单轮 CLI 调用与跨终端后台会话，用于在本地工作区执行命令、读写与修改文件、检索代码、查看 Git 状态以及调用 MCP 服务。支持 Linux 的 x86_64、ARM64 架构与 macOS 的 x86_64、Apple Silicon 架构，遵循 [MIT License](LICENSE)。

## 安装

运行时需要在 `PATH` 中提供 `Bun`、`Git`、`ripgrep` 与 `Bash`，也可在全局配置 `execution.bun` 中指定 `Bun` 的绝对路径。官方发布归档在构建时已编入 SQLite，不需要系统 SQLite 运行库。

从 [GitHub Releases](https://github.com/nerdneilsfield/praxis/releases) 下载对应平台的 `praxis-<version>-<target>.tar.gz` 与 `SHA256SUMS`。其中 `<version>` 为发布版本号，例如 `0.1.0`；`<target>` 取 `linux-x86_64`、`linux-aarch64`、`macos-x86_64` 或 `macos-aarch64`。

校验归档并将可执行文件安装到 `$HOME/.local/bin`，Linux 下将 `shasum -a 256 -c -` 替换为 `sha256sum -c -`：

```bash
grep "praxis-<version>-<target>.tar.gz" SHA256SUMS | shasum -a 256 -c -
bundle="$(mktemp -d)"
tar -xzf "praxis-<version>-<target>.tar.gz" --strip-components=1 -C "$bundle"
mkdir -p "$HOME/.local/bin"
install -m 755 "$bundle/praxis" "$HOME/.local/bin/praxis"
export PATH="$HOME/.local/bin:$PATH"
praxis --help
```

命令成功后会输出版本号与子命令列表。若需从源码编译或配置开发环境，见 [开发指南](docs/development.md)。

## 快速开始

Praxis 以当前用户权限在工作区中执行模型生成的代码与本地命令，使用时应接入可信模型网关。如需屏蔽敏感环境变量或拦截待执行代码，可在全局 `[execution]` 中配置 `env_exclude` 与 `pre_execute`。

1. **写入最小配置并导出密钥**：在 `$HOME/.config/praxis/config.toml` 配置默认模型与 OpenAI Responses API 的 `/v1` 根路径。Praxis 向该路径下的 `/responses` 发送请求，连接无鉴权本地网关时将 `api_key_env` 设为空字符串 `""`。

   ```toml
   [model]
   name = "gpt-5.4"
   base_url = "https://gateway.example/v1"
   api_key_env = "PRAXIS_API_KEY"
   ```

   ```bash
   export PRAXIS_API_KEY="<your_api_key>"
   ```

2. **核对生效配置**：确认配置路径和字段已正确加载，该命令输出不含密钥内容。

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
   model.name = gpt-5.4 (/home/user/.config/praxis/config.toml)
   model.effort = default (default)
   model.base_url = https://gateway.example/v1 (/home/user/.config/praxis/config.toml)
   ...
   ```

3. **发起第一轮对话**：进入目标项目目录后直接运行 `praxis` 打开 TUI，或运行单轮命令：

   ```bash
   praxis run "说明这个仓库的入口与主要模块"
   ```

   首次在交互终端进入尚未记录信任状态的工作区时，Praxis 会提示确认是否信任该项目。任务结束后，`stderr` 打印新建会话编号 `session <id>`，`stdout` 输出回答文本。

## 常见用法

```bash
praxis                                      # 打开当前工作区 TUI
praxis --session <id> run "继续修复测试"     # 在已有会话中续接任务
praxis sessions                             # 列出当前工作区的会话编号
praxis /models                              # 列出可用模型与价格
praxis --session <id> undo                  # 确认后撤销上一轮工作区文件改动
```

更多斜杠命令、后台守护进程与 TUI 按键见 [CLI 与 TUI 手册](docs/cli-and-tui.md)。

## 高频配置

配置覆盖优先级从高到低为：命令行参数（如 `--model`、`--base-url`、`--config`）、环境变量（`PRAXIS_*`）、配置文件，最后是内置默认值。

多模型目录、请求头与按 token 计费通过 `$HOME/.config/praxis/models.json` 配置；完整字段、默认值以及工具超时与隔离选项见 [配置参考](docs/configuration.md)。

## 文档

- [CLI 与 TUI 手册](docs/cli-and-tui.md)：工作区与守护进程机制、完整命令列表、斜杠命令与 TUI 按键。
- [配置参考](docs/configuration.md)：优先级规则、`config.toml`、`models.json` 与 `.praxis/project.toml` 完整参数。
- [工作区与扩展](docs/workspace.md)：信任管理、`AGENTS.md` 与记忆文件、自动检查、自定义技能与 MCP 服务。
- [开发指南](docs/development.md)：源码编译、Linux 系统依赖、测试与静态检查、代码模块、Code Mode 运行时接口与交叉打包流程。

## 许可证

Praxis 采用 [MIT License](LICENSE)。
