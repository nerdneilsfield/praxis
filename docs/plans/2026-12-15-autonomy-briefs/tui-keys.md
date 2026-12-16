# TUI 按键调整（用户 2026-12-15 选定）

工作目录：`/tmp/praxis-wt/tui-nick`，分支 `feat/tui-nick`。开工前先 `git rebase master`（你上次的三个提交已经合进 master，rebase 后分支与 master 相同）。规则同 `tui-nick.md`：先读 `AGENTS.md`；不做全局搜索；cargo 经 `scripts/cargo-slot.sh`，`-j2`，测试 `-- --test-threads=2`；不做防御性分支；`git add` 只加具体路径；不 merge、不 push。

你上次列出的待定项里，用户选了下面三条，其余保持现状。

1. **长行里 Up/Down 按屏幕行移动**（`src/tui/editor.rs:208` 附近的 `browse_first_row`）。一条逻辑行折成多行显示时，Up 先在屏幕上的折行之间往上移；光标在第一条屏幕行时才翻历史。Down 对称：在最后一条屏幕行时才往后翻历史。先看 `ratatui-textarea` 的 `WrapMode` 和 `CursorMove` 是否已有按屏幕行移动的能力，有就用，不要手写折行计算。帮助文案里"首末行"的说法同步改成屏幕行。
2. **答题时 PageUp/PageDown 滚动题目**。正在输入答案时，PageUp/PageDown 也滚动题目（`src/tui/popup.rs:263` 附近），不再交给输入框。输入框里的移动用方向键。
3. **提问框里 Ctrl+E 让框变高**。提问框的输入框跟主输入框一样认 `Editor` 的 Size：按 Ctrl+E 后框变高（与主输入框的展开高度一致），再按恢复。`box_height` 要看 Size。

验证：每条用 TestBackend 实际按键确认，必要的测试只补这三条行为。跑 `fmt --check`、`clippy -j2 --all-targets -- -D warnings`、`--test tui`、`--lib tui`。汇报每个提交、实测结果和没验证的部分。
