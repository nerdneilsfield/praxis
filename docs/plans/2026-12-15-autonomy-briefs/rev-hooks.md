设计有修订（来自外部审阅），请按修订后的设计继续 T5。详细内容见 docs/plans/2026-12-15-autonomy.md 末尾"审阅后的修改 → D5 修订"：
1. 删除 after_execution 事件里的 changed 字段。撤销快照是按回合算的，不按执行算，改动大时还会被禁用。hook 需要改动列表时，自己跑 git diff --name-only。
2. 删除 session_start 事件。那时没有回合，也没有宿主通道。
3. turn_end：命令 hook 退出码为 2，或 Python hook 返回 {"block": reason} 时，回合不结束，reason 作为 note 交给模型继续做（参照 src/agent.rs converse 里 close_or_drain 收到 steer 后继续的写法）。其他情况下，输出只写成事件展示给用户，不交给模型。
4. praxis.* 只在 before_execution 和 after_execution 两类 hook 里可用，因为只有这时宿主通道存在。turn_end hook 不提供 PRAXIS_HOST。
另外，sandbox 那边正在把宿主通道从 socket 路径改成继承的 fd（PRAXIS_HOST=fd:<n>）。你这边让 hook 进程继承解释器执行时同一套 PRAXIS_HOST 环境即可，合并时由协调者统一调整。
