# CLI 与 TUI 手册

## 工作区与会话机制

未传入 `--workspace` 时，Praxis 在 Git 仓库中自动定位仓库根目录，在非 Git 目录中使用当前目录。会话历史、模型配置与文件变更快照保存在状态目录（默认 `$HOME/.local/state/praxis`）的 `history.db` 中，远端模型目录缓存保存在同目录 `catalog.cache`；可通过 `--state-dir` 或环境变量 `PRAXIS_STATE_DIR` 更改状态目录位置。

全局配置文件默认为 `$HOME/.config/praxis/config.toml`，模型目录 `models.json`、MCP 配置 `mcp.json`、登录凭据 `auth.json`、全局指令 `AGENTS.md`、全局记忆 `memories/MEMORY.md` 与 `skills/` 均位于同一配置目录下。

在 TUI 中首次提交消息时，若后台尚未运行服务，Praxis 会自动拉起守护进程。关闭 TUI 不中止正在运行的回合，退出时终端会打印重连命令 `praxis --session <id> tui`。守护进程从自身启动环境读取凭据变量，应在导出环境变量的同一终端启动 TUI 或 `praxis daemon start`。直接执行单轮 CLI 命令且后台未启动守护进程时，命令在当前进程运行；TUI 启动时会在后台自动检查模型目录缓存过期状态。

## 全局选项

全局选项位于子命令之前：

| 选项 | 说明 |
| --- | --- |
| `--workspace <dir>` | 指定项目根目录 |
| `--config <file>` | 指定全局配置文件路径，默认为 `$HOME/.config/praxis/config.toml` |
| `--state-dir <dir>` | 指定状态目录，默认为 `$HOME/.local/state/praxis` |
| `--session <id>` | 在当前工作区内继续指定会话 |
| `--model <name>` | 覆盖模型名或模型目录标识 |
| `--base-url <url>` | 覆盖直连模型或非 OAuth provider 的接口根地址；OAuth 账户始终使用内置官方地址 |
| `-h`, `--help` | 打印版本号与命令行帮助 |

## 命令与斜杠命令

带 `--session <id>` 的命令限在对应工作区内调用；以 `/` 开头的命令既可作为 CLI 参数传入，也可以在 TUI 输入框内直接发送。其中 `/login`、`/logout` 与 `/auth status` 在 TUI 本地执行。

| 命令 | 说明 |
| --- | --- |
| `praxis` / `praxis tui` | 在当前工作区打开 TUI，加 `--session <id>` 恢复指定会话，启动时后台按需更新模型目录缓存 |
| `praxis login <provider>` / `/login [<provider>]` | 通过 OAuth 授权或终端输入保存 `<provider>` 凭据到 `auth.json`；TUI 内无参数输入 `/login` 打开可滚动账户选择框 |
| `praxis logout <provider>` / `/logout <provider>` | 从 `auth.json` 移除 `<provider>` 凭据 |
| `praxis auth status` / `/auth status` | 查看所有内置与自定义 provider 的登录状态与账号标识 |
| `praxis update --models` | 强制从远端更新全部支持同步的 provider 模型目录到 `catalog.cache` |
| `praxis /models` | 列出目录中的模型、协议、上下文窗口与单价，加 `--session <id>` 标出当前模型；首次列表或缓存过期时自动按需同步 |
| `praxis /model [<name>]` | 查看模型，或配合 `--session <id>` 校验并持久化切换会话模型；若 `<name>` 属内置订阅且尚未缓存在本地，先触发远端刷新 |
| `praxis /effort [<level>]` | 查看或设置推理强度：`none`、`minimal`、`low`、`medium`、`high`、`xhigh`、`max` |
| `praxis run "<prompt>"` | 新建会话或配合 `--session <id>` 续接会话并执行一轮任务 |
| `praxis sessions` | 列出当前工作区的全部会话编号 |
| `praxis session usage <id>` / `/usage` | 查看上下文占用、请求次数、缓存命中率、费用、首 token 延迟与工具耗时 |
| `praxis session context <id>` / `/context` | 查看当前输入 token 估算与可用预算 |
| `praxis session fold <id> [through]` / `/fold [seq]` | 将指定序号及之前的工具输出折叠为引用，省略序号时折叠当前全部工具输出 |
| `praxis session unfold <id>` / `/unfold` | 恢复当前上下文中的工具输出原文 |
| `praxis session compact <id>` / `/compact` | 压缩较早的已完成回合以释放上下文空间 |
| `praxis --session <id> /reload` | 重新加载入口文件、信任状态、项目技能以及全局和受信任项目的 `mcp.json` |
| `praxis --session <id> /refine` | 基于当前会话整理工作区记忆，展示 diff 并确认后写入；在 TUI 输入 `/refine global` 或 CLI 传入 `"/refine global"` 整理全局记忆 |
| `praxis session revert <id>` | 展示变更路径并确认后，撤销最近一次有文件变更的回合，包括取消和失败的回合，还原文件内容与权限；设计细节见 [undo.md](undo.md) |
| `praxis daemon start` | 在当前进程显式启动后台守护进程，供多客户端共享 |
| `praxis attach <session_id> [--after <n>]` | 以 JSON 行格式订阅会话事件与流式文本，`--after <n>` 仅输出序号大于 `<n>` 的事件 |
| `praxis cancel <session_id> <turn_id>` | 取消指定会话中正在执行的回合及关联子进程 |
| `praxis config show [--sources]` | 输出合并后的生效配置及来源，不含密钥值 |
| `praxis trust` / `trust status` / `untrust` | 授权、查询或撤销当前工作区的信任状态 |

## TUI 交互

点击工具标题展开或收起。后台任务显示启动命令，展开后可查看任务编号、程序和结果。滚轮滚动时间线或当前弹窗，列表中的命令、模型、会话和登录方式都可点击选择。

| 场景 | 按键 | 作用 |
| --- | --- | --- |
| 输入与排队 | `Enter` | 发送任务，运行中发送的新输入进入排队区；若输入框处于全屏状态且内容非空，提交后自动还原自适应高度 |
| 输入与排队 | `Shift+Enter` / `Alt+Enter` / `Ctrl+J` | 插入换行，并退出工具选择态 |
| 输入与排版 | `Ctrl+E` | 在自适应、半屏、全屏三种输入框高度间循环切换，同时退出工具选择态 |
| 输入与排队 | `Ctrl+Z` | 取出最近一条排队输入放回编辑框 |
| 输入与排队 | `↑` / `↓` | 在未选中工具或处于多行草稿时翻阅输入历史（在首行或末行，也可配合 `Alt`） |
| 取消与清空 | `Esc` | 当输入框处于半屏或全屏状态时先缩回自适应；否则优先退出工具选择态，若无选中工具且存在运行中回合则取消回合 |
| 取消与清空 | `Ctrl+C` | 取消运行中的回合（未执行的排队输入退回 `↑` 历史）；空闲时清空输入框 |
| 工具结果视图 | `Ctrl+O` | 选中最近一次工具输出并切换展开/折叠，正文区按实际折行行数自动滚动至该工具结果 |
| 工具结果视图 | `↑` / `↓` | 当工具结果处于选中状态且输入框为单行时切换上/下一条工具结果；输入文本、粘贴、换行、`Ctrl+E`、`Esc` 或提交均可退出工具选择态 |
| 会话与滚屏 | `Ctrl+P` | 打开当前工作区会话选择弹窗，`↑` / `↓` 移动，`Enter` 切换，`Esc` 关闭 |
| 会话与滚屏 | `PageUp` / `PageDown` / 鼠标滚轮 | 滚动会话正文，按 `Ctrl+End` 跳回正文底部 |
| 会话与滚屏 | `Ctrl+Q` | 退出 TUI |
| 账户选择框 | `↑` / `↓` / `j` / `k` / `Enter` / `Esc` | 输入 `/login` 后在可滚动列表中选择账户（`●` 已登录、`○` 未登录），按 `Enter` 暂停 TUI 终端完成登录，按 `Esc` 关闭 |
| 写入确认框 | `y` / `n` / `Esc` | 同意或拒绝写入 diff；`Ctrl+C` 拒绝并取消回合，`PageUp` / `PageDown` / `↑` / `↓` 滚动 diff |
