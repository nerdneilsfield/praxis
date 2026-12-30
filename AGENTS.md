# 项目开发约束

- 主代理和每位子代理在设计、实现、修复和审阅时都执行 Ponytail full。先追踪实际调用路径，再选能解决问题的最简单方案。
- 方向大致成立就直接做，遇到实际问题再调整。不要把不确定性当作停工或反复询问的理由。
- 禁止防御性编程和过度工程。直接实现主流程，不为假想场景增加分支和兜底逻辑。
- 优先复用现有代码、标准库和成熟的高性能第三方库。不要重新实现通用功能。
- 使用稳定版 Rust，依赖由 Cargo 管理，提交 Cargo.lock。正式发布前不做向后兼容，改动接口时同步更新调用方。
- 日常开发复用当前工作区、缓存和已有产物，只按需增量编译受影响的模块。禁止全量编译、全量测试、另建隔离目录做构建或测试、试打包和重复打包。
- 默认不跑测试。确有必要时，每次改动只选一个直接相关的用例，不按文件或套件扩跑。只在发布前最后一次检查时允许按需跑一次全量测试，不作为发布前提。

### 命令限制

- 受信任项目由 `.praxis/hooks/fast_dev.py` 在执行前拦截全量构建、宽泛测试、试打包、另设 Cargo 产物目录、清缓存和 `gh run watch`。禁止拆分命令、套脚本或另开会话绕过限制。
- 每次改动最多一个用例，钩子按每轮最多一条测试命令计数。Rust 用本机 `cargo-slot` 脚本，指定 `-p` 和用例全名并加 `-- --exact`。Bun 指定一个文件和 `-t '^用例全名$'`。仅发布前最后一次可在单条测试命令前写 `PRAXIS_FINAL_CHECK=1`，不要导出为环境变量。
- 不新增隔离环境、重复验收或额外审批。方向明确直接完成，简短汇报。

## 参考项目

设计和实现前，按相关性对照多个项目的源码，比较它们解决的问题、适用条件和取舍。采用适合 Praxis 的做法，避免照搬上游架构。

- [jcode](https://github.com/1jehuang/jcode)
- [Prime Agent](https://github.com/PrimeIntellect-ai/prime-agent)
- [FreeHand](https://github.com/microsoft/FreeHand)
- [OpenCode](https://github.com/anomalyco/opencode)

## Gotchas

- macOS 使用 `scripts/cargo-slot-macos.sh`，同一时间只跑 1 个 cargo，编译并行度由 Cargo 决定。下列 Linux 脚本和 `-j2` 限制不适用于 macOS。
- 这台 Linux 开发机（6 核、15 GB 内存）同一时间只跑 1 个 cargo，加 `-j2`，测试再加 `-- --test-threads=2`。cargo 一律经 `scripts/cargo-slot.sh`：它只有一个槽位，并把 cargo 放进 6 GB、不用 swap 的 systemd scope。两个 worktree 同时编译曾吃光内存，内核杀掉了负责外网连接的用户服务，机器随后重启（2026-12-16 两次）。
- 依赖 sandbox 启动器的用例需要 `target/debug/praxis`，缺失时可能挂起。优先复用已有二进制，确需补编时用本机 `cargo-slot` 脚本 `build -p praxis --bin praxis`，Linux 加 `-j2`。
- `/tmp` 断电即清空：交接 prompt、审阅 brief、脚本放 `.claude/v040/` 这类项目内目录；worktree 一合并就连 target 一起删（每个 4–7 GB），磁盘写满会死机。

## 正式发布

- 只发布用户授权的仓库、版本和标签。保留用户改动，不移动或覆盖已有标签，不顺带升级实例。只有明确要求 `push --tags` 时才推全部标签。
- 同步根 `Cargo.toml`、`Cargo.lock`、`web/package.json`、`desktop/package.json` 和配套 Bridge 版本，Relay 继承工作区版本。RPC 有变化时在开发阶段用同一候选二进制生成两仓类型，在 `web/` 执行 `PRAXIS_BIN=/绝对路径/praxis bun run gen:types`，Bridge 按其 `AGENTS.md` 操作。UI 验收只用用户指定的运行中服务，避开真实业务数据。
- **发布开始就把候选分支和全部获授权的正式标签一起推送。** 主仓 `master` 与 Bridge `main` 同时推。主仓在同一提交上用 `git tag -a` 创建 `vX.Y.Z`、`web-vX.Y.Z`、`relay-vX.Y.Z`，Bridge 在自己的提交上创建 `vX.Y.Z`。按授权范围选取。
- **发布阶段不跑测试或额外检查。** CI 只占位，不轮询、不等 CI、不先跑预构建。推完再跟踪发布结果。无需下载验包、比对哈希、逐项核验分发或回读说明。只为安装清单生成一次 `SHA256SUMS`。
- 并行打包 7 份 CLI，已完成的同提交归档直接复用，Desktop 使用对应 CLI。两仓 macOS 仅发布 Apple Silicon。保留按架构划分的 Cargo 缓存、工作区 `sccache`、Web 和镜像层缓存及 ThinLTO。
- 构建期间整理主要变化、升级与备份、迁移或兼容性、配套版本及安装入口。每仓创建 Release 后即用 `gh release edit vX.Y.Z --notes-file <文件>` 更新说明。
- **发布全程不得超过 20 分钟。** 从候选分支推送计时至授权分发任务结束。报告链接、提交、总耗时、最终一轮与标签阶段耗时，若失败或超时指出原因。
