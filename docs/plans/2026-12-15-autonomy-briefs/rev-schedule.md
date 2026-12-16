设计有修订（来自外部审阅），请按修订后的设计继续 T6。详细内容见 docs/plans/2026-12-15-autonomy.md 末尾"审阅后的修改 → D6 修订"：
定时触发不能走 user_deliver(..., "queue")。那条路径（queue_op）会把 guard.user_paused 置为 false，并执行 history::set_unattended(..., 0)。后果是模型设一个每 10 秒的任务，就能绕过用户的 /cancel 和 [agents].max_unattended_wakes 上限，无限自我唤醒。
改为参照 agent 之间 send 的路径（src/daemon.rs 的 post_queue 和 AgentSend；depth、unattended 计数、user_paused 时进入 retained），把定时任务当作一个来源为 schedule:<id> 的发送方：保留无人值守计数，user_paused 时消息进入 retained，不解除暂停。
验收要再加一条：会话处于 user_paused 时触发定时任务，不会开始新回合。
