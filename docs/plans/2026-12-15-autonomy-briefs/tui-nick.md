# TUI 多行文本框、会话绰号和交互改进

工作目录：`/tmp/praxis-wt/tui-nick`（分支 `feat/tui-nick`，基于 master 3f244c4）。只在这个 worktree 里改代码和提交，不要动主检出，不要 merge、push。

先读仓库根目录的 `AGENTS.md` 并照做。额外规则：

- 不要对整个文件系统或家目录做全局搜索（`find /`、`find ~`、`grep -r ~` 之类），只在这个 worktree 里搜。
- 凡是已有成熟开源库的功能，用库，不要手写；选库前用 context7 或搜索确认维护状态和 API。仓库已有 `ratatui-textarea`，文本输入优先复用它。
- cargo 一律经 `scripts/cargo-slot.sh` 跑，加 `-j2`，测试加 `-- --test-threads=2`。例：`scripts/cargo-slot.sh test -j2 --test tui -- --test-threads=2`。
- 不做防御性编程，不为假想场景加分支。改接口时同步改调用方，不做兼容层。
- 每完成一块就提交，`git add` 只加具体路径。

## 1. 文本题改成多行输入框

`ask_user` 的问题没有 `options` 时，提问弹窗是一个文本框（commit 0a6b927）。现在它只有一行，长文本很难输。

- 位置：`src/tui/popup.rs`（`Item::text_only`、`Ask::show`、typing 模式的按键处理），`src/tui/view.rs` 的 `ask_lines`。
- 做法：在弹窗里复用 `src/tui/editor.rs` 的 `Editor`（基于 `ratatui-textarea`），自动换行、多行、可移动光标、可粘贴多行。换行和提交的按键与主输入框保持一致（看 `editor.rs` 和主输入框怎么处理 Enter / Shift+Enter / Alt+Enter）。Esc 仍是拒绝回答，空文本不能提交。
- 弹窗高度随内容增长，有上限，超出时在框内滚动。
- 带选项的问题里"其他"那一项的自由输入也用同一个输入框。

## 2. 会话绰号

用户要求：每个会话（顶层 agent 和子 agent）自动得到一个英文绰号，创建时没给名字就分配，取未被占用的。

- 顶层会话：两段，`水果-动物`，如 `mango-otter`。
- 子会话：父会话的名字再加一段，这一段来自第三个词表（植物或花，如 `fern`、`lily`），如 `mango-otter-fern`；孙会话继续加一段。父会话没有名字时，子会话按顶层规则取名。
- 词用常见的小写英文单词，每个表大约 50 个，写成源码里的常量数组。
- 名字在 `sessions.name` 上有 UNIQUE 约束，全局不重复（见 `docs/design/agents.md:13`）。在候选里随机选一个未占用的（仓库已依赖 `rand`）。
- 名字循环使用（用户要求）：候选全部被占时，从最久没有活动的那个会话手里收回它的名字（把它的 `name` 置 NULL），给新会话。UNIQUE 约束保持不变。
- 分配位置：`History::create`（`src/history.rs:1982`），在同一个事务里查已占用的名字并写入 `name`。它已经拿到 `parent_session`。
- 显式名字仍然生效：`spawn` 传了 `name` 时，`set_name` 覆盖绰号（`src/agent.rs:2600` 附近、`src/agent.rs:2919` 附近、`src/daemon.rs:1847` 的 `name_taken` 检查）。
- 子会话 worktree 分支名用 `praxis/<name>`，没传名字时现在用 id 前 8 位（`src/agent.rs` `open_spawned` 里的 `label`），改成用绰号。
- 现有测试里如果断言未命名会话的 `name` 为 null，按新行为改。

## 3. TUI 里显示绰号

- 标签栏现在显示首条用户消息的前 40 字，没有就显示"新会话"（`src/tui/view.rs:190`，`Tab.title` 在 `src/tui/state.rs:436` 设置）。改成显示绰号；标题和绰号怎么组合自己决定，窄屏时仍能截短。
- 标签需要知道会话名：`session/create` 的结果加上 `name`（`src/rpc/types.rs:415` `SessionCreateResult`，`src/rpc/handlers.rs:451`），TUI 在 `src/tui/driver.rs:638` `app.created` 处存下。打开已有会话（恢复标签、从选择器打开）时，从 TUI 已经调用的 `session/show` 或会话列表（`SessionSummary` 有 `name`）拿到名字。`/name` 改名（`driver.rs:1061` `Effect::Name`）后标签同步更新。
- 会话选择器（`driver.rs:2022` 的 `SessionInfo`）和 board（`view.rs` `session_label` 已优先用名字）也显示绰号。

## 4. 其他交互改进

用户说 TUI"很多地方还是不够好用"，指定了四个方面：输入框编辑、弹窗和提问、会话与标签切换、查看输出和滚动。

先实际用一遍（可以用 `src/tui/tests.rs` 里的 TestBackend 渲染方式，或在 tmux 里跑 `cargo run -- ` 配合 `--state`/临时目录），在这四个方面各找出具体的不顺手之处，写下 `文件:行号` 和现象。改动小、方向明确的直接修；会明显改变按键语义或布局的，不要改，写进报告让用户决定。

## 验证和汇报

- `scripts/cargo-slot.sh fmt --check`、`clippy -j2 --all-targets`，以及受影响的测试套件（至少 `--test tui`、`--lib tui`、涉及命名的 history/agents 相关测试）。
- 新测试只加必要的：多行文本题能输入换行并提交、顶层和子会话绰号的格式与不重复。
- 汇报：每个提交改了什么；第 4 部分找到的问题清单，哪些修了、哪些留给用户决定；跑了哪些检查、结果如何；哪些没验证。
- 注意：`fix-plan` 分支也在改 `src/tui/popup.rs` 和 `view.rs`，合并时由主代理 rebase 处理，你不用管。
