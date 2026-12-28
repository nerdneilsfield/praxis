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

## 正式发布

- 只发布用户授权的仓库和版本。双仓发布时对齐 Praxis `master` 与 `praxis-feishu` `main`。先检查两边的工作树、远端分支和同名标签，保留用户改动。用 `git tag -a` 在已验证的提交上打标签，只推明确指定的标签，禁止移动已有标签、推送全部标签或顺带升级运行实例。
- **发布全程不得超过 20 分钟。** 从候选提交推送计时，直到授权范围内的发布和分发验证完成。并行推进两仓、CI、各平台构建和镜像，遵守上面的本机 Cargo 单槽限制。记录总耗时、最终一轮及标签阶段耗时，超时指出最慢步骤。
- 同步根 `Cargo.toml`、`Cargo.lock`、`web/package.json`、`desktop/package.json`，Relay 继承工作区版本。RPC 有变更时用同一候选二进制在 `web/` 执行 `PRAXIS_BIN=/绝对路径/praxis bun run gen:types`，并在 Bridge 按其 `AGENTS.md` 生成类型、跑集成测试。UI 改动只用用户指定的运行中服务验收，隔离浏览器状态和业务数据。
- 推送候选分支后按完整 SHA 跟踪 `CI` 和 `Release`。`release.yml` 仅在特定路径变更时自动预构建。用 `gh run list --commit <完整SHA>` 确认同一提交没有预构建且 `master` 仍指向该提交后，立即执行 `gh workflow run release.yml --ref master` 与 CI 并行。失败先看具体 job 日志，修复后核对原失败用例。仅在最终提交的 CI、预构建都成功后推主发布标签。
- **优先复用产物。** `package-cli` 从 CI 取 Linux x64 和 Windows 包，从预构建取其他平台包，Desktop 直接使用 CLI 归档。检查 9 个包的来源和摘要。仅改动测试或文档等非构建输入时，沿用 action 的差异和成功任务检查。保留按目标架构划分的 Cargo 依赖缓存、工作区 `sccache`、Web 和镜像层缓存。用日志核实命中，勿清缓存重编或关闭 ThinLTO 换速度。
- 以 `X.Y.Z` 表示版本号。主仓 `vX.Y.Z` 发布 CLI 和 Desktop，`relay-vX.Y.Z`、`web-vX.Y.Z` 分别发布镜像，Bridge 在自己的仓库发 `vX.Y.Z`。完整发布优先让三个主仓标签指向同一已验证提交。若镜像已先发，核对组件输入未变，记录各自提交。
- **发布说明与验收。** 根据上个正式版以来的差异撰写用户可读说明，写清升级与备份、迁移或兼容性、主要变化、配套版本及安装入口。工作流创建 Release 后用 `gh release edit vX.Y.Z --notes-file <文件>` 更新并回读。核对正式版 Latest、14 个安装包及 `SHA256SUMS`、3 个 Homebrew Cask、2 个 Scoop 清单，以及两种镜像的 amd64/arm64 和版本标签与 `latest` 的摘要。双仓另核对 Bridge。报告发布链接、提交、失败或未验证项，清理本轮隔离构建。
