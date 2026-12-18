# Praxis M1 离线回合

设计已确认。依据 [START](../design/starter-kit/START.md) 和 [规格](../design/starter-kit/Praxis-v0.3.md) 第 1、8–11 节。仓库无 Cargo 工程，已有未跟踪 .cw/ 保持原样。仅交付 M1，暂不接 HTTP、配置、history.read、守护进程和 TUI。

## 设计

新建单包 praxis，Rust stable，edition 2024。同步执行，单会话单写者。Cargo 管理 serde_json 和 rusqlite，提交 Cargo.lock，链接系统 SQLite。Bun 与 Bash 由环境提供。

src/lib.rs 导出回合入口和 Provider。src/provider.rs 接受完整请求并返回完整输出项。src/agent.rs 按顺序保留用户消息、全部输出项和匹配 call_id 的字符串化结果。仅执行完整的 execute 参数，无调用且有文本才成功。失败保留已提交事件，不写成功结束。

src/history.rs 仅在 history.db 的 user_version=0 时应用提供的迁移。会话和初始快照同事务写入。事件按会话递增，启动前提交 execution_started，结束用同一 execution_id 记录 call_id 和结果或错误。artifacts 存相对路径与字节数。

src/runtime.rs 每次 execute 启动独立 Bun 进程运行 runtime/worker.mjs，按 JSONL 的 id 应答，日志走 stderr。仅在可信工作区运行。Rust 在指定目录运行 sh，共用文件句柄写 stdout 和 stderr，按当前会话的 outputId 读取，按字面子串和 limit 顺序选行。M1 不引入配置驱动的结果预算和取消接口。

## 顺序、验收与提交

从根目录执行。按顺序完成，逐项检查差异、记录结果并本地提交。恢复时从首个未完成项继续。

|任务与提交范围|依赖|验收|
|---|---|---|
|T1 已通过 turn_smoke 并提交，新增 tests/turn_smoke.rs 先定义行为，再接通上述库、worker、迁移及 Cargo 工程，提交离线回合|无|A1 cargo test --test turn_smoke 用临时工作区和状态目录，按原 fixture 运行，第二次请求恰有一个 c1 结果，解码为 ["praxis"]，最终文本为 praxis。A2 同一测试关闭连接后重开，检查五类事件和递增 seq、执行配对、落盘输出和最终答复。|
|T2 已通过帮助输出并提交，新增 src/main.rs，提交 CLI 入口|T1|A3 cargo run -- --help 输出包版本和用法。|

macOS 实测 A1–A3 通过，turn_smoke 1 passed，帮助显示 praxis 0.1.0，cargo fmt --check 无差异。未在 Linux 实测。
