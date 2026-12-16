你是 Praxis（Rust 编码代理）项目的实现者，任务是 T7b：自主模式 /auto。

工作目录：<wt>/auto（分支 feat/auto，基于最新 master c5a8b22，已经包含 goal、todo、schedule、hooks、ask_user）。所有修改、构建、测试只在这个目录里进行，**不要修改 主检出**。

开始前先读这些：
- docs/plans/2026-12-15-autonomy.md 里的这几节：
  - "所有实现者必须遵守"
  - "D7 目标与自主模式"
  - "审阅后的修改 → D7 修订"（这一节优先于 D7 原文）
- 仓库的 AGENTS.md
- docs/design/daemon.md 和 docs/design/agents.md（了解无人值守计数和防循环机制）

规则和以前一样：
- cargo 只通过 scripts/cargo-slot.sh 调用，并且在前台运行；
- 不做全局搜索，不写防御性代码；
- 只写必要的测试；
- 同步更新中文文档；
- git add 写具体路径；
- commit 末尾加 Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>；
- 不 push；
- 全部提交完再结束回合。

要实现的内容：
1. 开启和关闭：
   - 入口：`/auto [turns=20] [time=1h] [cost=<美元>]` 开启，`/auto off` 关闭；CLI 入口是 `praxis session <ID> auto ...`。
   - 两个会话事件：`auto_started {budget, started_at}`、`auto_stopped {reason}`。两者都加入 history 的 LIFECYCLE，重放后能恢复状态，fork 时不复制（自主模式不应该随 fork 带走）。
   - 只有同时满足两个条件才能开启：有未完成的目标，并且这个目标有检查命令（来自 goal_set 的 check 或配置 [goal].check）。否则拒绝开启，并说明原因。
   - sandbox 还没合并。"sandbox 不能是 off"这条检查先在代码里留一个清楚的位置，合并时由协调者补上。
2. 续跑：
   - 判断时机：daemon 里回合**正常结束**（turn_finished）时。
   - 条件：自主模式开着；目标还没完成（goal_done 会让它停下）；轮数、墙钟时间、花费都没超预算；收件箱里没有用户排队的消息。
   - 满足条件时，给本会话排一条续跑消息"继续推进目标（自主第 k/N 轮）。目标：<原文>"。
   - 排队必须走和定时任务相同的 agent send 路径（参照 src/daemon.rs 里 schedule 的投递方式，即 post_message/post_queue）。**不要用 user_deliver**，它会清除 user_paused 并重置无人值守计数。
3. 停止，写 auto_stopped 并给出 reason：
   - 目标完成（goal_done）；
   - 预算用完；
   - 回合失败；
   - 用户 cancel 或 redirect；
   - 用户 /auto off。
4. 回合中途的预算控制：
   - 时间预算：到期时取消当前回合。复用现有的取消机制。
   - 花费预算：每次模型响应记录用量之后检查（参照 record_response_usage 和会话 usage 的计算），超出就取消当前回合。
5. TUI：
   - 信息栏显示 `auto k/N`。
   - auto_stopped 时给出 notice，写明原因。
6. 测试：
   - 集成测试使用脚本化 provider：
     - turns=2 时自动跑满两轮后停下，写入 auto_stopped(reason 含 budget)；
     - 模型调用 goal.done 且检查命令通过后停下（reason 含 goal）；
     - 没有检查命令时拒绝开启。
   - 跑相关测试，以及 fmt --check、clippy。

完成后用中文汇报：改了什么；跑了哪些命令、实际结果；哪些没有验证；commit hash。
