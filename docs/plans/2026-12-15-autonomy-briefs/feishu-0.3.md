# praxis-feishu 跟进 Praxis 0.3.0

仓库：`/opt/dengqi/Source/langs/typescript/praxis-feishu`（独立仓库，分支 `main`，与 `origin/main` 同步）。直接在 `main` 上提交，不要 push、不要打 tag，发版由主代理做。先读该仓库的 `AGENTS.md` 并照做（它有自己的 Counterweight 规则）。

额外规则：

- 不要对整个文件系统或家目录做全局搜索，只在这个仓库和 praxis 仓库（`/opt/dengqi/Source/langs/rust/praxis`）里查。
- 凡是有成熟开源库的功能用库，不要手写；飞书卡片和回调用仓库已依赖的 `@larksuite/channel`，用法先看 `node_modules/@larksuite/channel` 的类型和文档，飞书 Card JSON 2.0 组件（`form`、`select_static`、`multi_select_static`、`input`）的字段用 context7 或官方文档确认，不要凭记忆。
- 不做防御性编程，不为假想场景加分支。`git add` 只加具体路径。

## 现状

- 主代理已用 0.3.0 的二进制重新生成了 `server/rpc-types.ts`（未提交）：`PRAXIS=/opt/dengqi/Source/langs/rust/praxis/target/debug/praxis npm run generate:types`。`npm run typecheck` 现在只剩 `test/session.test.ts` 的事件夹具缺 `project` 字段。
- 真实 daemon 测试：`PRAXIS_BIN=/opt/dengqi/Source/langs/rust/praxis/target/debug/praxis npm test`。

## 要做的

1. **类型和夹具**：提交新生成的 `rpc-types.ts`，补测试夹具的 `project`。
2. **按决定类型处理 `decision_opened`**（`server/session.ts:138`、`server/cards.ts:55`）。现在一律当"确认写入"。0.3.0 的 `kind` 有三种，载荷见 praxis 的 `docs/design/daemon.md:82-84`、`docs/design/python.md:154`：
   - `write`（refine、distill、revert）：保持现状。
   - `escalate`：模型请求在 sandbox 外运行一段程序。`summary` 是模型给的理由，`diff` 是完整程序源码。卡片标题写明"在 sandbox 外运行"，展示理由和程序（截断），按钮"允许运行"/"拒绝"。daemon 允许有 `Decide` 权限的远程渠道回答它，bridge 不另加限制。
   - `question`（`praxis.ask_user`、`plan.propose`、`/grill`）：载荷带 `questions`，每项 `{question, header?, options?: [{label, description?}], multi}`。用飞书表单卡片逐题作答：有选项的题单选或多选，并给一个"其他"自由输入；没有 `options` 的题是多行文本输入。提交后调 `decision/answer`，`accepted: true`，`answers` 与题目一一对应，每项 `{choices: [label...], text: string | null}`。另给"拒绝回答"按钮，`accepted: false`。注意 3 秒回调期限和 `channel.ts` 的卡片值校验（owner 与私聊检查不能放松）。
   - `decision_resolved` 和本端回答后更新卡片的文字按类型区分（例如"已允许运行""已回答""已拒绝"）。
3. **版本和安装说明**：`package.json` 的 `version` 改成 `0.3.0`。README 和 `docs/zh-CN/README.md` 加安装方式：`npm install -g https://github.com/nerdneilsfield/praxis-feishu/releases/latest/download/praxis-feishu.tgz`，以及装指定版本的 `.../releases/download/v<版本>/praxis-feishu-<版本>.tgz`。`.github/workflows/release.yml` 已经会在推 `v*` 标签时上传这两个文件，核对它与 `test/release.test.ts` 一致即可，不需要改就不改。
4. 0.3.0 里其他与 bridge 相关的协议变化（看 praxis `git log v0.2.0..v0.3.0 -- src/rpc docs/design/rpc.md docs/design/bridge.md`），只处理会让 bridge 出错的；新功能不要顺手加，列在汇报里。

## 验证和汇报

- `npm run typecheck`、`npm test`（带 `PRAXIS_BIN`，真实 daemon 测试要跑到）、`npm run build`、`npm pack --dry-run`。
- 为 `question` 和 `escalate` 各补一个必要的测试：卡片内容、提交后发出的 `decision/answer` 参数。能在 `test/daemon-bridge.test.ts` 里用真实 daemon 走一遍 question 决定最好。
- 汇报每个提交、跑了什么、结果、没验证的部分（例如真实飞书客户端上的表单渲染）。
