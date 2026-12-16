你是 Praxis（Rust 编码代理）项目的实现者，任务是 T4b：plan 模式。

工作目录：<wt>/plan（分支 feat/plan，基于最新 master c6adb3e，已经包含 sandbox、todo、goal、hooks、ask_user、技能目录预算）。所有修改、构建、测试只在这个目录里进行，**不要修改 主检出**。

开始前先读这些：
- docs/plans/2026-12-15-autonomy.md 里的这几节：
  - "所有实现者必须遵守"
  - "D4 Todo 与 plan 模式"里 plan 模式那部分
  - "审阅后的修改 → D4 修订"（这一节优先于 D4 原文）
  - D1（ask_user 的问题模型）和 D2（sandbox）
- 仓库的 AGENTS.md
- 你之前实现 todo 时用过的 inbox、note、fork 路径（src/agent.rs、src/daemon.rs、src/history.rs）

规则和以前一样：
- cargo 只通过 scripts/cargo-slot.sh 调用，并且在前台运行，不要放后台后结束回合；
- 不做全局搜索（不要 find /、find ~、对家目录 grep -r），不读 ~/.config/praxis、shell 历史和密钥；
- 能用成熟开源库就不手写；
- 不写防御性代码，不过度工程化；
- 只写必要的测试；
- 同步更新中文文档；
- git add 写具体路径；
- commit 末尾加 Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>；
- 不 push；
- 全部提交完再结束回合。

要实现的内容：
1. 模式状态：会话事件 `mode_changed {mode: "build" | "plan"}`，加入 history 的 LIFECYCLE，重放后能恢复；fork 时复制（D4 修订已写明）。派生的子会话继承 plan。
2. plan 模式下 sandbox 强制 read-only（复用 sandbox 现有的模式，不新增配置项）。模式切换后，下一次执行时解释器按新策略重建。
3. plan 规则用末尾 note 注入，不放进系统提示：只读调研，用 `praxis.todo.set` 写步骤，最后调用 `praxis.plan.propose(summary)`。
4. `praxis.plan.propose(summary)`：经 ask_user 的同一套问题机制打开一个问题，三个选项"批准并执行 / 继续修改 / 留在 plan"。
   - 选"批准并执行"：立即切到 build（写 mode_changed），返回"已批准，开始执行"，模型在同一个回合里继续。
   - 其他选项：把用户的选择和自由文本返回给模型。
   - 不在 plan 模式下调用时直接报错。
5. 用户入口：TUI `/plan` 切换模式（回合进行中走和 todo 相同的 inbox 路径）；CLI 走 control；`praxis.mode` 在 Python 里可读。信息栏显示 `plan`。
6. 测试（脚本化 provider 的集成测试，尽量少）：
   - plan 模式下写工作区文件失败；
   - propose 选"批准并执行"后，同一回合内的下一次执行可以写文件。
   - 跑相关测试，以及 fmt --check、clippy -D warnings。

完成后用中文汇报：改了什么；跑了哪些命令、实际结果；哪些没有验证；commit hash。
