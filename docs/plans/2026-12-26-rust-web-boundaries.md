# Praxis 的 Rust 和 Web 模块边界：五人复审

2026 年 12 月 26 日，设计决策建议。基于 `21b53c1` 和当时未提交的 Web Bots、Relay Owner 工作树。本文保留源码对比和物理拆分依据。交付顺序已整合到[重构主计划](2026-12-26-workspace.md#delivery)。

**先把操作上下文和客户端实例分开，再提取 `praxis-client`。** 主计划列出的 23 个职责单元继续用作职责检查表。近期只立一个新 Rust 库目标。Web 保留一个 Bun 包，在包内拆开连接、同步、视图、平台接入和共享契约。每个新物理包都要说明能阻断哪条依赖、给谁复用或能独立检验什么行为。

## 1. 为什么改变首批顺序

旧方案的第一步把检查点和四个预算函数搬进独立库。这能验证 Cargo 布局，却无法阻止 `History` 依赖 Agent、`Config` 构造 ACP 启动对象，也不会解决 UI 读错主机状态。以下两项是当轮用来检验边界的候选改动，实施按全系统重构主计划安排。

1. 在根包用 Bot 计划和终端两条路径接通可信请求上下文、动作、权限决定、资源申请和审计。将现有 Handler 里的规则迁入统一求值器，同步删除原判断，避免两套实现并行。
2. 在 Web 用两个有相同会话 ID 的模拟主机验证客户端实例隔离。让计划、历史、草稿、媒体和审批在切换主机后仍然命中原目标。先在这里确认连接及取消语义，再确定 Rust RPC 的公开接口。Rust 和 TypeScript 通过协议互通，各自使用本语言的连接实现。

随后提取已经存在多个调用方的 RPC 协议和薄客户端。根程序、TUI、Web 网关和编辑器入口都要连接 daemon。独立库应能在无数据库、无模型 SDK、无执行器的情况下完成连接、订阅和协议测试。初期先把 `protocol` 作为该库的独立模块。只有需要单独使用协议且无法通过关闭传输功能裁剪依赖时，再提取 `praxis-protocol`。

### 五位审阅者的取舍

| 会话及本轮回合 | 首轮质询 | 交换两轮原文后的结论或保留条件 |
|---|---|---|
| apple-heron，t4–t6 | 为什么先拆约两百行上下文逻辑，谁阻止反向依赖重新长回去 | 支持客户端先行。新增 workspace 成员一起检验构建标识、镜像、CI。若隔离测试被迫带入数据库或适配器，提前分离核心或策略 |
| quince-fox，t4–t6 | 如何避免 Web 和网关各解释一次权限，撤销后旧按钮依据什么失效 | 原主张先建策略库与 Web RPC 包。接受包内实现，前提是可执行的依赖约束、Schema 同步以及带版本的能力决定 |
| papaya-tiger，t7–t9 | 单独打开详情能否防止 Desktop 按焦点选错主机 | 要求目标随操作传递。Desktop 与 Web 若已有共享类型，就先验证能否从一个来源生成，避免要求两个应用同日发布 |
| blackberry-crane，t1–t3 | 是否真有必要把 TUI、网关和远程客户端绑在一个库 | 复核 feature 树后撤回大 `remote` 包和立即拆 Bun 包的建议。首库只放契约和连接，保留独立部署的 Relay |
| olive-lynx，t1–t3 | 把全局状态搬到新包能否解决串台 | 支持一个 Bun 包，要求先验证按实例注入和迟到响应隔离。没有静态文件环的证据，不能把潜在环报告为已发生 |

五位接受同一个起点。后续 Rust 库的数量没有预定值。下文具体目录名、能力响应和迁移步骤是主持人结合源码给出的方案。

## 2. 其他项目的源码证据

下表路径相对 `~/Source/langs/`。版本指本地检出的提交。Rust 数字为该提交清单 `workspace.members` 数组中的显式条目数，根包、隐式路径成员和当前启用的依赖另计。它们不能用来给 Praxis 按行数分配 crate。

| 本地仓库及版本 | 具体源码 | 对 Praxis 有用的取舍 |
|---|---|---|
| `rust/prime-agent` `35ca7fa`，11 项 | `crates/pa-agent/src/lib.rs:1–11`、`crates/pa-agent/Cargo.toml:11–16`、`crates/pa-tui/Cargo.toml:11–14` | 回合库无内部包依赖，TUI 只直接使用一个内部类型库。核心是否能独立跑脚本化模型测试比文件大小更有用 |
| `rust/codex` `512c3f2`，177 项 | `codex-rs/app-server-remote-client/Cargo.toml:15–28` 对比 `codex-rs/app-server-client/Cargo.toml:15–27` | 远端连接与能嵌入服务端的客户端依赖差异很大。Praxis 把拉起 daemon 的职责留给宿主 |
| `rust/jcode` `9395366`，98 项 | `crates/jcode-app-core/Cargo.toml:70–82` | 明确切断 app-core 到 TUI 的依赖。用改 TUI 后实际重编的包验证这个收益 |
| `rust/rustdesk` `e54f21e10`，9 项 | `Cargo.toml:212–214`、`src/lib.rs:5–39` | 采集、输入、剪贴板、虚拟显示等平台能力独立成库，应用内仍有 client、server、UI 模块。平台差异能直接决定构建边界 |
| `rust/grok-build` `2bdd1d6`，107 项 | `Cargo.toml:1–25` | 根清单自动生成，含大量 codegen 成员。手工维护 23 个包与自动维护百余项的成本无法直接比较 |
| `typescript/paseo` `098471e7e` | `packages/client/src/daemon-client-transport.ts:1–26`、`packages/app/src/schedules/aggregated-schedules.ts:23–33,92–116` | 按主机选择客户端，每条计划保留来源，失败按主机展示。适用于 Bot 中心的摘要聚合 |
| `typescript/opencode-v2` `4617210` | `packages/session-ui/package.json:7–20`、`packages/app/src/session/story-model.tsx:13`、`packages/desktop/package.json:38–42` | 时间线投影、行组件和容器可单独维护。Praxis 先把纯投影从渲染文件提取，按实际消费者决定是否成包 |
| `typescript/pi` `1b06f48` | `packages/agent/package.json:26–27`、`packages/coding-agent/package.json:44–49` | 产品层组合 AI、Agent、工具、终端。把组合依赖留给入口，避免低层反向导入整个应用 |
| `typescript/kimi-code` `723705efa` | `apps/desktop/package.json:46–52`、`packages/app-composer/package.json:20,36` | 组合器与 UI、核心已有显式包依赖。Praxis 可以先把输入状态和发送行为拆开，单独维护版本与构建需要另证收益 |
| `python/FreeHand` `67a9683` | `src/freehand/tui.py:105–116`、`src/freehand/runtime/agent.py:54–59` | TUI 用小型 Host 接口获取需要的行为。Bot 计划面板只需计划查询与写入，没必要接收整个应用对象 |
| `python/kvmd` `1688ebff` | `kvmd/apps/kvmd/server.py:106–147`、`kvmd/apps/kvmd/api/hid.py:65` | 在服务入口组装子系统，设备 API 单独处理协议。PTY、端口与子进程继续由各自注册表管理生命周期 |

另核对了 rust-analyzer 官方《Architecture》中 `syntax` 和 `base-db` 的依赖约束，以及 Zed 上游 `crates/language_model/Cargo.toml`、`crates/language_models/Cargo.toml`。前者为核心代码明确写出不应出现的依赖，后者把供应商集成与模型界面层分开。`language_model` 同时依赖 `language_model_core`、UI 和凭据接口。Praxis 的回合核心要能在无界面的 daemon 中运行，边界应按自己的运行条件定义。

## 3. Rust 的物理边界

### 本机已测事实

在 macOS 工作树经 `scripts/cargo-slot-macos.sh` 依次运行 `tree --offline --locked -p praxis --prefix none --edges normal`，按包名和版本去重，包含目标根包。四行都是依赖解析，没有执行编译。`web` 表示 Rust Web 网关功能，Hosted Web 是另一个前端构建入口。

| feature | 普通依赖树包数 | 关键内容 |
|---|---:|---|
| 默认 local + web | 487 | 含本机后端、Connector 和 Axum 网关 |
| 仅 local | 476 | 含 SQLite、模型、PTY、Connector，无 Axum 网关 |
| 仅 web | 395 | 含 Axum、TUI 和图像库，不含 `rusqlite`、`genai`、`rmcp`、`aws-lc-rs`、`snow` |
| 无默认 feature | 362 | 保留远程客户端和 TUI，无本机 Connector 和 Axum 网关 |

`src/lib.rs:64–81` 分别用 `local` 和 `web` 选择 Connector 和 Web 网关。仅 web 已经排除了上述五个后端库。首个新库要把这条边界稳定下来。远端根程序仍有 `agent-client-protocol`，对外提供 ACP 与运行本机外部 Agent 是两条路径。没有理由对整棵树禁止 `libc` 等系统依赖。

### `praxis-client` 迁移清单

| 当前代码 | 迁入客户端库 | 留在根包或调用方 |
|---|---|---|
| `src/rpc/client.rs:125–531` | 流连接、握手、请求、订阅、传输错误 | 身份如何取得、产品构建标识由调用方注入 |
| `src/rpc/client.rs:535–895` | 已建立的传输与远端 stdio 协议所需部分 | 选定 `RpcTarget`、寻找和拉起本机 daemon、版本冲突时重启、SSH 命令选择和 CLI 彩色提示 |
| `src/rpc/client.rs:916` | 返回协议通知 | 转换为 `history::Event` 留给消费端，不能为了一个转换引入历史库 |
| `src/rpc/types.rs:3,1016,2149,2640,2970–2972` | 传输值和公开枚举，包括图像引用和搜索结果 | 先断开 `src/ops.rs:1–5` 对配置实现的依赖。权限的业务决定、默认值和校验不进入 DTO |
| `src/rpc/schema.rs:872–886` | 契约提供稳定的类型描述 | 生成入口仍为 `praxis daemon schema`。爬取结果类型先与 Web 抓取实现分开，避免为生成类型引入网络客户端 |

首个库不携带 TUI、Axum、SQLite、模型 SDK、ACP 子进程管理、密钥和策略实现。`praxis` 根包继续负责 CLI 与实现组装。RPC 服务端使用契约时不应引入连接运行时的强制依赖，可按真实使用方启用传输功能。若一次拆分必须公开 `Service`、复制 `Config` 或让客户端调用 `daemon::spawn_background`，先停在模块边界。

### 其余模块什么时候成库

| 候选库 | 现在先解决 | 建库信号 |
|---|---|---|
| `praxis-core` | `src/provider.rs:76–113` 的模型重配携带 `RuntimeModel`。模型调用只传选择值和预算，保留 `src/agent.rs:1325–1350` 的下一次请求切换语义 | 无网络、凭据、SQLite 和 PTY 即可测试多步回合、取消、压缩与重试 |
| `praxis-provider` | 把认证与候选选择、模型协议、重试和冷却放在同一实现边界，内部各自分模块 | 改供应商会迫使无模型使用方重编或第三方 SDK 进入核心依赖树 |
| `praxis-policy` | Role、Permission、Identity、Policy、Limits 各有独立模块。先统一真实操作和能力查询 | 第二个执行宿主需要同一求值器，或规则回流到网关、数据库且包内检查无法阻止 |
| `praxis-store` | 清理 `src/history.rs:1090,1686,2912,2974,4458` 对 Agent、ACP、daemon、RPC 的依赖，保留消息、审计与提交后通知顺序 | 持久化事务和重放可在独立临时数据库测试，调用方无需持有 SQL 连接或内部锁 |
| `praxis-tui` | 去除 `src/tui/driver.rs:650` 直接刷模型目录等宿主行为，显式传入显示配置与动作 | 用只改 TUI 的增量构建证明不再重编后端库，并保持 Windows 远端客户端可用 |

不另设覆盖全部后端的 `engine` 或通用 `shared` 库。ACP Client 与 ACP Server、MCP 两个方向、文件与撤销、作业与调度保持各自模块。Relay 继续在原 workspace 使用同一锁文件并独立部署。首个新成员同步检查 `build.rs` 的监听与构建标识、Relay Docker 构建目录和显式选择新包的 CI。仅 local 收到 HTTP 帧应明确报告网关不可用，不能让它进入 daemon JSON-RPC 流。

## 4. Web 现在就分模块

### 测到的耦合

以 Bun 1.4.5 的 `Bun.Transpiler.scanImports` 扫描 `web/src/`，按相对路径和 `@/` 解析 `.ts`、`.tsx`、`.js` 对应 TS 源和目录入口。只计静态运行时导入，排除测试、声明文件、生成代码、外部库、CSS 及 JSON。基线用 `git ls-tree` 与 `git show`，工作树包括实际存在的未跟踪源文件。每对文件只计一条边。

| 指标 | `21b53c1` | 当时工作树 |
|---|---:|---:|
| 应用文件 | 93 | 92 |
| 内部静态导入边 | 218 | 221 |
| 直接导入 `stores/app` | 46 | 49 |
| 直接导入 `rpc/client` | 38 | 42 |
| 两者同时导入 | 35 | 38 |
| 至少导入一个 | 49 | 53 |
| `App.tsx` 可静态到达的其他应用文件 | 41 | 46 |
| 有环的文件集合 | 0 | 0 |

工作树 `components/` 的 28 个文件有 19 个导入上述两个模块之一，`features/` 为 31/43。这是模块引用数，不能推断每个文件都直接调用了单例。它也不代表浏览器下载量。`stores/app.ts:15` 对 `DraftComment` 是类型导入，仍值得改变类型归属。实际要解决的是同一个客户端、上传表、订阅或缓存被多个目标共享。把目录搬到 Bun workspace 不会改变对象的生命周期。

### 建议目录和依赖方向

```text
web/src/
  app/                    启动、路由、布局、工作台组装
  protocol/               生成的 daemon RPC 契约
  client/                 请求、订阅、断线、传输接口、HTTP 操作
  hosts/                  实例注册、能力、同步、实例存储与释放
  platform/
    browser/              通知、声音、下载、文件选择
    desktop/              preload 适配、窗口动作与深链校验
    relay/                设备、握手、加密传输、Worker 通道
  features/               保留现有业务目录，按用例拆内部文件
  ui/                     无业务状态的交互和展示组件
```

`protocol` 只依赖类型和生成常量。`client` 使用 `protocol`，通过参数接收传输。`platform` 实现传输和宿主行为。`hosts` 组合客户端与实例状态，接收平台提供的通知和存储接口。`features` 使用绑定到实例的业务操作、选择器和 `ui`。`app` 组装这些模块。`ui` 不读取全局 Store 或 RPC，`client` 不导入 React、Zustand、组件或通知实现。每个业务功能可以保留自己的内部组件和测试，不按目录机械创建包。

| 当前热点 | 拆出职责 | 验收信号 |
|---|---|---|
| `App.tsx` 4,423 行 | 主机启动、深链处理、路由、窗口布局与面板注册。保留 `main.tsx` 本地和 Hosted 两种入口 | 进入非 Bot 路由不需静态载入整个 Bot 子树。用两种生产构建的 chunk 清单核实，不能只加一个 `lazy()` |
| `stores/app.ts` 3,022 行 | 主题、密度等应用偏好单独保存。会话、草稿、选中目标、标签页按实例持有。弹窗临时状态留在组件 | 更换主机后主题不丢，两个同 ID 会话的草稿和标签互不影响 |
| `rpc/client.ts:56,536`、`rpc/sync.ts:101–154` | 保留 `WsRpcClient` 类，移除默认连接实例。把同步协调移到 `hosts`，按实例持有订阅、定时器和游标，通知由平台提供 | 同时运行两个同步器，关闭一个不会停掉另一个的通知和轮询 |
| `rpc/auth.ts:55–304` | 分离登录、资源 URL、上传控制器和图像处理。上传表归实例，HTTP 和 RPC 共用连接归属 | 取消 A 的上传不影响 B 的同名附件。预览、下载、Range 请求命中原目标 |
| `relay/workspace.ts:54–83`、`public/relay-worker.js:1–24` | 注入 socket 和按实例命名的存储，移除对 `window.localStorage` 的覆盖。Worker 明确解析发起页面与连接绑定 | 主机不可用或找不到页面时报告失败。不能把 API 意外发给当前焦点主机或静态站点 |
| `features/chat/Timeline.tsx` 4,262 行 | 分离 `buildTimelineItems`、行渲染、媒体、导出、滚动与收藏状态。论坛只调用收藏操作 | `ForumView.tsx:36` 不再为取消收藏导入整条时间线。纯事件投影测试不启动 React |
| `features/chat/Composer.tsx` 3,441 行 | 组合器只维护编辑交互。草稿、附件队列、发送和重试各有明确所有者 | `pendingSends` 不跨主机复用。生成 Bot 协调草稿不会创建投递记录 |
| `features/files/FileWorkbenchPanel.tsx` 3,396 行 | 文件树查询、标签及版本状态、编辑保存、预览各自独立。保持修订冲突与截断保护 | 在 A 上编辑后切到 B，迟到保存结果只更新 A 的原标签 |
| `features/bots/`、`features/overview/` | 从 `botSchedulesApi(client,bot)` 开始注入目标。共享会话权限控件与 ACP 配置视图不再从另一面板私有文件导入 | 计划、Bot 历史、协调目标和权限卡复用同一绑定。职责模板与安全角色分开命名 |

### 多实例生命周期

- 建连后由主机返回经认证的实例标识。书签 `alias` 和 Desktop `profileId` 都是定位符。复制整个状态目录也会复制身份材料，客户端无法仅凭相同标识判断两台克隆主机。要作为独立实例运行的副本应重新建立主机身份。未确认冲突时不合并委派和缓存。
- 每个实例持有一份客户端、查询缓存、Store、订阅管理器、上传表与能力缓存。已有 `QueryClient` 可按连接创建。业务目标为实例和会话的组合，私有状态再区分设备或授权。每次更换连接增加代次，处理异步结果前核对原实例和代次。重连保留同一实例的草稿，撤销后清理该连接下的私有数据与待处理操作。
- 中心只订阅摘要，部分主机离线时展示上次同步时间。详情可单独打开工作台。跨主机跳转显式携带实例、目标类型和会话 ID。`desktop/src/main/window.ts:2137–2158,2189–2200` 目前在没有 profile 时可按焦点选主机，`open-bots` 没指定会话，`web/src/App.tsx:1727–1731` 的 `focus-session` 打开普通 Chat。保留用户主动打开默认首页的语义，来自具体任务的链接则核验原实例并进入指定 Bot。
- `desktop/src/shared/types.ts` 与 `web/src/types/desktop.d.ts` 的前 184 行逐字相同。先统一桌面桥接契约来源，独立保留 Web 的 `Window` 声明和 Desktop 私有类型。优先采用单源生成并在 CI 验证，确保 Web Docker 仍可仅凭 `web/` 目录构建。若需要独立消费运行时代码或反复出现生成漂移，再将这一小段提成无 DOM 和 React 的包。它与 daemon 的 RPC Schema 有不同的所有者。

### 授权、配置和日志在 Web 的边界

建议新增批量 `capabilities/get`，请求包含目标引用和动作列表，主体由认证连接注入。每项返回动作、目标、决定、原因码与 `policy_version`，区分允许、需审批、拒绝。未提供能力时单独标注不支持。Web 只能展示决定和本地交互状态。`botModel.ts` 的角色模板、待关注排序和离线提示都不能决定执行权限。

策略变化时让对应缓存失效，复查期间相关操作显示待确认。撤销先在主机停止新访问，随后终止相关订阅，客户端丢弃过期响应。操作真正执行时由应用使用同一 Policy 重新判断。设备丢失不影响其他 Owner。设定值、有效值、来源和生效时机来自统一配置查询。Limits 提供配额、单位和占用，Policy 决定超时后的动作。日志用于诊断，审计事实由应用生成并持久化，避免从轮转日志恢复任务。

## 5. 工程验证与交付的对应关系

按[重构主计划](2026-12-26-workspace.md#delivery)实施。P0 记录依赖与行为基线，P1 统一平台规则，P2 隔离协议与客户端，P3 和 P4 解除核心、后端与存储之间的耦合，P5 对照构建矩阵和前端依赖图收口。

源码约束从迁完的路径开始检查。Rust 检查客户端的正常依赖树和不应出现的反向引用，Web 检查运行时导入方向和旧单例引用。对照 RPC 注册项与 Schema，执行用例必须能定位到唯一的动作判定。不要把 CI 检查复制成另一份权限表。

**已执行的验证。** 本机解析四组 Cargo 普通依赖树，扫描两份 Web 源码图，比较桌面桥接声明。运行 Web 的 `rpc/client`、`rpc/sync`、`stores/app`、`features/bots/botModel`、`features/bots/BotSchedules` 和 `features/chat/Timeline` 六个测试文件，49 项通过，共 284 次断言。未改业务源码。新接口、双主机竞态、构建耗时、发布镜像和 UI 仍待实现后验证。UI 验证只使用现有 `http://127.0.0.1:39100`。
