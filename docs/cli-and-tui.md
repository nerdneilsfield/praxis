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

以 `/` 开头的斜杠命令只在 TUI 输入框内发送，CLI 使用下表的子命令。其中 `/login`、`/logout` 与 `/auth status` 在 TUI 本地执行。

| 命令 | 说明 |
| --- | --- |
| `praxis [--session <id>｜--last] [PROMPT]` | 在当前工作区打开 TUI，可带首条消息；无终端时以退出码 2 失败 |
| `praxis exec [PROMPT｜-]` | 非交互执行一轮：默认把回答写到 stdout、进度写到 stderr，`--json` 输出事件 JSONL；`--session`/`--last` 续接会话，`--foreground` 在本进程内执行，`--yes` 自动确认 |
| `praxis sessions [--all] [--json]` | 列出当前工作区（`--all` 为全部）的会话 |
| `praxis session <id> show｜context｜usage｜reply｜pending` | 直接读取会话数据库的查询，会话忙碌时也立即返回，均支持 `--json` |
| `praxis session <id> model [<name>]` / `effort [<level>]` | 查看或切换会话模型与推理强度（`none`、`minimal`、`low`、`medium`、`high`、`xhigh`、`max`），不会创建会话 |
| `praxis session <id> fold [--through <seq>]｜unfold｜pin｜unpin｜reload` | 调整上下文，`reload` 重新加载入口文件、信任状态、项目技能与 `mcp.json` |
| `praxis session <id> compact｜refine [--global]｜distill <goal>` | 占用一个回合的操作；`refine`、`distill` 展示 diff 后确认 |
| `praxis session <id> attach [--after <n>]` | 以 JSON 行订阅会话事件与流式文本 |
| `praxis session <id> cancel [--turn <id>]｜queue｜steer｜redirect｜dismiss` | 向守护进程中的会话取消回合、排队、转向、改道或撤销待处理消息 |
| `praxis session <id> fork` | 复制会话为新会话 |
| `praxis session <id> revert [--yes]` | 展示变更路径并确认后，撤销最近一次有文件变更的回合；设计细节见 [undo.md](undo.md) |
| `praxis models [--refresh] [--json]` | 列出目录中的模型、协议、上下文窗口与单价；`--refresh` 强制同步远端目录缓存 |
| `praxis auth login｜logout｜status <provider>` | 保存、移除凭据或查看登录状态 |
| `praxis skills` / `praxis mcp` | 列出技能与 MCP 服务器 |
| `praxis config show [--sources] [--json]` | 输出合并后的生效配置及来源，不含密钥值 |
| `praxis trust status｜allow｜deny` | 查询、授权或撤销当前工作区的信任状态 |
| `praxis daemon start｜stop｜restart｜status` | 管理后台守护进程 |
| `praxis doctor [--json]` | 检查配置、凭据、信任、守护进程与外部工具，任一检查失败时退出码为 1 |
| `praxis host <action>` | 仅在回合内的程序中可用，调用宿主操作；回合外报错 |

退出码：0 成功，1 失败，2 用法错误，3 回合被取消，130 被第二次 Ctrl+C 中断。需要确认的操作在非终端下拒绝并以 1 退出，传 `--yes` 自动确认。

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
