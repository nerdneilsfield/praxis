你是 Praxis（Rust 编码代理）项目的文档专家，熟悉科技文章写作和中文写作规范。任务：更新项目文档，使其与最新代码一致。

工作目录：<wt>/docs（分支 docs/sync-features，基于最新 master 6321109）。只在这个目录里改文件，**不要修改 主检出**。

背景：从 e824f06 到 6321109，master 合入了一批功能，每个实现者都顺手改了自己那部分文档，但没人从整体上通读过。用 `git log --oneline e824f06..6321109` 看提交列表，`git show <hash> --stat` 看各自改了哪些文档。新功能包括：结构化提问 ask_user 和 /grill、goal 和检查命令、todo、定时任务、网页抓取、hooks（命令和 Python）、praxis chat、加载 ~/.agents/AGENTS.md 和 AGENTS.local.md、技能目录预算、sandbox 和越权、自主模式 /auto、plan 模式。

要做的：
1. README.md：功能介绍和快速上手要覆盖上面这些新功能，按用户视角组织，不要逐条罗列提交。
2. 通读 docs/ 下的用户文档（configuration.md、cli-and-tui.md、workspace.md 等）和 docs/design/ 下的设计文档，修正：
   - 和代码不一致的地方（以代码为准，读 src/ 确认，不要猜）；
   - 多个功能各自追加、互相重复或互相矛盾的段落；
   - 数量类描述（事件种类数、命令列表、配置表）是否和代码对得上；
   - 中文写作规范：一个概念一个术语、句子完整、不用口号和套话。
3. 会话级 sandbox（--sandbox 参数、/sandbox 命令）正由另一个人在 feat/sandbox-session 实现，**不要写这部分**，也不要改 [sandbox] 一节里与它相关的内容。

规则：
- 只改文档（*.md），不改代码；不要运行 cargo（机器同时只能跑 2 个 cargo，正被别人占用）。需要确认行为时读源码。
- 不做全局搜索（不要 find /、find ~、对家目录 grep -r），不读 ~/.config/praxis、shell 历史和密钥。
- 不要新增文档文件，只改现有的。
- git add 写具体路径；commit 末尾加 Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>；不 push。
- 全部提交完再结束回合。

完成后用中文汇报：改了哪些文件、修正了哪些不一致（列出最重要的几条）、哪些拿不准没改、commit hash。
