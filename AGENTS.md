# 项目开发约束

- 主代理和每位子代理在设计、实现、修复和审阅时都执行 Ponytail full。先追踪实际调用路径，再选能解决问题的最简单方案。
- 方向大致成立就直接做，遇到实际问题再调整。不要把不确定性当作停工或反复询问的理由。
- 禁止防御性编程和过度工程。直接实现主流程，不为假想场景增加分支和兜底逻辑。
- 优先复用现有代码、标准库和成熟的高性能第三方库。不要重新实现通用功能。
- 使用稳定版 Rust，依赖由 Cargo 管理，提交 Cargo.lock。正式发布前不做向后兼容，改动接口时同步更新调用方。
- 只写必要的测试和校验代码，不做重复校验和局部消融。开发时照常编译、运行现有测试、执行格式和静态检查。

## 参考项目

设计和实现前，按相关性对照多个项目的源码，比较它们解决的问题、适用条件和取舍。采用适合 Praxis 的做法，避免照搬上游架构。

- [jcode](https://github.com/1jehuang/jcode)
- [Prime Agent](https://github.com/PrimeIntellect-ai/prime-agent)
- [FreeHand](https://github.com/microsoft/FreeHand)
- [OpenCode](https://github.com/anomalyco/opencode)

## Gotchas

- macOS 使用 `scripts/cargo-slot-macos.sh`，同一时间只跑 1 个 cargo，编译并行度由 Cargo 决定。下列 Linux 脚本和 `-j2` 限制不适用于 macOS。
- 这台 Linux 开发机（6 核、15 GB 内存）同一时间只跑 1 个 cargo，加 `-j2`，测试再加 `-- --test-threads=2`。cargo 一律经 `scripts/cargo-slot.sh`：它只有一个槽位，并把 cargo 放进 6 GB、不用 swap 的 systemd scope。两个 worktree 同时编译曾吃光内存，内核杀掉了负责外网连接的用户服务，机器随后重启（2026-12-16 两次）。
- 新 worktree 只编 `--lib` 跑单测前，先 `scripts/cargo-slot.sh build -j2` 编出 `target/debug/praxis`。sandbox 启动器找不到它时会退回测试二进制本身，模型的程序不会真正运行，等程序副作用的用例（如 `agent::tests::cancelling_a_call_pairs_the_calls_that_never_started`）会一直挂起并占着 cargo 槽位。
- `/tmp` 断电即清空：交接 prompt、审阅 brief、脚本放 `.claude/v040/` 这类项目内目录；worktree 一合并就连 target 一起删（每个 4–7 GB），磁盘写满会死机。
