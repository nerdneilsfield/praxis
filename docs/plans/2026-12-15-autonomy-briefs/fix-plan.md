你在交叉审阅里报告的 plan/todo/提问问题，6 条都被采纳了，请你来修。工作目录：<wt>/fix-plan（分支 fix-plan，基于最新 master）。

1. 你的第 1 条：回合中途用户改的 todo 和 mode 在回合失败、取消或 redirect 时不能丢。设计（docs/plans/2026-12-15-autonomy.md 的"D4 修订"）要求回合中途的修改走收件箱、由回合在下一次模型请求前写入，保留这个时机；修法是在 close、redirect 等清空 steers 的地方，先把尚未写入的 todo/mode 修改落盘（写 todo_updated / mode_changed 并广播），而不是直接丢弃。如果你读代码后认为直接在 queue_user_todo/queue_user_mode 落盘更简单且不破坏 D4 修订的意图，说明理由后再做。
2. 你的第 2 条：PLAN_RULES 不再永久追加到跨轮复用的 input，只在构造当次请求时附在末尾；切回 build 后不再出现。
3. 你的第 3 条：Request::PlanPropose 改为和 UserAsk 一样在子线程等待回答，不阻塞宿主请求循环；去掉重复的 ask/gone/declined 代码。
4. 你的第 4 条：带 --session 或 --last 且有首条消息时误弹登录、消息丢失。先实际复现（例如 praxis --session <ID> "hi" 或对应的集成测试），复现了再修。
5. 你的第 5 条：TUI /todo 新增条目不再自己分配 id，交给服务端 next_todo_id。
6. 你的第 6 条：praxis session <ID> todo set 不再拉取整段历史。

规则：
- 只在分配给你的 worktree 里改文件、跑命令，不要修改主检出 主检出。
- cargo 一律通过 `scripts/cargo-slot.sh` 在前台调用（参数同 cargo，例如 `scripts/cargo-slot.sh test -j2 --test rpc -- --test-threads=2`），不要放后台后结束回合。
- 每个 bug 先复现（写一个失败的测试或实际运行看到错误），再修，再确认失败消失。复现不出来的就别修，在汇报里说明。
- 不做全局搜索（不要 find /、find ~、对家目录 grep -r），不读 ~/.config/praxis、shell 历史和密钥。
- 能用成熟开源库就不手写；不写防御性代码，不过度工程化，只做下面列出的修复，不顺手重构。
- 只写必要的测试；文档描述了被修改的行为时同步更新中文文档。
- git add 写具体路径；每条修复单独提交，commit 末尾加 Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>；不 push。
- 全部提交完、跑过相关测试和 `scripts/cargo-slot.sh fmt --check`、`scripts/cargo-slot.sh clippy -j2 --all-targets -- -D warnings` 后再结束回合。
完成后用中文汇报：每条修了什么、怎么复现和验证的、实际结果、没修或没验证的原因、commit hash。
