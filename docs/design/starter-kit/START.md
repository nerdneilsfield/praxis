# Praxis 实施入口

请阅读 Praxis-v0.3.md 第 1、8、9、10、11 节，首先只实现 M1。若目标仓库已有工程，请将本目录作为参考资料，不要覆盖已有配置。将 fixtures/turn_smoke.json 作为模型适配器的两条预设响应。worker.jsonl 展示单独的 pwd 通信示例，不是测试期望值。数据库仅在 user_version 为 0 时按 migrations/001.sql、002.sql 顺序初始化当前 schema，不升级旧库。runtime/praxis.d.ts 是最终接口声明，M1 暂不要求 history.read。

请实现真实的 JavaScript 和 shell 调用，检查第二次请求中的工具结果以及重新打开数据库后的事件。执行 cargo test --test turn_smoke、cargo run -- --help 和 cargo fmt --check，提交变更清单、测试结果和未完成项。无需请求付费模型。
