# TUI 显示后台任务；SSH 下的帮助键

先读仓库根目录 `AGENTS.md` 并照做（Gotchas：cargo 经 `scripts/cargo-slot.sh`、`-j2`、`--test-threads=2`，新 worktree 先 `scripts/cargo-slot.sh build -j2` 出二进制再跑单测）。工作目录：`git worktree add -b feat/background-ui /tmp/praxis-wt/bg master`，只在那里改，不 merge、不 push。另一个 agent 正在 `/tmp/praxis-wt/init` 改 `src/main.rs`、`src/config.rs`，尽量别动这两个文件。额外规则：不要全局搜索文件系统或家目录；有成熟库就用库；不做防御性分支；`git add` 只加具体路径。

## 1. 后台任务在 TUI 里可见（用户 2026-12-15）

用户问："有后台任务吗？UI 能显示后台任务的进度或 elapsed time 吗？"

现状：

- 模型用 `praxis.process.start` / `praxis host process start` 启动的后台进程登记在会话的 `ProcessRegistry`（`src/process.rs`，`src/runtime.rs:713` 附近），不发事件，TUI 完全看不到。
- 子会话在 board（Ctrl+G）里有状态；当前回合与正在运行的执行在 `src/tui/view.rs:264`、`:1424` 显示耗时。

要做：

- daemon 让客户端知道本会话的后台进程：启动、退出（含退出码）。优先用会话事件（照 `history` 的 LIFECYCLE 列表和现有事件的写法加 `process_started` / `process_exited`），这样重连和 `--remote` 也能恢复列表；事件里带进程 id、命令、开始时间。耗时由客户端按开始时间算，不要定时发事件。
- TUI：
  - 状态行在有运行中的后台进程或运行中的子会话时显示一个计数，例如 `后台 2`。
  - 一个列表视图（斜杠命令如 `/jobs`，帮助里写明）列出本会话的后台进程和子会话：名称或命令（截断）、状态（运行中 / 已退出 + 退出码）、已运行时长（每秒刷新）。后台进程再显示最近一行输出，若现有输出读取接口（`output lines` 游标）能直接拿到；拿不到就不显示，不要为此新建输出管道。
  - "进度"只做到上面这些（状态、时长、最近一行输出），不要发明百分比。
- 文档：`docs/design/core.md` 事件表、`docs/cli-and-tui.md`、`docs/design/tui.md`。

## 2. SSH 下 F1 打不开帮助

用户："F1 我如果是 ssh 上去好像不一定会生效。"

- 先查原因再改：用 tmux 在不同 `TERM`（`xterm-256color`、`screen-256color`、`tmux-256color`、`linux`）下给 TUI 发 F1 的常见序列（`\eOP`、`\e[11~`、`\e[[A` 等，`tmux send-keys -H` 或 `printf`），看 crossterm 认不认。只在 `src/tui/app.rs:297` 处理了 `KeyCode::F(1)`。
- 再加一个经 SSH 必然能送达、且不和现有按键冲突的帮助键（先列出现有绑定再选；输入框里的普通字符不能占用，所以不要用裸 `?`）。提示行的 `F1 帮助` 同步改成两个键都写上，帮助文档同步。`/help` 已存在，保留。

## 验证和汇报

- 用 TestBackend 或 tmux 实测：模型（测试里用假网关）启动一个 `sleep` 后台进程后，状态行出现计数，`/jobs` 里能看到它和不断增长的时长，进程结束后显示退出码；断线重连后列表还在。F1 各序列的实测结果，新帮助键实测可用。
- `fmt --check`、`clippy -j2 --all-targets -- -D warnings`、`--test tui`、`--lib tui` 及事件相关套件；全量测试留给主代理。
- 汇报每个提交、实测结果、F1 不生效的原因结论、没验证的部分。
