设计有修订（来自外部审阅），请按修订后的设计继续 T4a。详细内容见 docs/plans/2026-12-15-autonomy.md 末尾"审阅后的修改 → D4 修订"，其中 todo 相关的有两点：
1. 用户在回合进行中修改 todo：现有的 control 操作在 guard.working 时会返回 Busy，而且 Session::resume 需要的会话锁这时被回合持有。所以回合进行中，用户的修改要走收件箱，做成一种和 steer 同路径的待办条目（参照 src/daemon.rs 的 steer_op，以及 src/agent.rs 的 drain_steers/append_steers）。由正在运行的回合在下一次模型请求前写入 todo_updated，并追加 note。会话空闲时直接用 control 写入。
2. fork 要复制当前的 todo 状态。History::fork 现在只复制已完结回合和少数几种事件，见 src/history.rs。
plan 模式仍然不在你的范围内。
