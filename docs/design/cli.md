# CLI · 把一次行动交给脚本

[设计哲学](SPEC.md) · [Core](core.md) · [TUI](tui.md) · [Daemon](daemon.md)

用户在终端提出一个目标，CI 也可以从脚本提交同一个目标。两者调用相同的 Core。CLI 负责把参数翻译成明确的意图，把结果交给下一个程序。

## 当前入口

在交互终端运行 `praxis` 打开 [TUI](tui.md)。没有终端和命令时打印帮助。单次调用使用 `run`，已有工作用会话 ID 接续。

```sh
praxis run "找出发布流程中最耗时的步骤"
praxis session list
praxis run --session "$id" "保留调试符号，重新比较两种打包方式"
praxis session usage "$id"
praxis resume "$id"
```

这里的两条消息属于先后两个回合。若第一条仍在运行，用户可以先通过 `session attach` 查看进度。向正在执行的回合补充要求是另一项操作，见命令表中的“在运行中交付消息”。

### 原文与控制操作

`praxis models` 查询模型目录。`praxis run '/models'` 将这七个字符作为消息交给模型。CLI 子命令和 TUI 斜杠命令分别解析，向 Core 提交相同含义的结构化操作。脚本无须了解终端的交互语法。

### 命令如何查找

clap 的命令声明提供用法和参数。顶层帮助展示可做的事，下一层帮助解释操作对象。例如 `praxis session --help` 列出会话操作，`praxis session attach --help` 解释如何从某个事件序号继续。

| 用户意图 | 当前命令 |
| --- | --- |
| 开始或继续 | `run <PROMPT>`、`tui`、`resume [ID]`，省略 ID 时继续当前工作区最近创建的会话 |
| 查找与跟随 | `session list`、`session attach <ID> [--after N]`、`session cancel <ID> <TURN>` |
| 使用已有成果 | `session fork <ID>`、`session copy <ID>`、`session revert <ID>` |
| 查看请求成本 | `session context <ID>`、`session usage <ID>` |
| 在运行中交付消息 | `session queue <ID> [TEXT] [--drop SEQ]`（不带 TEXT 时列出待交付消息）、`session steer <ID> <TEXT> [--turn TURN]`、`session redirect <ID> <TEXT> [--turn TURN]` |
| 调整后续输入 | `session fold <ID> [THROUGH]`、`session unfold <ID>`、`session compact <ID>`、`session reload <ID>`、`session refine <ID> [--global]`、`session distill <ID> <GOAL>` |
| 选择模型 | `models [--refresh]`、`model [NAME]`、`effort [LEVEL]` |
| 管理授权 | `login <PROVIDER>`、`logout <PROVIDER>`、`auth status` |
| 查看环境 | `config show [--sources]`、`skills`、`mcp list`、`diff` |
| 工作区信任 | `trust`、`trust status`、`untrust` |
| 后台托管 | `daemon` 下的 `start`、`stop`、`restart`、`status`、`sessions`、`run` |
| 诊断 | `status`、`doctor`、`version`、`--version` |

`--workspace`、`--config` 和 `--state-dir` 选择环境。`--model` 和 `--base-url` 指定本次调用的模型和端点。`--session` 指向已有会话。会话子命令直接接收位置参数 ID。

登录保存凭据。列出模型和查询当前选择无需新建会话。设置模型或推理强度时，指定会话就更新其选择，省略会话就创建一个并报告 ID。

## 结果交给谁

标准输出承载答复和查询结果。订阅输出逐行 JSON，程序可以保存最后一个已消费的事件序号。标准错误承载进度、会话 ID、交互提示和错误。退出码 0 表示命令成功，1 表示执行失败，2 表示命令用法错误。任务最终是否符合用户要求取决于交付物。

`status` 回答当前在用什么，`doctor` 解释模型、凭据、信任和运行依赖。后台生命周期操作只需要状态目录。没有登录、模型不可用或配置写错时，帮助和后台管理仍可使用。

## 演进方向

**让程序消费结构化结果。** 单次结果由 JSON 返回，事件流使用 JSONL。运行、用量、上下文和状态引用相同的会话、回合与产物标识。成本未知时原样表达，调用方无需从展示文字猜测。

**让另一个终端能接手。** 跨工作区状态按[需要人关注的程度](tui.md#人在别处时)排列，给出继续工作的命令。查看进度和已有结果可以与当前写入并行。

**固定原话。** 以下命令为规划接口，语义见 [Core](core.md) 和 [Daemon](daemon.md)。

| 操作 | 目标命令 |
| --- | --- |
| 固定或解除一条原话 | `session pin <ID> <SEQ>`、`session unpin <ID> <SEQ>` |

提交 queue、steer 或 redirect 后会收到消息序号，steer 和 redirect 还会收到目标回合，随后通过 attach 查看交付结果。可用 `--turn` 指定 steer 和 redirect 的目标回合，与活动回合不一致时拒绝。省略时绑定受理时的活动回合。

**脚本调用宿主。** 目标接口由当前宿主连接提供会话编号。模型脚本用 `praxis session fold --through 20`，外部终端用 `praxis session fold <ID> --through 20`。位置参数始终指会话，折叠位置由命名选项表达。当前版本的写法仍见上表。

`praxis skills` 扩展为 `praxis skills list` 和 `praxis skills read <NAME>`，无参时列出目录。`praxis mcp list` 列出服务，`tools` 和 `call` 访问指定服务。输出、历史、进程和委派命令见 [Core 的宿主接口](core.md#哪些能力仍然需要宿主)。

交互方向是让 Ctrl+C 取消本次 run，管道断开只释放订阅。用户可以重新连接后台任务。
