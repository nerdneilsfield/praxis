# ACP · 让编辑器接入同一份工作

[设计哲学](SPEC.md) · [Core](core.md) · [CLI](cli.md) · [TUI](tui.md) · [Daemon](daemon.md)

用户在 Zed 的侧栏里让智能体重构一个模块，随后合上编辑器去开会。会话属于 Daemon，工作继续。回到终端，`praxis session attach` 能看到刚发生的一切，也可以在 Zed 里重新打开同一个会话，看到完整的对话。

[ACP](https://agentclientprotocol.com)（Agent Client Protocol）是编辑器与智能体之间的 JSON-RPC 协议。编辑器启动 `praxis acp`，经标准输入输出通信。协议类型和连接由官方 crate `agent-client-protocol` 提供。

## 位置

`praxis acp` 是又一个 Daemon 客户端，与 TUI、CLI 平级。它不持有会话，不运行模型，只做两件事：把 ACP 请求翻译成 [Daemon 的线格式](daemon.md#线格式)，再把返回的帧翻译成 `session/update`。会话由 Daemon 持有，`acp` 进程退出只释放订阅。Daemon 不在运行时，`acp` 按需启动它，规则与 TUI 相同。

配置沿用其他入口：`praxis --model … --base-url … acp` 的选项成为这个连接下所有会话的选项。工作区取自 `session/new` 的 `cwd`。项目未被信任时跳过项目文件，规则与 CLI 一致。`acp` 不询问信任，需要先用 `praxis trust` 记录。

## 方法

| ACP | praxis |
| --- | --- |
| `initialize` | 声明 `loadSession`。提示词支持文本、资源链接和嵌入资源，不支持图片和音频 |
| `session/new` | 以 `cwd` 为工作区加载配置，调用 `Session::create`，返回会话 ID |
| `session/load` | 向 Daemon `attach`，从序号 0 补读，按事件回放为 `session/update`，补读结束后返回 |
| `session/prompt` | 文本块原样拼接。资源链接写成 `[名称](uri)`，嵌入文本资源附上内容，各占一行。拼成的消息作为 `Command::Message` 提交 `run`，直到 `idle` |
| `session/cancel` | 用 `accepted` 帧给出的 `turn_id` 发 Daemon 的 `cancel`。`accepted` 之前收到的取消在它到达时执行 |

模型沿用会话已有的选择。`session/set_model`、模式和配置选项暂不提供。

## 事件到 update

| 来源 | update |
| --- | --- |
| `response.output_text.delta` | `agent_message_chunk` |
| `execution_started` | `tool_call`：kind 为 `execute`，状态 `in_progress`，标题取模型发出的 Bash 命令或 Python 代码的首个非空行 |
| `execution_finished` | `tool_call_update`：状态 `completed` 或 `failed`，内容是输出的前 4000 个字符。执行出错、结果未知或退出码非 0 为 `failed` |
| `decision_opened` 事件（`kind` 为 `write`） | 见下文的权限 |

`session/load` 回放已提交的事件，因此还包括 `user_message` 对应的 `user_message_chunk` 和 `model_output` 里的文本对应的 `agent_message_chunk`。实时回合不重复这两项：编辑器已经显示了用户输入，文本已经通过增量到达。

## 回合结果

| Core 事件 | `stopReason` |
| --- | --- |
| `turn_finished` | `end_turn` |
| `turn_cancelled` | `cancelled` |
| `turn_failed`，原因为 `output_limit` | `max_tokens` |
| 其他 `turn_failed`、`error`、`failed` | JSON-RPC 错误，`data` 带原因 |

## 取消与权限

取消只停止回合，已完成的调用和写入仍是事实，与 [TUI](tui.md) 里取消的含义一致。`session/cancel` 之后回合照常记录 `turn_cancelled`，`session/prompt` 以 `cancelled` 返回。

Daemon 要求确认写文件时（例如 `refine`），会话写入 `decision_opened`。`acp` 先发一个 kind 为 `edit`、内容为差异的 `tool_call`，再发 `session/request_permission`，选项是允许一次和拒绝，编辑器的回答经 Daemon 的 `decide` 提交。只有选中允许才回答接受；编辑器取消或请求失败都回答拒绝。别人先回答时，`decide` 得到 `already_resolved`，编辑器的回答不再生效。回合等待期间，待决定事项不因编辑器断开而关闭，见 [Daemon](daemon.md#待决定事项)。

## 暂不支持

- **客户端 MCP。** `session/new` 和 `session/load` 里的 `mcpServers` 不接入，只在标准错误输出一行说明。MCP 服务照旧来自 praxis 自己的配置。
- **图片和音频。** 初始化时声明为不支持，收到会返回参数错误。
- **模式和模型选择。** 不提供 `session/set_mode` 和 `session/set_model`。
- **回放时仍在运行的回合。** `session/load` 在 Daemon 报告追上进度时返回，不继续转发正在进行的回合。需要时用 `praxis session attach` 观察。

## 在 Zed 中配置

```json
{
  "agent_servers": {
    "Praxis": {
      "command": "praxis",
      "args": ["acp"]
    }
  }
}
```

全局选项写在 `acp` 之前，例如 `"args": ["--model", "gpt-5", "acp"]`。
