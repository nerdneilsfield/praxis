# ACP · 编辑器标准协议接入

[设计哲学](SPEC.md) · [Core](core.md) · [CLI](cli.md) · [TUI](tui.md) · [Daemon](daemon.md)

用户可以在编辑器侧栏发起重构后合上编辑器，会话由后台 Daemon 持续持有；随后既能从终端运行 `praxis session attach` 观察进展，也可再次在编辑器重新载入同一个会话继续对话。

[ACP](https://agentclientprotocol.com)（Agent Client Protocol）定义了编辑器与智能体之间通过标准输入输出交换的 JSON-RPC 协议。编辑器启动 `praxis acp` 后，通过官方 `agent-client-protocol` crate 进行双向协议交互。

## 位置与配置继承

`praxis acp` 与 CLI、TUI 平级，是 Daemon 的普通 JSON-RPC 客户端之一：它不持有会话状态，也不直接调用大模型，负责把编辑器发来的 ACP 请求映射为 Daemon JSON-RPC 调用（详见 [Daemon](daemon.md) 与 [RPC](rpc.md)），再把订阅事件流转化为 ACP `session/update` 通知。Daemon 未运行时，`praxis acp` 会自动拉起本机后台（传入 `--remote` 时转发到远端 Daemon）。

启动参数按 CLI 规则沿用：`acp` 之前传入的 `--model`、`--effort`、`--base-url`、`--config` 会应用到本次连接新建的会话上；工作区取自每次 `session/new` 请求中的 `cwd`。项目信任边界与 CLI 一致，未授权的项目跳过扩展读取且不会在 ACP 通道内交互弹窗，需预先在终端完成 `praxis trust allow` 与 `praxis auth login`。

## 方法映射

| ACP 方法 | Daemon RPC 与行为 |
| --- | --- |
| `initialize` | 声明支持 `loadSession`；提示词能力声明支持普通文本及嵌入资源，不支持图片与音频 |
| `session/new` | 以请求 `cwd` 为工作区调用 Daemon `session/create`，记录并返回生成的 `session_id` |
| `session/load` | 调用 `session/subscribe`（`after = 0`）补读全部已提交事件并转为 `session/update`，收到 `state`（`caught_up: true`）后结束订阅并返回 |
| `session/prompt` | 先调 `session/show` 读取 `last_seq` 并从该序号建立 `session/subscribe`，再拼接文本块与资源内容调用 `turn/start`，持续消费推送直到收到匹配 `turn_id` 的终结事件 |
| `session/cancel` | 对当前回合的 `turn_id` 发起 `turn/cancel`；若取消指令在 `turn/start` 返回 `turn_id` 之前到达，先标记待取消并于拿到编号后立即补发取消 |

提示词转换规则：文本块原样拼接；资源链接格式化为 `[<name>](<uri>)`，嵌入文本资源附加资源 URI 与原文，各自独立成行。

## 事件到 `session/update` 映射

实时回合与历史回放采用一致的事件转换规则：

| Daemon 订阅事件 | ACP `session/update` |
| --- | --- |
| `delta` | `agent_message_chunk` |
| `execution_started` | `tool_call`，`kind` 为 `execute`、`status` 为 `in_progress`，标题取命令行或代码块首个非空行 |
| `execution_finished` | `tool_call_update`，成功记 `completed`，出错、未知结果或非零退出码记 `failed`；内容截断为 4000 个字符 |
| `decision_opened`（`kind: "write"`） | 先发 `tool_call`（`kind: edit`、`status: pending`、标题 `Write <path>` 与 diff 内容），再向编辑器请求 `session/request_permission` |

`session/load` 回放已提交历史时，除上表外还将 `user_message` 转为 `user_message_chunk`，把 `model_output` 中的输出文本段转为 `agent_message_chunk`；实时回合中编辑器已显示用户文本且增量已通过 `delta` 发送，因此不再重复推送这两项。

## 回合终止与权限确认

| Daemon 终结事件 | ACP `stopReason` 或结果 |
| --- | --- |
| `turn_finished` | `end_turn` |
| `turn_cancelled` | `cancelled` |
| `turn_failed`（`reason: "output_limit"`） | `max_tokens` |
| 其他 `turn_failed` 或连接断开 | 返回 JSON-RPC 错误，`data` 携带失败原因 |

文件写入需要人工确认时，ACP 服务向编辑器提供 `allow`（Allow once）与 `reject`（Reject）两个选项。只有明确选择 `allow` 才向 Daemon 发送 `decision/answer`（`accepted: true`）；编辑器取消请求或断开连接均按拒绝应答。若同一待决定事项已由终端或远程 Bridge 提前解决，Daemon 对后到的应答返回 `already_resolved`。回放和取消只停止后续工作，已经落盘的工具修改与执行记录保留在会话历史中。

## 当前协议边界

| 能力项 | 当前行为 |
| --- | --- |
| 客户端 `mcpServers` | `session/new` 与 `session/load` 传入的客户端 MCP 配置不会被接入，仅向 `stderr` 输出提示，实际工具继续由 Praxis 的 `mcp.json` 提供 |
| 媒体内容与参数切换 | 不支持图片和音频内容块，也不暴露 `session/set_model` 与 `session/set_mode` |
| 加载运行中的会话 | `session/load` 追平已提交历史后即返回就绪，不再持续流式跟踪当前仍在执行的回合；需要跟踪时可从终端运行 `praxis session <ID> attach` |
