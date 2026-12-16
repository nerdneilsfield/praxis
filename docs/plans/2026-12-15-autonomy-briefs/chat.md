你是 Praxis（Rust 编码代理）项目的实现者，任务是 T9：quick chat。

工作目录：<wt>/chat（分支 feat/chat，基于最新 master）。所有改动、构建和测试只在这个目录里做，**不要修改 主检出**。开始前先阅读 docs/plans/2026-12-15-autonomy.md 里"所有实现者必须遵守"一节，以及仓库里的 AGENTS.md、docs/cli-and-tui.md、docs/design/tui.md（两种屏幕模式：全屏和 inline）。规则照旧：cargo 只通过 scripts/cargo-slot.sh 调用，并且在前台运行；禁止全局搜索；不做防御性编程；只写必要的测试；同步更新中文文档；git add 必须写具体路径；commit 末尾带 Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>；不要 push；全部提交完再结束回合。

用户需求原话："有一个叫 Chat 的模式，我通过 CLI 直接发一个问题，它能触发一个 inline 的 agent 去回答我的问题，我可以接着在下面询问它。相当于快速触发，不用先打开再输入，相当于 quick chat。"

设计：
1. 新子命令 praxis chat [启动选项] [<QUESTION>...]。启动选项包括 --session、--last、--model、--effort、--base-url，写在 chat 前面或后面都可以。
2. 不管配置 [tui] fullscreen 是什么，chat 一律用 inline 模式：不进 alternate screen，对话留在终端的 scrollback 里。用户在下面的输入框里继续追问，/quit 或 Ctrl+D 退出，退出后对话仍留在终端里。
3. 不带 --session 或 --last 时开一个新会话，只有这一个标签页，不恢复上次 TUI 的标签页（看 src/main.rs 里 tabs_dir 和 run_tui，以及 src/tui/driver.rs 的 restore）。带 --session 或 --last 时继续那个会话。
4. 有 QUESTION 时，作为首条消息立即发出；没有时只打开 inline 输入框。
5. 复用现有路径：src/main.rs 的 cli() 里，Action::Grill 已经实现了"合并 chat 前后的启动选项，再把首条消息交给 TUI"。把 grill 和 chat 共用的部分合成一处，不要复制一份。WorkerConfig.fullscreen 已经存在，直接传 false 即可。
6. 文档：docs/cli-and-tui.md 的 CLI 命令表和 TUI 屏幕模式一节，加上 praxis chat。
7. 测试：参照 tests/tui/ 下已有的 pty 测试（用脚本化的 provider 和真实的 daemon），写一个测试：`praxis chat 你好` 启动后不进 alternate screen（输出里没有 \x1b[?1049h），首条消息得到回答后，再输入一条追问也能得到回答。用 scripts/cargo-slot.sh 跑相关测试、fmt --check 和 clippy。

完成后用中文汇报：改了什么；跑了哪些命令、实际结果；没有验证的部分；commit hash。
