你是 Praxis（Rust 编码代理）项目的实现者，任务是 T8：支持更多 AGENTS 指令文件。

工作目录：<wt>/agentsmd（分支 feat/agentsmd，基于最新 master）。所有改动、构建和测试只在这个目录里做，**不要修改 主检出**。开始前先阅读 docs/plans/2026-12-15-autonomy.md 里"所有实现者必须遵守"一节，以及仓库里的 AGENTS.md。规则照旧：cargo 只通过 scripts/cargo-slot.sh 调用，并且在前台运行；禁止全局搜索；不做防御性编程；只写必要的测试；同步更新中文文档；git add 必须写具体路径；commit 末尾带 Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>；不要 push；全部提交完再结束回合。

现状：src/context.rs 的 assemble() 只加载两类 AGENTS.md：全局的 <config_dir>/AGENTS.md（默认 ~/.config/praxis），以及项目受信任时 workspace 根目录下的 AGENTS.md。另外 src/skills.rs 已经会读 ~/.agents/skills 和项目的 .agents/skills。

需要做：
1. 全局：在 <config_dir>/AGENTS.md 之外，再加载 ~/.agents/AGENTS.md（scope="global"，kind="agents"）。顺序是 ~/.agents/AGENTS.md 在前，Praxis 自己的 <config_dir>/AGENTS.md 在后，更具体的放后面。HOME 的取法和 src/skills.rs 保持一致。指定了 --config 或 PRAXIS_CONFIG 时，~/.agents/AGENTS.md 照常加载。
2. 项目（仍然只在项目受信任时）：在 AGENTS.md 之后，加载同目录的 AGENTS.local.md（kind="agents-local" 或其他清晰的名字）。这个文件是用户不进 git 的私人项目指令。
3. 文件不存在时，沿用现有 document() 的行为：读成空文本，在 instructions() 里被跳过。路径安全检查沿用 refine::guard 和 plain。
4. /context 和 context report 里能看到新的文档来源。确认 report() 会自动列出它们。
5. 文档：docs/configuration.md 的"文件位置与优先级"，以及 docs/design/core.md 或 SPEC.md 里描述指令文件的地方（用 rg 在 docs 里查 AGENTS.md）。
6. 测试：在已有的 context 或 config 测试里补一个用例，在临时 HOME 和临时 workspace 下放这三个文件，断言 instructions 里按顺序出现。用 scripts/cargo-slot.sh 跑相关测试、fmt --check 和 clippy。

完成后用中文汇报：改了什么；跑了哪些命令、实际结果；没有验证的部分；commit hash。
