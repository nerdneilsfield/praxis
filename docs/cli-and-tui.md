# CLI 与 TUI 手册

## 工作区与会话机制

未传入 `--workspace` 时，Praxis 在 Git 仓库中自动定位仓库根目录，在非 Git 目录中使用当前目录。会话历史、模型配置与文件变更快照保存在默认状态目录 `$HOME/.local/state/praxis` 下的 `history.db` 中，可通过 `--state-dir` 或环境变量 `PRAXIS_STATE_DIR` 更改。

在 TUI 中首次提交消息时，若后台尚未运行服务，Praxis 会自动启动守护进程。关闭 TUI 不会中止运行中的回合，终端会提示重连命令 `praxis --session <id> tui`。守护进程从其启动环境读取凭据变量，应在导出环境变量的同一终端启动 TUI 或 `daemon start`。直接运行单轮 CLI 命令且后台未启动服务时，命令在当前进程执行。

## 全局选项

全局选项必须写在子命令之前：

| 选项 | 说明 |
| --- | --- |
| `--workspace <dir>` | 指定项目根目录 |
| `--config <file>` | 指定全局配置文件路径，默认为 `$HOME/.config/praxis/config.toml` |
| `--state-dir <dir>` | 指定状态目录，默认为 `$HOME/.local/state/praxis` |
| `--session <id>` | 在当前工作区内继续指定会话 |
| `--model <name>` | 覆盖模型名或模型目录标识 |
| `--base-url <url>` | 覆盖模型接口根地址 |
| `-h`, `--help` | 打印版本与命令行帮助 |

## 命令与斜杠命令

带 `--session <id>` 的命令限在对应工作区内调用；以 `/` 开头的命令既可作为 CLI 参数传入，也可以在 TUI 输入框内直接发送。

| 命令 | 说明 |
| --- | --- |
| `praxis` / `praxis tui` | 在当前工作区打开 TUI，加 `--session <id>` 恢复指定会话 |
| `praxis run "<prompt>"` | 新建会话或配合 `--session <id>` 续接会话并执行一轮任务 |
| `praxis sessions` | 列出当前工作区的全部会话编号 |
| `praxis /models` | 列出配置中的模型、协议、上下文窗口与单价，加 `--session <id>` 标出当前模型 |
| `praxis /model [<name>]` | 查看模型，或配合 `--session <id>` 切换并持久化该会话的模型 |
| `praxis /effort [<level>]` | 查看或设置推理强度：`none`、`minimal`、`low`、`medium`、`high`、`xhigh`、`max` |
| `praxis --session <id> usage` / `/usage` | 查看上下文占用、请求次数、缓存命中率、费用、首 token 延迟与工具耗时 |
| `praxis --session <id> context` / `/context` | 查看当前输入 token 估算与可用预算 |
| `praxis --session <id> compact` / `/compact` | 压缩较早的已完成回合以释放上下文空间 |
| `praxis --session <id> /reload` | 重新加载入口文件、信任状态、项目技能及 `config.toml` 中的 MCP 服务 |
| `praxis --session <id> /refine` | 基于当前会话整理工作区记忆，展示 diff 并确认后写入；在 TUI 输入 `/refine global` 或在 CLI 传入 `"/refine global"` 整理全局记忆 |
| `praxis --session <id> undo` | 展示变更路径并确认后，撤销最近一次已完成且改动工作区文件的普通回合，还原文件内容与权限，每会话保留最近 16 个快照；设计细节见 [undo.md](undo.md) |
| `praxis daemon start` | 在当前进程显式启动后台守护进程，供多客户端共享 |
| `praxis attach <session_id> [--after <n>]` | 以 JSON 行格式订阅会话事件与流式文本，`--after <n>` 仅读取序号大于 `<n>` 的事件 |
| `praxis cancel <session_id> <turn_id>` | 取消指定会话中正在执行的回合及关联子进程 |
| `praxis config show [--sources]` | 输出合并后的生效配置及来源，不含密钥值 |
| `praxis trust` / `trust status` / `untrust` | 授权、查询或撤销当前工作区的信任状态 |

## TUI 交互按键

| 场景 | 按键 | 作用 |
| --- | --- | --- |
| 输入与排队 | `Enter` | 发送任务，运行中发送的新输入进入队列 |
| 输入与排队 | `Shift+Enter` / `Alt+Enter` / `Ctrl+J` | 插入换行 |
| 输入与排队 | `Ctrl+Z` | 取出最近一条排队输入放回编辑框 |
| 输入与排队 | `↑` / `↓` | 在首行或末行翻阅输入历史，也可配合 `Alt` 使用 |
| 取消与清空 | `Esc` / `Ctrl+C` | 取消运行中的回合，未执行的排队输入退回 `↑` 历史；空闲时 `Ctrl+C` 清空输入 |
| 会话与视图 | `Ctrl+P` | 打开工作区会话列表，用 `↑` / `↓` 选择、`Enter` 切换、`Esc` 关闭 |
| 会话与视图 | `Ctrl+O` | 展开或折叠工具调用输出 |
| 会话与视图 | `PageUp` / `PageDown` / 鼠标滚轮 | 滚动会话记录，按 `Ctrl+End` 跳回底部 |
| 会话与视图 | `Ctrl+Q` | 退出 TUI |
| 写入确认框 | `y` / `n` / `Esc` | 同意或拒绝写入 diff；`Ctrl+C` 拒绝并取消回合，`PageUp`/`PageDown`/`↑`/`↓` 滚动 diff |
