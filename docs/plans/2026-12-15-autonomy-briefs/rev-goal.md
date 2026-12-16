设计有修订（来自外部审阅），请按修订后的设计继续 T7a。详细内容见 docs/plans/2026-12-15-autonomy.md 末尾"审阅后的修改 → D7 修订"：
1. 模型不能修改检查命令。Python 的 praxis.goal.set(text) 不提供 check 参数；检查命令只能来自用户的 /goal --check "…" <text>、CLI，或配置 [goal].check。否则模型可以在检查失败后把 check 改成 true，再调用 done。
2. CLI 入口放在 praxis session <ID> goal …，参照 docs/design/cli.md 里会话子命令的写法。
3. goal_set、goal_done、goal_cleared 加入 history 的 LIFECYCLE 事件，让 TUI 和 watch 能看到（见 src/history.rs）。
4. fork 要复制当前的 goal 状态。History::fork 现在只复制已完结回合和少数几种事件。
5. 检查命令在 goal.done 这次执行的期限内运行，受 [execution].timeout_ms 约束，这一点写进文档。
