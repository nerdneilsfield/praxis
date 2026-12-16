你是 Praxis（Rust 编码代理）项目的实现者，任务是：会话级 sandbox 设置（CLI 参数 + TUI slash command）。

工作目录：<wt>/sbx（分支 feat/sandbox-session，基于最新 master，已经包含你写的 plan 模式、自主模式和 sandbox）。所有修改、构建、测试只在这个目录里进行，**不要修改 主检出**。

背景：现在 sandbox 只能在全局 config.toml 的 `[sandbox].mode` 设置，会话创建时记下，/reload 时重新读取。用户要求：
1. CLI 要有参数打开（例如设成 off，相当于 Codex 的 full access）；
2. TUI 要有 slash command 设置权限；
3. 这两者都按会话生效，不改全局配置文件。

要实现的内容（只做这些，不加配置项）：
1. 会话事件 `sandbox_changed {mode}`，mode 取 `read-only | workspace-write | off`，加入 history 的 LIFECYCLE，重放后能恢复；fork 时复制（和 mode_changed 一样）。派生的子会话继承父会话的设置。
2. 有效 sandbox 的计算放在你写 plan 模式时的那个地方（按次执行构造 session config，plan 时强制 read-only）：plan 模式 → read-only；否则会话设置了 sandbox_changed 就用它的 mode；否则用配置里的 `[sandbox].mode`。`network`、`writable_roots`、`approval` 仍取配置。设置变化后，下一次执行时解释器按新策略重建（和 plan 切换相同的机制）。
3. 控制操作 `ControlOp::SetSandbox(mode)`，经 control/apply 发出，回合进行中也允许（走和 SetMode 相同的路径）。下一次模型请求末尾追加一条 note，告诉模型 sandbox 变成了什么。
4. 安全边界（用户已决定）：通过 `praxis --remote` 连上来的客户端和本机一样可以任意设置；带 `origin` 的远程渠道请求（飞书等经 bridge 进来的）一律拒绝 SetSandbox，不论放宽还是收紧。模型自己（Python 的 praxis.session(...).control 等路径）也不能改本会话或其他会话的 sandbox，同样要拒绝。
5. CLI：
   - 全局选项 `--sandbox <MODE>`，对这条命令新建的会话生效（TUI 启动的新会话、`praxis exec`、`praxis chat`）。实现上：会话创建后立即写入 sandbox_changed。
   - `praxis session <ID> sandbox <MODE>` 修改已有会话。
6. TUI：`/sandbox` 不带参数时打开选择框（复用现有 picker，三个选项，标出当前值）；`/sandbox <mode>` 直接设置。信息栏在有效模式为 off 时显示醒目的 `sandbox off`，read-only 时显示 `read-only`，默认 workspace-write 不显示。
7. 自主模式里"sandbox 为 off 时拒绝开启"的检查改为看会话的有效 sandbox（src/agent.rs prepare_start_auto）。
8. 测试（尽量少）：
   - 集成测试：`SetSandbox(off)` 后同一会话的下一次执行能写工作区外的文件（例如 $HOME 下的临时路径或 /dev/shm）；`SetSandbox(read-only)` 后写工作区失败。
   - 带 origin 的 SetSandbox 被拒绝。
   - 跑相关测试，以及 fmt --check、clippy -D warnings。
9. 同步更新中文文档：docs/configuration.md（[sandbox] 一节说明会话级覆盖）、docs/cli-and-tui.md、docs/design/core.md 的 sandbox 一节、事件表。

规则和以前一样：
- cargo 只通过 scripts/cargo-slot.sh 调用，并且在前台运行，不要放后台后结束回合；
- 不做全局搜索（不要 find /、find ~、对家目录 grep -r），不读 ~/.config/praxis、shell 历史和密钥；
- 能用成熟开源库就不手写；不写防御性代码，不过度工程化；只写必要的测试；
- git add 写具体路径；commit 末尾加 Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>；不 push；
- 全部提交完再结束回合。

完成后用中文汇报：改了什么；跑了哪些命令、实际结果；哪些没有验证；commit hash。
