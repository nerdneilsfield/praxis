# Praxis　编程智能体运行时设计与实现

**v0.3　·　编码 Agent 实施说明　·　2026 年 12 月 13 日**

Praxis 取自希腊语 πρᾶξις，意为行动或实践。在这个项目中，实践指模型通过运行程序观察真实结果，再据此修正判断的过程。例如，模型可以先构建一个失败的目标，读取第一处编译错误，修改相关文件，然后重新运行同一条命令。运行时保存每次操作的依据和结果，让用户能够复查整个过程。

## 1　从一个可以运行的任务开始

请在目标仓库中先阅读现有 AGENTS.md 和 Cargo.toml，保留既有工程约定。如果目录为空，创建名为 praxis 的 Rust 二进制工程。先完成第 11 节的 M1，再按依赖顺序推进。用户未指定里程碑时，首个交付单位为 M1。本文中的路径、命令和测试名称是待实现的接口约定。

### 1.1　首个任务的验收场景

在 Linux 开发机上，使用稳定版 Rust、Cargo 和 Bun。默认测试只访问临时工作区，使用预设响应驱动真正的 JavaScript 进程和 shell。第一条响应要求执行 printf praxis，第二条响应返回命令结果。测试必须检查第二次请求确实包含第一次调用产生的输出。

```sh
cargo test --test turn_smoke
cargo run -- --help
```

M1 结束时，终端应能显示带版本号的帮助信息，集成测试能够从 SQLite 读回一轮完整事件。此时不需要配置 API 密钥、启动守护进程或实现 TUI。第 9 节给出了测试数据，第 11 节规定后续交付顺序。

### 1.2　首版边界

首版支持单用户 Linux 命令行、一个 Responses 兼容端点和本地会话恢复。用户可以通过 SSH 在开发机上重新连接。模型选择工作方法，运行时提供执行、历史查询和显式配置的检查。普通回合不会触发额外的规划、审查或记忆整理请求。开发中暂不引入网页、多智能体编排、插件加载器、向量数据库或持久化解释器。

本版统一使用 praxis、.praxis/ 和 ~/.config/praxis/。旧草案中的 cw 路径不自动读取或迁移，以免把旧扩展的自动检查设置带入新项目。

# 2　参考源码与采用范围

以下链接固定到审阅时的 Git 提交。每一项分别说明上游代码的实际职责及其在 Praxis 中的应用。后文规定的通信格式、目录、参数默认值和验收条件均由本项目定义。

### 2.1　jcode 如何区分会话与终端

jcode 的 [服务端初始化](https://github.com/1jehuang/jcode/blob/14561cd63ef4337288fcb2556991f01563c40a1d/crates/jcode-app-core/src/server.rs#L621-L623) 为事件分发和客户端调试响应建立独立的广播通道。[协议中的请求编号映射](https://github.com/1jehuang/jcode/blob/14561cd63ef4337288fcb2556991f01563c40a1d/crates/jcode-protocol/src/lib.rs#L871-L891) 分别处理 Cancel、Subscribe、PrepareDisconnect 和 ResumeSession。它们为区分“离开终端”和“取消任务”提供了具体参考。

Praxis 采用一个会话对应一个顺序执行任务的模型。终端仅持有订阅关系，连接关闭时释放订阅。持久化事件使用会话内序号，客户端可以在断线后补读。广播缓冲只服务于实时显示，无须承担长期存储。实现时先在单进程中完成这一边界，最后再接入本地套接字。

### 2.2　Prime Agent 如何组织长期状态与执行进程

Prime Agent 的 [merge_harness_states](https://github.com/PrimeIntellect-ai/prime-agent/blob/35ca7fa9306b22c0d4c850a8c55c55edbd1fd618/crates/pa-core/src/refinement/mod.rs#L259-L303) 分别接收全局状态和可选的局部状态，在合并过程中保留来源作用域。它的 [内核管理器](https://github.com/PrimeIntellect-ai/prime-agent/blob/35ca7fa9306b22c0d4c850a8c55c55edbd1fd618/crates/pa-core/src/kernel/manager/execution.rs#L18-L51) 将逐行写入、发送中断请求和强制终止分开处理。

Praxis 借用作用域与进程控制的划分。全局和项目记忆使用独立的 Markdown 文件，项目作用域对应工作区根目录。整理时只生成待确认的文件差异。执行进程每次调用后退出，因此不需要实现长期内核的状态维护或自定义记忆版本库。

### 2.3　FreeHand 如何处理模型调用和消息历史

FreeHand 的 [run_turn](https://github.com/microsoft/FreeHand/blob/67a968330f376e5b3791e2778caf27cd908c5781/src/freehand/runtime/agent.py#L1705-L1865) 解析模型响应中的新消息、工具调用和文本答复。[会话文本处理代码](https://github.com/microsoft/FreeHand/blob/67a968330f376e5b3791e2778caf27cd908c5781/src/freehand/runtime/agent.py#L969-L1020) 包括工具消息配对、保存和重新加载已编辑记录的逻辑。这表明允许模型编辑已有对话还需要处理模型协议的一致性问题。

Praxis 保留简短的执行循环，把唯一的模型工具定义为 execute。模型可以编程筛选命令结果，但不能删除已提交的协议消息。大段输出保存在文件中，后续通过编号查询。这样既保留原始证据，也减少了重新组织已有请求前缀的需要。

# 3　进程结构与调用关系

开发机上的常驻服务负责管理会话。在服务模式下，命令行客户端通过本地套接字提交用户消息并订阅事件。客户端退出时，服务继续处理已经提交的任务。若用户明确发出取消指令，服务才会终止相应的模型请求或执行进程。远程使用时，用户可以通过 SSH 登录开发机，并在远端运行同一个客户端。

### 3.1　模块边界

| 模块 | 主要职责 | 保存的状态 |
|---|---|---|
| 会话管理 | 为每个会话串行处理用户输入、模型响应和执行结果。 | 当前请求、取消信号及订阅关系。 |
| 模型适配 | 组装协议请求，解析流式响应，记录模型返回的用量。 | 连接池及当前响应的临时缓冲。 |
| 程序执行 | 启动 JavaScript 进程，处理宿主调用并运行项目命令。 | 本次执行的变量、进程句柄及输出流。 |
| 历史存储 | 为事件分配序号，保存结构化记录并提供查询。 | SQLite 中的会话、事件和文件索引。 |
| 上下文管理 | 选择历史片段，加载会话前缀快照，构造下一轮输入。 | 当前快照编号与消息序列。 |
| 项目检查 | 按项目配置执行检查。 | 检查命令、执行时点、退出状态及日志引用。 |

各模块最初可以放在同一个 Rust 工程中。历史存储有独立的数据结构和访问接口，直接使用本地 SQLite 数据库。单独部署数据库服务会增加安装和维护成本，在当前的单用户场景中没有必要。

### 3.2　一次请求如何执行

用户提交消息后，服务先将原文写入历史，再构造模型请求。模型返回程序时，执行模块为这次调用分配执行编号，记录程序源码，并按需启动工作进程。工作进程通过标准输入和输出上的逐行 JSON 消息调用宿主接口。每条请求携带编号，以便并发调用时正确匹配响应。程序自己的日志经单独的日志接口输出。

宿主在命令结束后保存结果，并将程序显式返回的内容交给模型。终端可以实时显示构建进度，模型只接收与当前判断有关的信息。模型给出最终答复后，会话管理模块根据项目配置决定是否执行收尾检查。

### 3.3　启动与响应速度

借鉴 jcode 对交互延迟的重视，客户端启动后应立即接受输入。历史分页加载，模型连接、项目解释器和 JavaScript 执行进程均不阻塞首屏显示。服务复用网络连接，工具输出按块写入文件。这样，大型构建日志不会随终端重连而重复传输。

# 4　全局配置与启动方式

全局配置默认位于 ~/.config/praxis/config.toml。首次运行不自动创建配置。下例假定用户已有兼容 Responses 的本地网关；main 是示例模型别名，应替换为网关中实际可用的名称。文件只保存密钥环境变量的名称。

```toml
[model]
base_url = "http://127.0.0.1:8317/v1"
name = "main"
api_key_env = "PRAXIS_API_KEY"
context_window = 128000
reserve_output_tokens = 16384

[execution]
bun = "bun"
shell = "/bin/bash"
timeout_ms = 120000
result_bytes = 16384
# pre_execute = ["/usr/local/bin/praxis-policy"]
# env_exclude = ["*TOKEN*", "AWS_*"]

[memory]
warn_lines = 100
warn_tokens = 1500
```

### 4.1　字段类型与缺省行为

| 字段 | 类型与默认值 | 使用约定 |
|---|---|---|
| model.base_url | 字符串，无默认值。 | 去掉末尾斜杠后追加 /responses。 |
| model.name | 字符串，无默认值。 | 直接写入请求的 model 字段。 |
| model.api_key_env | 字符串，PRAXIS_API_KEY。 | 从进程环境读取令牌。空字符串表示无认证的本地端点。 |
| model.context_window | 正整数，128000。 | 模型上下文窗口。输入预算等于该值减去输出预留。 |
| model.reserve_output_tokens | 非负整数，16384。 | 为模型回复预留的词元数。必须小于 context_window。 |
| execution.bun | 字符串，bun。 | 通过 PATH 查找，也接受绝对路径。 |
| execution.shell | 字符串，/bin/bash。 | 以 -c 运行命令，工作目录为项目根目录。 |
| execution.timeout_ms | 正整数，120000。 | 从执行前 Hook 开始到本次 execute 程序结束的总耗时上限，单位为毫秒。 |
| execution.result_bytes | 正整数，16384。 | 控制回传模型的单次程序结果大小，单位为字节。若预算不足以容纳截断标记和输出编号，保留完整标记与编号，preview 为空。 |
| execution.pre_execute | 字符串数组，空。 | 用户级可选执行门禁。直接运行 argv，不经过 shell，标准输入为待执行的 JavaScript 源码。退出码 0 放行，非 0 拒绝。 |
| execution.env_exclude | 字符串数组，空。 | 环境变量名的排除模式，`*` 匹配任意字符串。规则统一用于 Hook、Bun、shell、process 和 check。 |
| memory.warn_lines | 正整数，100。 | 对两份记忆入口分别统计行数。 |
| memory.warn_tokens | 正整数，1500。 | 仅用于提示，估算值需明确标注。 |

模型配置仅在首次需要访问端点时校验。帮助、配置查看、历史查询和离线测试均可在没有模型配置的情况下运行。未知字段应报告文件名和键名，便于用户发现拼写错误。`model.api_key_env` 指定的变量始终从上述子进程环境中移除，`env_exclude` 再按名称模式移除其他变量。配置查看只显示变量名和模式，不读取或显示变量值。

# 5　项目设置、命令行与配置优先级

项目文件统一命名为 .praxis/project.toml。下例启用项目检查，并沿用默认记忆目录。没有 [check] 时跳过检查和工作区扫描。项目配置不允许覆盖模型端点、认证来源、解释器和服务路径。

```toml
[memory]
dir = ".praxis/memories"

[check]
command = ["bash", "scripts/check-registration.sh"]
on = "workspace_changed"
repair_rounds = 0
```

memory.dir 为相对项目根目录的目录名，默认值见上例。check.command 是非空字符串数组，直接以首项作为可执行程序，其余各项作为参数。on 默认且仅支持 workspace_changed。repair_rounds 只接受整数 0 或 1。检查命令在用户账户下执行，首次使用含有检查命令的仓库时应先审阅项目文件。

### 5.1　覆盖顺序

模型名称和地址按命令行、环境变量、全局文件的顺序取首个已设置值。对应参数为 --model、--base-url，环境变量为 PRAXIS_MODEL、PRAXIS_BASE_URL。密钥只从 api_key_env 指定的环境变量读取。--config 指定全局文件，--state-dir 指定状态根目录，两者分别优先于 PRAXIS_CONFIG 和 PRAXIS_STATE_DIR。未设置时采用第 6 节中的路径。

--workspace 默认为当前目录所属的 Git 工作区根目录，非 Git 目录使用当前路径。用户可在全局配置中以绝对路径覆盖某个项目的记忆目录，例如：

```toml
[workspaces."/home/qi/project"]
memory_dir = "docs/agent-notes"
```

### 5.2　查看配置与生效时间

```sh
praxis --workspace . config show --sources
praxis --model main run "定位构建失败的原因"
praxis --session SESSION_ID context
praxis --session SESSION_ID compact
praxis sessions
praxis attach SESSION_ID --after 42
```

config show 输出解析后的值、来源及检查是否启用，认证项仅显示变量名。服务路径在启动时确定，模型及执行选项在创建会话时固定。项目检查配置在每个普通用户回合开始时读取一次。记忆路径和四份入口内容仅在新会话或 /reload 时刷新。连接已有服务时，由客户端传递非敏感的启动选项，服务进程负责读取令牌。

### 5.3　信任、Hook 与环境边界

项目信任默认逐项目询问。未信任时跳过项目 AGENTS、项目记忆、项目技能、项目检查和项目自动入口，用户级配置以及模型通过 execute 运行的程序仍然可用。项目文件不能配置 `pre_execute`、`env_exclude`、模型端点或认证来源。

持久化快照按当前 Snapshot 结构直接反序列化，`project_trusted` 必须来自快照字段，不从 documents 内容推算。持久化 SessionConfig 必须包含当前 SessionModel 与 Execution 所需字段；用户 TOML 仍可使用既有默认值。

`pre_execute` 只来自用户全局 `[execution]`。它在每次 execute 启动 Bun 前运行，接收 JavaScript 源码并作为真正的门禁。非零退出、启动失败、超时或取消都会拒绝本次执行。Hook、Bun、shell、process 和 check 使用同一环境过滤规则。该过滤降低凭据被普通程序读取的机会，但不限制文件、网络或账户权限。

Hook、普通程序和项目检查都以用户账户权限运行。Praxis 不是沙箱。需要隔离不可信仓库、提示词、依赖或 Hook 时，应在外层容器或虚拟机中运行，并把网络、文件系统和凭据挂载限制在该外层环境。

# 6　目录布局与长期记忆

配置和长期记忆均使用文本文件，便于用户在编辑器中维护，也可以随个人配置仓库同步。数据库、构建日志和套接字保存在独立的状态目录中。下表给出 Linux 上的默认路径，项目相对路径均以当前工作区根目录为基准。

| 路径 | 用途 |
|---|---|
| ~/.config/praxis/config.toml | 保存模型端点、用户级选项和本地项目路径映射。 |
| ~/.config/praxis/AGENTS.md | 保存长期偏好和全局行为规范。 |
| ~/.config/praxis/memories/MEMORY.md | 保存个人背景及全局主题索引。 |
| AGENTS.md | 记录项目协作规则和开发约束。 |
| .praxis/project.toml | 作为唯一的项目配置文件，声明可选检查和记忆目录。 |
| .praxis/memories/MEMORY.md | 保存项目背景、技术决策的出处及主题索引。 |
| ~/.local/state/praxis/ | 保存 history.db、SQLite 辅助文件、artifacts/ 和 daemon.sock。 |

### 6.1　规范与背景的写作边界

凡是要求模型采取某种行动的内容，包括开发偏好、文档风格及测试要求，都写入相应的 AGENTS.md。MEMORY.md 只记录客观背景、历史决策的出处和主题文件的位置。例如，“修改投影模型后应运行标定测试”属于项目规范。“投影模型的当前配置见 config/camera.yaml，选型记录见 docs/calibration.md”属于项目记忆。

主题文件与入口文件放在同一目录，模型可以使用 rg 搜索标识符或中文术语。运行时不遍历目录，也不为记忆建立第二份数据库。文档中的路径用于定位当前依据，历史结论应结合当前工作区中的代码核实。

### 6.2　个人仓库与团队仓库

个人项目可以提交 .praxis/。团队仓库可以在 .git/info/exclude 中加入 /.praxis/，使尚未跟踪的个人文件仅保留在本地。若项目已有文档目录，可将项目配置中的 memory.dir 指向该目录。用户也可以在全局配置中按工作区绝对路径指定本地覆盖值。两者同时存在时优先采用本地覆盖值。入口文件仍为该目录下的 MEMORY.md，不会自动读取其他文档。

命令行参数 --state-dir 同时改变数据库、输出文件和服务套接字的根目录，客户端和服务端使用同一路径。该参数只隔离运行状态。需要同时隔离个人偏好的测试应额外指定临时配置目录和工作区。

# 7　会话快照与记忆整理

### 7.1　稳定前缀的生命周期

新建会话时，运行时依次组装基础提示词、工具声明、全局规范、全局记忆入口、项目规范和项目记忆入口。缺失的入口按空内容处理。历史模块保存实际组装的内容、来源路径及快照编号，避免仅保留文件摘要而无法恢复原文。普通回合只追加消息和执行结果，不检查入口文件的修改时间。

| 用户操作 | 当前会话中的效果 |
|---|---|
| 重新连接或重启服务 | 恢复该会话最后启用的快照，补读后续事件。 |
| 修改入口文件或切换分支 | 原前缀继续生效。模型显式读取文件时看到当前磁盘内容。 |
| 执行 /reload | 在回合之间重新读取入口。若内容有变化，记录新的快照编号，后续请求使用新前缀。 |
| 创建新会话 | 从当前工作区重新构造前缀，已有会话不受影响。 |

切换分支后若需要采用新分支的约定，用户应执行 /reload 或开启新会话。固定前缀有利于模型服务复用缓存，实际命中仍取决于模型端点和缓存保留时间。重新加载影响从首个变化位置开始的前缀匹配。

### 7.2　/refine 的执行与确认

用户执行 /refine 时，客户端在当前会话尾部追加一条内置整理指令。默认整理项目记忆，/refine global 则选择全局记忆。请求沿用会话已有的消息和工具声明。模型根据当前可见内容提出修改，由宿主附上目标文件的当前文本及必要的历史片段。首版不实现跨会话批量整理。

整理回合禁用通用 execute，使用当前上下文和宿主提供的只读资料。模型以文本补丁提出修改，客户端在应用前展示差异，并将写入范围限定为选定目录下的记忆文件。AGENTS.md 不在提案范围内。若磁盘内容已变化，客户端使用当前文件重新展示差异。用户拒绝时不写文件，接受时只更新磁盘。提案本身作为对话内容可见，入口文件要到 /reload 或新建会话后才会成为静态前缀的一部分。

### 7.3　入口文件的篇幅

上下文统计分别显示两份入口快照的行数及词元数。缺少对应分词器时，界面明确标注估算值。任一文件超过 100 行或 1,500 个词元时，界面提示用户将细节移入主题文件，下一次主动整理时也会附上该建议。超过阈值不会截断文件或自动发起模型调用。

### 7.4　上下文估算与显式压缩

`praxis --session SESSION_ID context` 与 `run "/context"` 只读取本地历史，显示当前估算输入、模型窗口、输出预留和输入预算，以及摘要来源的最后一个 seq，不访问模型。

`praxis --session SESSION_ID compact` 与 `run "/compact"` 在没有可压缩的完整历史时直接返回。存在可压缩历史时，Praxis 通过会话已有 Provider 发起一次 `tool_choice=none` 请求。请求包含上一份摘要、新增历史和最近完整回合，模型可自行选择表达方式，概括目标、约束、决策、已完成工作、阻塞、下一步和文件。Rust 只负责来源 seq、预算、最近完整回合和调用配对，不解析摘要标题。成功响应原样保存为新的摘要，SQLite 检查点只记录摘要以及 `from_seq`、`to_seq`、`tail_start_seq`。模型、流或协议失败时保留上一份摘要，不覆盖检查点，也不触发项目检查。

普通回合不会为压缩额外请求模型。超出输入预算时，先缩短旧工具输出；仍超出时按完整回合删减旧历史，并加入历史 seq 范围、初始用户目标和保留的近期原文。当前请求、当前回合以及每个函数调用与结果必须保留在同一段历史中。全部本地裁剪仍无法容纳时返回可操作错误。


# 8　Code Mode 执行协议

模型只调用 execute，参数为包含 code 字符串的 JSON 对象。code 是标准 JavaScript 异步函数体。Rust 启动 Bun 子进程，将宿主对象 praxis 作为参数传入。下列 TypeScript 声明同时用于接口说明和编辑器提示，运行过程中无须调用 tsc。

```typescript
interface Praxis {
  shell(command: string): Promise<{
    exitCode: number; outputId: string;
  }>;
  output: {
    lines(id: string, opts: {
      contains?: string; limit: number;
    }): Promise<string[]>;
  };
  history: {
    read(after: number, limit: number): Promise<{
      seq: number; kind: string; text: string;
    }[]>;
  };
}
declare const praxis: Praxis;
```

### 8.1　宿主与工作进程的通信

标准输入输出采用 UTF-8，每行一条 JSON 消息。宿主先发送 run，子进程用 call 请求操作，宿主用 result 按 id 回传，子进程最后提交 done 或 error。协议编号只在本次执行内有效，命令输出编号在会话内长期有效。下面展示一次调用的主要消息。

```json
{"type":"run","code":"return await praxis.shell('pwd')"}
{"type":"call","id":1,"method":"shell","args":["pwd"]}
{"type":"result","id":1,"value":{"exitCode":0,"outputId":"o1"}}
{"type":"done","value":{"exitCode":0,"outputId":"o1"}}
```

### 8.2　输出与取消

Rust 将 shell 的标准输出和错误输出按接收顺序写入同一文件。lines 按字面子串筛选，保持行序。history.read 只读取当前会话中大于 after 的记录。超出 result_bytes 时保存完整结果，回传含 outputId、preview 和 truncated 的有效 JSON。程序日志走标准错误通道。用户取消或超时时，宿主终止本次调用及其派生的命令进程组，并记录结束原因。

Bun 在当前用户权限下运行，仅适合可信开发环境。整理记忆时保留原工具声明并以 tool_choice=none 禁止工具调用，宿主只解析补丁并等待用户确认，不执行返回的程序。

# 9　模型协议与离线测试数据

### 9.1　请求和响应的映射

模型适配器向配置端点发送 POST 请求。首版使用 Responses 协议，设置 stream=true、store=false，input 中保留按顺序排列的用户消息、模型输出项和工具结果。工具声明为 type=function、name=execute，参数模式只包含必填字符串 code，additionalProperties 为 false。普通请求使用自动工具选择。有关字段参见 [Responses 工具调用说明](https://developers.openai.com/api/docs/guides/function-calling/)。

文本增量可以直接显示。只有收到完整的 response.completed 后，才将其中的 response.output 作为本轮正式输出。遇到 function_call 时解析 arguments，按出现顺序逐个执行。每个调用对应一条 function_call_output，其 call_id 沿用原值，output 为程序结果序列化后的字符串。需要回传的推理项与函数调用一起保留。处理完全部调用后，再向模型发起下一次请求。

### 9.2　离线用例 turn_smoke

以下数据模拟适配器输出的两个完整响应，省略与测试无关的网络字段。测试替身只负责返回预设数据和捕获请求，不能替代真实的进程执行及历史存储。

```json
[
  {"output":[{"type":"function_call","name":"execute",
    "call_id":"c1",
    "arguments":"{\"code\":\"const x=await praxis.shell('printf praxis');return await praxis.output.lines(x.outputId,{limit:1})\"}"}]},
  {"output":[{"type":"message","role":"assistant",
    "content":[{"type":"output_text","text":"praxis"}]}]}
]
```

第二次请求应恰好携带一条与 c1 对应的工具结果，解析 output 后得到仅包含字符串 praxis 的数组。最终答复为 praxis。若只断言最终字符串，预设响应即使没有执行命令也会使测试通过。

### 9.3　终止条件

完整响应没有工具调用且包含最终文本时结束推理。若发生网络中断或仅收到不完整的调用参数，应将本轮标记为未完成，保留已提交事件，不执行残缺的程序。遇到模型窗口容量不足时提示用户开启新会话，首版不在后台改写旧消息。

# 10　持久化、终端重连与项目检查

### 10.1　SQLite 初始结构

数据库位于状态目录下的 history.db。下列结构可直接保存为 migrations/001.sql。事件 payload 保存 JSON 文本，快照中的 body 保存静态内容与来源路径。config 仅保存可恢复的非敏感选项。

```sql
PRAGMA journal_mode=WAL;
CREATE TABLE sessions(
  id TEXT PRIMARY KEY, workspace TEXT NOT NULL,
  config TEXT NOT NULL, snapshot_id TEXT NOT NULL);
CREATE TABLE snapshots(
  id TEXT PRIMARY KEY, session_id TEXT NOT NULL,
  body TEXT NOT NULL);
CREATE TABLE events(
  session_id TEXT, seq INTEGER, turn_id TEXT NOT NULL,
  kind TEXT NOT NULL, payload TEXT NOT NULL,
  PRIMARY KEY(session_id, seq));
CREATE TABLE artifacts(
  id TEXT PRIMARY KEY, session_id TEXT NOT NULL,
  path TEXT NOT NULL, size INTEGER NOT NULL);
```

空数据库依次执行 migrations/001.sql 和 migrations/002.sql，初始化后的当前 schema 版本为 2。已有版本 1 的数据库不执行升级，打开时直接报不支持。

每个会话由单个写入者分配递增序号。最小事件集为 user_message、model_output、execution_started、execution_finished 和 turn_finished。开始与结束记录共享 execution_id，结束记录携带 call_id 和工具结果。先提交开始记录，再启动进程。新快照与 sessions 指针在同一事务内更新。原始输出文件按 artifacts 表中的相对路径定位。

### 10.2　重连与恢复

daemon.sock 使用逐行 JSON。客户端以 attach、session_id 和 after 订阅，先建立实时订阅，再补读序号大于 after 的持久化事件，按 seq 去重。文本增量只供在线显示。cancel 必须指定当前 turn_id。若服务启动时只发现开始记录，则将该调用标为结果未知，恢复会话时不得自动重放。

### 10.3　检查与修复的顺序

仅在配置检查命令的普通回合比较工作区。记录 HEAD、索引差异和已修改及新增文件的内容摘要，以识别已有脏文件的后续编辑。没有变化时跳过检查。失败时展示退出码和日志。repair_rounds 为 1 时可将失败反馈给主模型一次，随后复查一次并结束。整理记忆和重新加载均跳过检查。

# 11　编码任务、依赖顺序与完成条件

首版使用一个 Cargo 包，lib.rs 导出运行时接口，main.rs 负责参数解析与终端输出。可采用 Tokio、Serde、serde_json、rusqlite、clap、toml 和 reqwest。以现有锁文件为准。测试使用临时工作区和状态目录，禁止依赖本机个人配置或真实付费端点。

### M1　运行一次包含工具调用的离线对话

创建 src/agent.rs、provider.rs、runtime.rs、history.rs 和 runtime/worker.mjs。先写 tests/turn_smoke.rs，让测试替身按第 9 节返回响应。Agent 循环只依赖接收请求并返回完整输出项的 Provider 接口。运行进程、读写输出及记录 SQLite 事件均采用实际实现。先只实现 shell 与 output.lines。通过后检查数据库中调用编号配对，退出后重新打开数据库仍能读到最终答复。

### M2　接入配置与真实模型协议

实现 src/config.rs 和 provider/responses.rs，补齐 run 与 config show --sources。以本地 HTTP 测试服务分段返回 SSE，覆盖同一 JSON 被拆分到两个网络块、工具调用后续传和响应中断。验收命令为 cargo test --test responses 和 cargo test --test config。验证命令行高于环境变量，项目文件无法替换网关地址，配置输出不包含密钥。

### M3　恢复会话并接入项目文档

实现 src/context.rs、history.read、/reload、/refine 与项目检查。通过 cargo test --test session 验证修改磁盘后恢复旧快照、显式刷新、拒绝补丁不写文件以及接受补丁不替换旧快照。用固定失败脚本确认默认零次修复，启用后最多一次修复。配置缺失时不扫描工作区。

### M4　支持终端重连

实现 src/daemon.rs 和 client.rs。以 praxis daemon start 启动常驻服务，服务存在时 run 交由服务处理，否则使用进程内执行。仅服务托管的任务支持断开后继续运行。通过 cargo test --test reconnect 验证两次连接只执行一次命令，取消后没有遗留进程。最后运行 cargo fmt --check 和 cargo test，报告已通过的测试、未实现的接口和下一条可执行命令。

每个里程碑独立交付。若用户只要求 M1，完成后即停止，不提前建设后续模块。真实模型调用不作为离线开发的交付前提。
