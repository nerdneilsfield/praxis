# 开源 Bot 调研：从手机派活，回到原对话看结果

2026-12-26 · 面向 Praxis Bots、Daemon 和 Bridge 的设计与实现者

建议先让用户在发起派活的那条消息旁看清发给了谁、现在等谁、结果在哪里。OpenMausBot 提供了委派状态和外发内容的例子，Pi Roam 展示了如何区分人的待办与会话间的收信权限，jcode 则给出了单聊回执的最小实现。对 Praxis 来说，最容易误导用户的是把一次成功投递显示成任务完成。

## 名称核实

| 用户用词 | 最可能的对应 | 证据和边界 |
| --- | --- | --- |
| maus bot | **OpenMausBot**，也可能特指其中的默认助手 **MausBot** | [项目自述](https://github.com/milind-soni/OpenMausBot/blob/0dba7ae70ec8678c2b5a1054c0fa2e8b5973411f/README.md#L3-L13) 明列别名 MausBot、旧名 OpenGrokBot，与 Manus 等产品无隶属关系。[默认助手协议](https://github.com/milind-soni/OpenMausBot/blob/0dba7ae70ec8678c2b5a1054c0fa2e8b5973411f/packages/phone-protocol/src/default-bot.ts#L4-L35) 又把 `MausBot` 用作默认名称，以 `defaultBot` 标记身份。谈侧栏和团队时可指整个应用，谈每个人的首个助手时可指这一个角色。仅凭拼写无法区分两者，没有依据改写为 Manus。 |
| pi roam | **Pi Roam**，Earendil 的 `pi` 仓库下的 `apps/roam` | [包清单](https://github.com/earendil-works/pi/blob/32ce1851c8520a089e300bfad3570d29b02f0fe4/apps/roam/package.json#L1-L10) 同时给出 `@earendil-works/pi-roam`、仓库和子目录。[命令说明](https://github.com/earendil-works/pi/blob/32ce1851c8520a089e300bfad3570d29b02f0fe4/apps/roam/README.md#L1-L18) 说明 `pi-roam` 运行个人服务器，每个会话有独立 worker。这里比较的是它的内置插件，未把 Pi CLI 的全部功能归给 Roam，也未把它当成独立的 Telegram Bot。 |

以上对应均有一手命名证据，用户没有给出原始链接，无法确认其看到的具体版本。下文链接锁定本次读取的 Git 提交。OpenMausBot 的[许可说明](https://github.com/milind-soni/OpenMausBot/blob/0dba7ae70ec8678c2b5a1054c0fa2e8b5973411f/LICENSING.md#L1-L16) 单列 `enterprise/`，本文只分析该目录之外的代码。文中交互根据源码推导，未运行上游应用或测试。

## OpenMausBot 如何让用户跟进一件委派

### 从个人助手到执行对话

默认助手可改名，隐藏侧栏入口后仍能工作。Team Cloud 的[主对话归属逻辑](https://github.com/milind-soni/OpenMausBot/blob/0dba7ae70ec8678c2b5a1054c0fa2e8b5973411f/server/host/mausbot-own-chat.ts#L14-L29) 读取默认助手对应的成员，为尚未登记发起人的主对话写入成员标识，并把旧笔记移到该成员可见的层。这里有三个独立操作，分别是隐藏入口、改变对话可见范围和停止工作。Praxis 若提供常用 Bot 或首屏引导，按会话 ID 记住选择即可。不要靠名称识别特殊角色，也不要因用户关闭入口而自动撤销信任或取消任务。

用户把工作交给另一个 Bot 后，发起对话的 `Sent to` 行和执行对话都能显示同一项工作的状态。[服务端状态计算](https://github.com/milind-soni/OpenMausBot/blob/0dba7ae70ec8678c2b5a1054c0fa2e8b5973411f/server/host/handoff-status.ts#L40-L78) 与[只读状态组件](https://github.com/milind-soni/OpenMausBot/blob/0dba7ae70ec8678c2b5a1054c0fa2e8b5973411f/src/components/HandoffStatusChip.tsx#L6-L42) 分工明确。组件只负责显示，不从最后一段聊天文本猜测结果。

| 执行记录 | 原对话显示什么 | 对 Praxis 的启发 |
| --- | --- | --- |
| `queued` 或正在恢复 | `claimed`，恢复时另带 `recovering` | Praxis 可直接写“已排队”，避免让人以为已有执行结果。 |
| `waiting`，有问题或卡片 | 等某个人，未指定姓名时提示等你 | 只有当前用户能处理的项才计入待办。 |
| `waiting`，只等下游 Bot | 显示前两个 Bot 名和余数。没有明确等待对象时显示工作中 | 用户无需操作时不催促，未知状态也不凭空添加审批按钮。 |
| 完成、失败或取消 | 完成单列，取消并入失败并可带停止标志。私人任务省略失败原因 | Praxis 可把用户主动停止单列。跨权限边界只显示允许公开的状态，错误详情留在执行对话。 |

### 从 Telegram 发问到收到结果

1. **绑定身份。** [接收入口](https://github.com/milind-soni/OpenMausBot/blob/0dba7ae70ec8678c2b5a1054c0fa2e8b5973411f/server/telegram.ts#L96-L141) 在私聊用 `/start` 携带限时随机值，返回六位码供用户填回应用。群组 `/link` 同时检查已绑定成员、应用管理权和 Telegram 群管理员身份。路由区分群与话题，成功提示明确告知群内所有人都能看到答复。发问资格与答复受众不同。
2. **连续追问。** [命令和提交](https://github.com/milind-soni/OpenMausBot/blob/0dba7ae70ec8678c2b5a1054c0fa2e8b5973411f/server/telegram.ts#L145-L201) 让 `/status` 区分空闲、处理中、需回应用继续。有待处理项时拒绝 `/new`，空闲时解除当前线程关联。下一条消息才建新对话。每条路由已有 8 个待处理项时拒收。提交前保存请求 ID 和发起人，启动失败则移除该项并提示重试。
3. **选择能外发的内容。** [回复选择器](https://github.com/milind-soni/OpenMausBot/blob/0dba7ae70ec8678c2b5a1054c0fa2e8b5973411f/server/host/telegram-reply.ts#L8-L39) 排除工具、卡片、草稿和其他线程的消息。运行中仅在允许预览且未排队、未委派等条件下取关联文本。完成后优先找同一请求的终态文本，兼容旧记录时以接下来的普通用户消息为界。合并进其他待处理请求的消息可标为 `joined`。
4. **按序回传。** [发送循环](https://github.com/milind-soni/OpenMausBot/blob/0dba7ae70ec8678c2b5a1054c0fa2e8b5973411f/server/telegram-delivery.ts#L36-L102) 处理队首时重查成员与路由，委派中显示协调提示，等人时记录 `notified` 避免反复催促。`joined` 不另发正文。长回复逐段发送并保存进度。发送成功与本地保存之间仍有时间差，不能据此承诺断线后绝不会重复。

**Praxis 取舍。** 保留[现有 Bridge 约定](../design/bridge.md#从渠道选择-bot)的 Telegram 私聊和发送者校验。群组接入还要解决话题绑定、成员撤权和结果受众，当前无需引入。借用一次提醒与父对话汇总，避免默认转发执行 Chat 的工具输出。两个产品的 `/new` 语义也不同，Praxis 在工作区创建普通 Chat，全局 Bot 要先切回项目。切换后明确显示目标和范围，避免用户误以为还在和原 Bot 说话。

## Pi Roam 把两种收件箱分开

### 会话能否主动联系另一个会话

[会话设置](https://github.com/earendil-works/pi/blob/32ce1851c8520a089e300bfad3570d29b02f0fe4/apps/roam/plugins/agent-to-agent/inbox-setting.tsx#L1-L53) 给出开放和仅限回复两个选项。[规则函数](https://github.com/earendil-works/pi/blob/32ce1851c8520a089e300bfad3570d29b02f0fe4/apps/roam/plugins/agent-to-agent/rules.ts#L71-L86) 先排除自己和已经不可用的会话。主动联系要求目标也启用了相应能力，通常还要求双方在同一个通信范围内且对方开放收信。目标侧管理员有例外。主动联系条件不满足时，已有回复额度只允许 `send`，不能借此执行 `stop` 或读取答复。这里的 network 指生效的插件实例所界定的范围。

[隐私切换](https://github.com/earendil-works/pi/blob/32ce1851c8520a089e300bfad3570d29b02f0fe4/apps/roam/plugins/agent-to-agent/rules.ts#L117-L128) 把设置与当时是否私有一起保存。普通会话改成私有后，旧的开放设置不再匹配，默认仅收回复。若期间没有重设，切回时旧设置再次生效。对 Praxis 而言，允许目标汇报一次结果并不意味着它获得了反向派活权。若未来需要限制陌生会话主动联系，应保留既有工作区检查，在其允许的范围内再收紧权限。

[实际发送路径](https://github.com/earendil-works/pi/blob/32ce1851c8520a089e300bfad3570d29b02f0fe4/apps/roam/plugins/agent-to-agent/broker.ts#L83-L137) 用来源会话与工具调用 ID 组成请求键，先查已知结果。目标忙时默认 `followUp`，显式指定才 `steer`。受限回复先扣额度并登记待确认，明确未发出或遭目标拒绝时退还。若确认丢失，返回结果未知并保留已扣额度。代价是可能损失一次回复机会，收益是避免一次不确定的投递触发第二份工作。

### 当前用户还有什么要处理

[待办数据读取](https://github.com/earendil-works/pi/blob/32ce1851c8520a089e300bfad3570d29b02f0fe4/apps/roam/plugins/coding/inbox-data.ts#L42-L111) 订阅版本变化，待处理页取 `actionablePage`，历史页取已关闭项。连接、身份或版本变化后，旧计数不能直接沿用。读取失败与计数为零分开表示。[上游用例](https://github.com/earendil-works/pi/blob/32ce1851c8520a089e300bfad3570d29b02f0fe4/apps/roam/test/things/request-inbox.test.ts#L356-L418) 还覆盖分页跳过无资格项目和失去记录读取权限时隐藏链接。

例如手机点了拒绝，桌面又先答复同一请求。[拒绝处理](https://github.com/earendil-works/pi/blob/32ce1851c8520a089e300bfad3570d29b02f0fe4/apps/roam/plugins/coding/inbox-declines.tsx#L8-L54) 给手机用户 5 秒撤销，期满后重读请求。若已有结果、本人已答或已拒绝，就结束本地操作。若仍有权答复，才发送拒绝。断线或缺少权限会显示失败。此处的延迟只用于这条拒绝路径，不能推论所有审批都有撤销期。

**Praxis 取舍。** 先复用 Daemon 对同一决定只接受一次答复的机制。用户从旧卡片进入时显示“已处理或已失效”，以服务端记录刷新，不猜测谁批准了什么。暂不引入投票、插件通信范围或固定 5 秒等待。用户需要的是待办列表和原会话对同一决定显示一致结果。

## jcode 对照：单聊回执能简化到什么程度

[jcode 的 Telegram 循环](https://github.com/1jehuang/jcode/blob/c2d2a8be4c161ed7fbd450a2faa14650d0debb1a/crates/jcode-app-core/src/channel.rs#L198-L270) 按配置的聊天 ID 筛选文本。普通消息交给 `inject_message`，回执区分已送入活跃会话和已排队唤醒。含 `req_` 标识的文本进入审批分支，写入成功后回显请求 ID 与处理结果。

回执值得借鉴，文本判定不宜照搬。[解析函数](https://github.com/1jehuang/jcode/blob/c2d2a8be4c161ed7fbd450a2faa14650d0debb1a/crates/jcode-notify-email/src/lib.rs#L149-L179) 对首行做子串匹配，命中肯定词且未命中否定词即视为同意。按该函数静态推演，`book req_123` 中的 `ok` 就会命中。这里只说明解析函数的行为，不能推断任意请求都会生效。Praxis 应保留带明确决定 ID 的结构化操作，普通聊天文字继续作为消息处理。

## 映射到 Praxis 的实现顺序

下表左列是工作区中读到的调用路径，右列是建议。Bridge 行依据协议文档，未对外部适配器做运行验证。

| 现有依据 | 建议的最小改动及验证场景 |
| --- | --- |
| [Bot 创建与修改](../../src/rpc/handlers.rs#L762-L819)沿用会话模型。[Web 列表](../../web/src/features/bots/BotsView.tsx#L32-L75)按范围和目录筛选，链接使用会话 ID。 | **先确认发给谁。** 在派活回执中显示目标 Chat 与工作区。遇到两个同名 Chat，用户能从目录和链接辨别。切换 Bot 后，旧回执仍指向原目标。 |
| [目标解析与列表](../../src/daemon.rs#L9550-L9609)分别调用[目录限制](../../src/history.rs#L655-L672)。[派活](../../src/daemon.rs#L9636-L9681)返回目标和 `Posted`，[待投递去重](../../src/daemon.rs#L7623-L7647)可返回已有 `seq`。 | **再说明发生了什么。** 以目标会话和 `seq` 关联投递，重复命中时沿用原回执。目标忙时显示“已排队”。只有能关联到该请求的执行回报才能显示结果。目标同时处理 A、B 时，B 完成不能把 A 标成成功。缺少关联时停在“已投递，待回报”。待投递去重不足以证明已完成请求可安全重发。 |
| [决定写入](../../src/daemon.rs#L5911-L5961)在锁内再次检查并拒绝重复答复。[Bridge 事件约定](../design/bridge.md)提供 `decision_opened`、`decision_resolved` 和游标续传。 | **最后聚合待办。** 以会话和决定 ID 关联原卡片，只计当前来源有权处理的决定。手机与桌面同时处理同一项时，后到的答复刷新原卡片。断线时标明状态待同步。普通未读消息、等待其他 Bot 的任务不增加审批数。 |

以上场景用于评估后续设计。已提供的操作见 [Bots 使用指南](../bots.md)。
