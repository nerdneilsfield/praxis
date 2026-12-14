# Praxis 起点

[总规范](../SPEC.md) 描述项目方向。[初版设计](Praxis-v0.3.md) 记录最早的执行循环。

用 `fixtures/turn_smoke.json` 里的两条响应可以离线跑完整个回合。模型先发出程序，Bun 调用 shell，Rust 保存输出并将结果放进下一次请求。第二条响应给出最终答复。
