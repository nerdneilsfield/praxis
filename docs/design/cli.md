# CLI · 一次调用表达一个意图

[Praxis 设计规范](SPEC.md) · [Core](core.md) · [TUI](tui.md) · [Daemon](daemon.md)

CLI 面向 shell、脚本和其他程序。调用者应当能从命令看出操作对象，从标准输出取得结果，从退出状态决定下一步。解析、补全提示和分层帮助由 clap 的同一份声明生成。

## 入口

- 在交互终端运行 `praxis` 直接进入 TUI。没有交互终端且未指定命令时打印帮助。显式入口为 `praxis tui`。
- `praxis run <PROMPT>` 完成一次任务。引号内的换行、空格和斜杠属于原文。例如 `praxis run '/models'` 向模型发送这段文字，`praxis models` 才查询目录。
- `praxis resume [ID]` 进入指定会话，省略 ID 时继续当前工作区最近创建的会话。脚本通过 `praxis run --session ID <PROMPT>` 明确指定目标。
- `praxis --help` 给出一条用法、一级命令及用途。`praxis session --help` 展开会话操作。`praxis session attach --help` 只解释订阅需要的参数。帮助、版本和参数错误在加载配置前处理。

## 命令空间

下表省略可执行文件名。高频操作直接调用，具有独立生命周期的对象拥有自己的子命令。斜杠命令只属于 TUI。

| 调用 | 结果 |
| --- | --- |
| `run <PROMPT>` · `tui` · `resume [ID]` | 一次性执行、进入交互、继续会话 |
| `session list` | 当前工作区的可恢复会话 |
| `session attach <ID> [--after N]` | 逐行输出事件，从指定序号之后开始，跟随当前回合至结束 |
| `session cancel <ID> <TURN>` | 只取消指定会话的目标回合 |
| `session fork <ID>` · `session copy <ID>` · `session revert <ID>` | 输出新会话 ID、复制最近答复、展示并确认回滚 |
| `session context <ID>` · `session usage <ID>` | 上下文预算、模型用量和费用 |
| `session compact <ID>` · `session reload <ID>` · `session refine <ID> [--global]` | 压缩、重新加载、整理记忆 |
| `models [--refresh]` · `model [NAME]` · `effort [LEVEL]` | 列出或刷新目录，查询或设置会话选择 |
| `login <PROVIDER>` · `logout <PROVIDER>` · `auth status` | 授权、退出授权、查看登录状态 |
| `config show [--sources]` · `trust [status]` · `untrust` | 查看配置及来源，信任、查询或撤销工作区信任 |
| `skills` · `mcp list` · `diff` | 查看可用知识、服务配置和相对 HEAD 的 Git 差异 |
| `daemon start` · `stop` · `restart` · `status` · `sessions` · `run` | 后台生命周期、活动任务和前台运行，详见 [Daemon](daemon.md) |
| `status` · `doctor` · `version` | 查看当前状态、定位配置问题、打印版本 |

`--workspace`、`--config`、`--state-dir` 定位运行环境。`--model`、`--base-url` 指定本次调用的模型与端点。`--session` 将运行、查询或选择操作指向已有会话。带位置参数 ID 的操作直接以该 ID 为准。

查询模型和推理强度不创建会话。设置选择时，指定会话就更新该会话，未指定则新建会话并报告 ID。登录保存授权，切换模型更新会话，两个动作可以独立完成。

## 输出与组合

标准输出承载最终答复、查询结果或事件流。会话 ID、运行进度、交互提示和错误写入标准错误。退出码 0 表示命令成功，1 表示执行失败，2 表示命令用法错误。管道消费者提前关闭时正常退出。

`status` 说明正在使用哪个工作区、会话、模型和后台。`doctor` 进一步检查凭据来源、模型可用性、工作区信任和执行依赖。诊断只报告凭据状态，默认不请求模型。后台管理独立于模型配置，配置损坏时仍能停止服务。

## 效率目标与规划接口

会话用量报告按顺序显示请求用途和估算费用。用户可以仅凭报告区分推理、压缩和记忆整理。状态概览按待决定、受阻、运行中、最近完成排列，给出可继续操作的会话 ID。

规划中的操作沿用会话命名空间。`session steer <ID> <TEXT>` 补充当前任务的要求，`session distill <ID> <GOAL>` 委托生成脚本或 Skill。沿用现有会话查询和订阅命令。

详见[效率计划](../plans/2026-12-14-agent-efficiency.md)。

## 验收

- 在没有配置和凭据的临时目录中运行帮助、版本、状态和诊断。均能给出本地结果，不启动模型请求。
- 分别通过直接执行和常驻服务提交以斜杠开头的提示词。模拟端点收到相同原文。查询目录时端点没有收到聊天请求。
- 用一个终端运行任务，用另一个终端查看活动任务并订阅。关闭订阅后任务继续，按回合 ID 取消后可以再次使用同一会话。
