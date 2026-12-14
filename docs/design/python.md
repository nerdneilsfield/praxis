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

返回值是 `dataclass`，字段名与 [Core](core.md) 的宿主响应一致。`mcp.call` 的参数由库序列化为 JSON，结果按 MCP 返回的内容解析。`Process.wait` 由库轮询 `read` 实现，宿主不新增请求。

## 错误

宿主的错误响应从字符串改为 `{"error":{"code","message"}}`。库按 `code` 抛出对应异常，全部继承 `PraxisError`：

| code | 异常 | 例子 |
| --- | --- | --- |
| `not_found` | `NotFound` | 输出、会话、技能或 MCP 服务不存在 |
| `invalid` | `ValueError` | 参数不合法，例如 seq 超出范围 |
| `denied` | `Denied` | 操作不在当前会话的权限内，例如控制别人派生的会话 |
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

新增的请求见 [Agents](agents.md#宿主请求)，另加 `session.pin` 和 `session.unpin`。`delegate` 请求删除，由库组合 `spawn` 和 `wait` 实现；`praxis host delegate` 保留为同名的组合。

## 系统提示

系统提示只常驻一小段：库已经加载、主要模块的名字，以及一个并发派生两个子智能体再汇总结果的例子。完整说明由 `help(praxis)` 和各函数的 docstring 提供，模型需要时查看。MCP 工具的参数结构由 `mcp.tools(server)` 按需取得，不进入系统提示。

## 权限

库能做的事不超过当前回合。宿主按 `PRAXIS_CALL_TOKEN` 确定调用方的会话和回合，不接受模型传入的调用方身份。库不做额外校验，所有检查在宿主侧完成。

## 测试

Python 侧用 `asyncio.start_unix_server` 起一个假宿主，验证请求格式、错误映射和流式事件，不依赖 Rust。Rust 侧的集成测试在真实解释器里运行一段使用 `praxis` 的代码，覆盖并发派生、跨代码块保存句柄、执行外调用报错。
