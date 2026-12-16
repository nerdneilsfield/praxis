你在交叉审阅里报告的自主模式和 chat 问题，下面几条被采纳了，请你来修。工作目录：<wt>/fix-auto（分支 fix-auto，基于最新 master）。

1. 你的第 1 条：空闲会话上开启 /auto（TUI 或 `praxis session <ID> auto`）后，立即经现有的续跑投递路径排入第一轮"继续推进目标（自主第 1/N 轮）"，不要等用户再发消息。
2. 你的第 2 条：/auto off 或重新 /auto 之后，旧的时间预算线程不能再取消回合。让线程到期时核对 auto 状态仍是同一次启动（started_at 相同且未停止），否则直接退出。
3. 你的第 4 条：同一会话的 auto 续跑不经过 admit_unattended，也不增加无人值守计数；auto 有自己的轮数/时间/花费预算。其他会话和定时任务的唤醒照旧计数。
4. 你的第 5 条：根命令和 chat/grill 子命令合并后同时有 --session 和 --last 时，按用法错误退出。

你的第 3 条（auto 检查用请求配置而非会话配置）已并入正在进行的会话级 sandbox 任务，你这里不要改 prepare_start_auto。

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
