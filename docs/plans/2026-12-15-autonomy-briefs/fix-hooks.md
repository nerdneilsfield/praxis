（发给做 hooks/goal/AGENTS 审阅的 Claude 子代理，工作目录 <wt>/fix-hooks，分支 fix-hooks。规则同 fix-sandbox.md。）

要修的：
1. ~/.agents/AGENTS.md 是 symlink 或硬链接时会话建不起来：这个全局文件直接读入，不经过 refine::guard / refine::plain。
2. after_execution 的 note 插在多个工具输出之间：把 flush_notes 挪到 planned 循环之后，和 deferred_notes 放在一起。
3. before_execution 没有 Block 时，把 Note 推进 self.notes（和 hook_notes 一样），!sh/!py 路径按文档写成 hook_output 事件。
4 + 7. run_goal_check 改为复用 hooks::run（加超时参数，检查命令 10 分钟、hook 60 秒），删掉重复代码。检查命令的输出保留末尾，截断时带标记。期限仍跟随本次执行的 cancellation（受 [execution].timeout_ms 约束）。
5. 目标 note 附上当前 todo，没有 todo 时不附。
6. 把 before_execution hook 移到越权审批之前，hook 阻止的程序不再询问越权。
