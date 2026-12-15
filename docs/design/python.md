# Python 库 · 用程序调用运行时

[设计哲学](SPEC.md) · [Core](core.md) · [Agents](agents.md)

模型在 Python 解释器里写程序。程序要查历史、取完整输出、调用 MCP 工具或派生子智能体时，今天只能经子进程运行 `praxis host ...`，再解析它打印的 JSON。每次调用多起一个进程，结果是字符串，错误只能按文本匹配，也无法同时等待几个子智能体。

`praxis` 库把这些宿主能力变成 Python 里的 async 函数。模型可以并发派生子智能体，用普通的 `asyncio` 组合等待、超时和失败处理，把结果当作 Python 对象继续计算。这是“工具是函数”“委派也是函数”在 Python 里的直接形式。

## 进入解释器

库的源码随二进制内嵌（`include_str!`）。Python 解释器启动时，Core 把它写到状态目录下以内容哈希命名的目录，启动脚本把该目录插到 `sys.path` 最前面，导入 `praxis` 并放进全局命名空间。模型不需要 `import` 就能使用，也不依赖 pip。

库只使用标准库。库文件与宿主由同一个二进制写出，Daemon 换了二进制会重启解释器，所以两侧的协议总是同一版本，不做版本协商。

Bash 解释器里继续使用 `praxis host ...` 子命令。两者调用同一套宿主请求，行为一致。

## 调用约定

全部函数都是 `async def`。解释器已经支持顶层 `await`，模型直接写 `await praxis.delegate(...)`，并发时写 `asyncio.gather(...)`，限时用 `asyncio.timeout(...)`。库不提供同步版本，同步版本要么另开事件循环，要么占一个线程，维护两套接口的收益不足以抵消。

宿主连接只在一次执行（一个代码块）期间存在：执行开始时创建 `PRAXIS_HOST` 和 `PRAXIS_CALL_TOKEN`，执行结束时销毁。库在每次调用时读取这两个变量，不在导入时缓存。由此有两条规则：

- 句柄可以跨代码块保存。`Agent`、`Process` 等对象只保存 ID，下一个代码块里仍可调用它们的方法。
- 等待必须在同一个代码块里完成。代码块结束时还没完成的协程和异步迭代器不会继续运行；下一个代码块里继续使用它们会得到 `PraxisError`。需要跨代码块继续时，重新调用 `wait` 或 `events(after=...)`。

在执行之外调用库函数，抛出 `PraxisError("praxis 只能在执行中的程序里使用")`。

## API

```python
# 子智能体，语义见 agents.md
async def spawn(prompt: str, *, name: str | None = None, model: str | None = None,
                effort: str | None = None, detach: bool = False) -> Agent
async def delegate(prompt: str, *, model=None, effort=None) -> str   # spawn 后 wait，取消时一并取消子智能体
async def wait(agents: list[Agent], *, any: bool = False, timeout: float | None = None) -> list[Agent]
async def agents() -> list[Agent]                 # 当前会话派生的子智能体
parent: Agent | None                              # 当前会话是子智能体时，指向所有者

class Agent:
    id: str; name: str | None
    async def status(self) -> Status              # running / idle / failed / cancelled，及用量
    async def wait(self, *, timeout: float | None = None) -> str   # 本次回合的答复
    async def send(self, text: str, *, how: str = "queue") -> int  # queue / steer / redirect，返回 seq
    async def cancel(self) -> None
    def events(self, *, after: int = 0) -> AsyncIterator[Event]    # 子会话事件，可补读

# 历史与输出
history.read(*, after: int = 0, limit: int | None = None) -> list[Event]
output.lines(id: str, *, offset: int = 0, contains: str | None = None, limit: int | None = None) -> Page

# 后台进程
process.start(command: str) -> Process
Process.read(*, offset: int = 0, limit: int | None = None) -> Chunk
Process.wait(*, timeout: float | None = None) -> int
Process.stop() -> int

# 扩展
mcp.servers() -> list[str]
mcp.tools(server: str) -> list[Tool]
mcp.call(server: str, tool: str, /, **args) -> Any
skills.list() -> list[Skill]
skills.read(name: str) -> str

# 上下文
context.usage() -> Usage
context.fold(through: int | None = None) -> int
context.unfold() -> None
context.pin(seq: int) -> None
context.unpin(seq: int) -> None
```

返回值是 `dataclass`，字段名与宿主 JSON 一致，因此有的用驼峰（`nextOffset`、`taskId`、`exitCode`），`Usage` 用宿主现在实际返回的 `meter` 和 `seq`。`skills.read` 返回正文文本，`context.fold` 返回折叠到的 seq，`context.unfold` 返回 `None`。

`mcp.call` 把关键字参数序列化为 JSON 对象。结果若 `isError` 为真，抛出 `McpError`，消息是 text 内容。否则有 `structuredContent` 就返回它；否则把 `type` 为 `text` 的 content 按顺序拼接，能 `json.loads` 就返回解析结果，否则返回字符串。都没有时返回原始对象。

`Process.wait` 由库每 0.05 秒轮询一次 `read`，直到 `exitCode` 不是 `None`，宿主不新增请求。`timeout` 到时抛出内置 `TimeoutError`。

库源码是 `src/python/praxis/__init__.py`。解释器启动时按内容的 SHA-256 写到状态目录的 `<hash>/praxis/__init__.py`，并把 `<hash>` 目录放进 `PRAXIS_PYTHON`。启动脚本把这个目录插到 `sys.path` 最前面。

## 错误

宿主的错误响应从字符串改为 `{"error":{"code","message"}}`。库按 `code` 抛出对应异常。除 `invalid` 外都继承 `PraxisError`。`invalid` 用内置 `ValueError`，因为参数错误和宿主故障不是同一类；这和上一句“全部继承”不一致，以这张表为准。表里没有的 code，以及宿主尚未归类的失败，都用 `failed`。凭据不符时宿主不写响应，库收到空连接后抛出 `PraxisError("宿主没有返回响应")`。

| code | 异常 | 例子 |
| --- | --- | --- |
| `not_found` | `NotFound` | 输出、会话、技能或 MCP 服务不存在 |
| `invalid` | `ValueError` | 参数不合法，例如 seq 超出范围 |
| `denied` | `Denied` | 操作不在当前会话的权限内，例如嵌套派生，或用 `agent.*` 操作别人的子会话 |
| `busy` | `Busy` | 目标会话正在执行不能并行的操作 |
| `limit` | `LimitExceeded` | 超出用户设定的并发上限 |
| `failed` | `AgentFailed` | 子智能体的回合失败，`message` 是失败原因 |
| `cancelled` | `Cancelled` | 子智能体的回合被取消 |
| `mcp` | `McpError` | MCP 服务返回错误 |

用户取消当前回合时，宿主终止整个解释器进程组。Python 代码看不到异常，这和今天的行为一致。

## 宿主协议的变化

协议仍是每次调用一条 Unix socket 连接，请求是 `[token, Request]`。变化有三处：

1. 请求类型从 clap 的命令定义中独立出来，成为单独的 serde 枚举。`praxis host` 子命令负责把命令行参数转换成它。协议由该枚举定义，在 [Core](core.md) 中列出。
2. 错误响应带 `code`。
3. `agent.wait` 和 `agent.events` 允许在最终结果之前写出多行 `{"event":...}`。客户端断开连接只结束这一次等待，不影响子智能体。

新增的请求见 [Agents](agents.md#宿主请求)，另加 `session.pin` 和 `session.unpin`。这两条的宿主结果是 `{"seq":N}`；Python 的 `context.pin` / `context.unpin` 成功时返回 `None`。`delegate` 在库内是 `spawn` 后立即 `wait`，省略的 `model` 和 `effort` 不放进 `agent.spawn`，并显式发送 `notify: false`。这个协程被取消时，库先调用子会话的 `cancel`，再把取消继续抛出。`praxis host delegate` 是同名组合命令，依次发送这两条请求，成功时只打印结束的那一项。

`wait` 和 `Agent.wait` 的 `timeout` 以秒计，传给宿主时四舍五入成毫秒。宿主结果里 `timed_out` 为真时抛出内建 `TimeoutError`。`finished` 中 `status` 为 `failed` 或 `cancelled` 时，分别抛出 `AgentFailed` 和 `Cancelled`，消息是 `reason`。`wait` 返回已经结束的那些 `Agent`，顺序与 `finished` 相同。

`praxis.parent` 在每次访问时读取环境变量 `PRAXIS_PARENT`。运行时启动 Python 解释器时，若当前会话有所有者，就把所有者的会话 ID 写入该变量；顶层会话会去掉这个变量，`parent` 为 `None`。这个 `Agent` 的 `id` 是所有者的会话 ID，发给宿主的 `session_id` 固定为 `parent`。

`praxis.session(ref)` 返回 `Session`。`Agent` 是它的子类，只多 `wait`。`status`、`send`、`cancel`、`events`、`watch`、`unwatch`、`control` 和 `ask` 走 `session.*`。`sessions()` 对应 `session.list`。`send` 和 `spawn` 的 `notify` 默认真：目标回合结束、失败或打开待决定事项时，用 `queue` 把答复全文送回。`Session.ask(text, timeout=...)` 的 `timeout` 以秒计，和 `wait` 一样四舍五入成毫秒；超时抛出 `TimeoutError`。`praxis.reply(question_id, text)` 回答这个问题。`spawn(..., worktree=True)` 让子会话使用独立的 git worktree，省略或为假时不发送该字段。`spawn(..., group="name")` 指定子会话的组，省略或空字符串时不发送该字段，子会话加入当前会话所在的组。`await praxis.group(name)` 取得或创建组并返回 `Group`，方法是 `add`、`members`、`send`、`wait`、`cancel`。`send` 的 `to` 默认 `@all`，也可以是 `@idle`、`@running` 或 `@<组名>`。`Group.wait` 的 `timeout` 同样以秒计。引用的解析和回调由 Daemon 完成，见 [Agents](agents.md#会话之间)。worktree、提问和组见 [Orchestration](orchestration.md)。

## 系统提示

系统提示常驻库已经加载、模块名 `praxis`、`await praxis.history.read(limit=20)`，以及并发 `spawn` 两个子智能体再分别 `wait` 并打印答复的例子。完整说明由 `help(praxis)` 和各函数的 docstring 提供。MCP 工具的参数结构由 `mcp.tools(server)` 按需取得，不进入系统提示。

## 权限

库能做的事不超过当前回合。宿主按 `PRAXIS_CALL_TOKEN` 确定调用方的会话和回合，不接受模型传入的调用方身份。库不做额外校验，所有检查在宿主侧完成。

## 测试

Python 侧用 `asyncio.start_unix_server` 起一个假宿主，验证请求格式、错误映射和流式事件，不依赖 Rust。Rust 侧的集成测试在真实解释器里运行一段使用 `praxis` 的代码，覆盖并发派生、跨代码块保存句柄、父回合结束时取消子智能体，以及执行外调用报错。
