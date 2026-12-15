# Python 库 · 在解释器内调用运行时能力

[设计哲学](SPEC.md) · [Core](core.md) · [Agents](agents.md) · [Orchestration](orchestration.md)

模型在会话的 Python 3 解释器中编写代码时，运行时向全局空间预导入了只依赖 Python 标准库的异步 `praxis` 模块，使代码能够直接查询历史、读取输出、操作后台进程、调用 MCP 工具、管理上下文，以及并发派生和控制多个子会话。

该库与 Shell 中的 `praxis host ...` 子命令共享同一套宿主协议：一次 Python 调用即可用 `asyncio.gather` 或 `asyncio.timeout` 并发编排多个任务，以强类型对象与异常取代进程拉起和字符串解析。

## 嵌入与加载机制

库的源码 [`src/python/praxis/__init__.py`](../../src/python/praxis/__init__.py) 通过 `include_str!` 编译进 `praxis` 二进制。启动会话的 Python 进程时，宿主计算库源码的 SHA-256，在 `<state_dir>/<hash>/praxis/__init__.py` 写出文件并将 `<hash>` 目录设置到 `PRAXIS_PYTHON`，初始化脚本将该目录置于 `sys.path` 首位并执行 `import praxis`。整个过程不依赖第三方库与 `pip`，Daemon 升级替换后重开解释器即可保证两侧接口完全一致。

## 调用约定与生命周期

库中所有宿主 IO 方法均为 `async def` 协程或异步生成器，Python 解释器已支持顶层 `await`。不单独提供阻塞同步接口，避免同一解释器内再嵌套事件循环或后台线程。

每次代码块开始执行时，宿主打开一条临时本地 Unix socket 并注入 `PRAXIS_HOST` 与 `PRAXIS_CALL_TOKEN`，代码块返回后立刻清理并撤销该次凭据；`praxis` 在每次调用时按需读取环境变量，不在导入期缓存。这带来两条生命周期约束：

- **轻量句柄可跨块复用**：`Session`、`Agent`、`Group`、`Process` 只保存目标 ID，可在同一会话的下一个 Python 代码块里继续向它们发消息或查询状态。
- **挂起等待只在当前块内有效**：未等待完毕的协程和 `events()` 异步流随代码块结束而中断；下一个代码块中继续观测需要重新调用 `wait()` 或 `events(after=...)`。

在常规执行外部导入或调用该库会抛出 `PraxisError("praxis 只能在执行中的程序里使用")`。

## API 参考

### 会话、组与编排

```python
async def spawn(
    prompt: str,
    *,
    name: str | None = None,
    model: str | None = None,
    effort: str | None = None,
    detach: bool = False,
    notify: bool = True,
    worktree: bool = False,
    group: str | None = None,
) -> Agent

async def wait(
    agents: list[Agent],
    *,
    any: bool = False,
    timeout: float | None = None,
) -> list[Agent]

async def delegate(
    prompt: str,
    *,
    model: str | None = None,
    effort: str | None = None,
) -> str

async def agents() -> list[Agent]
async def sessions() -> list[Session]
def session(ref: str) -> Session
async def group(name: str) -> Group
async def reply(question_id: str, text: str) -> None
parent: Agent | None  # 由模块 __getattr__ 按 PRAXIS_PARENT 动态提供
```

`Session` 与 `Agent`、`Group` 方法签名如下：

```python
class Session:
    id: str
    name: str | None
    async def status(self) -> Status
    async def ask(self, text: str, *, timeout: float | None = None) -> str
    async def send(self, text: str, *, how: str = "queue", notify: bool = True) -> int
    async def cancel(self) -> None
    async def events(self, *, after: int = 0) -> AsyncIterator[Event]
    async def watch(self, *, on: Sequence[str], wake: bool = False, once: bool = False) -> str
    async def unwatch(self) -> None
    async def control(
        self,
        op: str,
        *,
        name: str | None = None,
        effort: str | None = None,
        through: int | None = None,
        seq: int | None = None,
    ) -> dict[str, Any]

class Agent(Session):
    async def wait(self, *, timeout: float | None = None) -> str

class Group:
    name: str
    async def add(self, session: Session | str) -> None
    async def members(self) -> list[dict[str, Any]]
    async def send(
        self,
        text: str,
        *,
        to: str = "@all",
        how: str = "queue",
        notify: bool = True,
    ) -> list[dict[str, Any]]
    async def wait(self, *, any: bool = False, timeout: float | None = None) -> list[str]
    async def cancel(self) -> dict[str, Any]
```

### 历史、产物、进程、扩展与上下文

```python
history.read(*, after: int = 0, limit: int | None = None) -> list[Event]
output.lines(id: str, *, offset: int = 0, contains: str | None = None, limit: int | None = None) -> Page

process.start(command: str) -> Process
Process.read(*, offset: int = 0, limit: int | None = None) -> Chunk
Process.wait(*, timeout: float | None = None) -> int
Process.stop() -> int

mcp.servers() -> list[str]
mcp.tools(server: str) -> list[Tool]
mcp.call(server: str, tool: str, /, **args) -> Any
skills.list() -> list[Skill]
skills.read(name: str) -> str

context.usage() -> Usage
context.fold(through: int | None = None) -> int
context.unfold() -> None
context.pin(seq: int) -> None
context.unpin(seq: int) -> None
```

### 字段、返回值与计时约定

- 库中 `Event`、`Page`、`Chunk`、`Skill`、`Tool`、`Usage`、`Status` 等数据类字段直接映射宿主 JSON 字段，包含 `nextOffset`、`taskId`、`exitCode`、`meter` 与 `seq`。
- `wait`、`Agent.wait`、`Session.ask`、`Group.wait` 与 `Process.wait` 中的 `timeout` 参数在 Python 层统一使用**秒**，类型为 `float | None`，向宿主传输时四舍五入转换为毫秒；超时后抛出内置 `TimeoutError`。其中 `agent.wait` 与 `group.wait` 仅在宿主返回 `timed_out: true` 时抛错，不会取消仍在运行的目标。
- `delegate` 调用 `spawn` 时显式传入 `notify=False` 再执行 `wait()`，防止等待结束返回后又向父会话重复入队回调；若 `delegate` 协程被 `asyncio.CancelledError` 取消，会在继续抛出异常前先向子会话发送 `cancel`。
- `mcp.call` 将关键字参数打包为 JSON 对象调用工具。若结果 `isError` 为真则抛出 `McpError`；否则优先返回 `structuredContent`，其次按顺序拼接文本段并尝试解析为 JSON，无法解析时保留原文，均无内容时返回原始字典。
- `Process.wait` 在 Python 层每隔 `0.05 s` 轮询一次 `read()`，直到拿到非 `None` 退出码或达到 `timeout`。
- `parent` 每次访问读取环境变量 `PRAXIS_PARENT`。子会话中该变量设置为父会话真实 ID，供其在内部向固定目标 `"parent"` 调用 `agent.send` 向上汇报；顶层会话清除该变量，`parent` 返回 `None`。
- `spawn` 的 `notify` 默认为 `True`，`group` 省略时子会话加入调用方当前所在组；传入 `worktree=True` 时 Daemon 为子会话分配独立 Git worktree，详见 [Agents](agents.md) 与 [Orchestration](orchestration.md)。

## 宿主通信协议

Bash 子命令和 `praxis` 库使用同一套单行 JSON 宿主协议：建立与 `$PRAXIS_HOST` 的连接，发送 `[token, Request]` 后读取响应。其中 `agent.wait`、`agent.events`、`session.events`、`session.ask`、`group.wait` 等流式请求允许宿主先逐行写出 `{"event": ...}`，再写出一行 `"result"` 或 `"error"` 终结并关闭连接。主动断开等待或事件订阅连接只停止本次读取，不会取消正在运行的目标会话。

## 错误

宿主错误统一返回 `{"error": {"code": "...", "message": "..."}}`。`invalid` 映射到 Python 内置 `ValueError`，其余已映射错误码对应继承自 `PraxisError` 的子类；`already_resolved` 及未出现在映射表中的错误码默认抛出基类 `PraxisError`。当调用凭据校验失败导致宿主静默关闭连接时，库抛出 `PraxisError("宿主没有返回响应")`：

| 宿主错误 `code` | Python 异常 | 典型触发场景 |
| --- | --- | --- |
| `not_found` | `NotFound` | 会话、产物 `outputId`、问题 ID、技能或 MCP 服务不存在 |
| `invalid` | `ValueError` | 参数取值不合法，如越界 `seq` 或在非 Git 仓库启用 `worktree=True` |
| `denied` | `Denied` | 越权操作，如子会话尝试嵌套派生、操作其他会话的私有资源或越权回答问题 |
| `busy` | `Busy` | 目标会话正在持锁处理互斥操作 |
| `limit` | `LimitExceeded` | 触发 `[agents]` 并发上限或唤醒深度上限 |
| `failed` | `AgentFailed` | 子会话回合失败，异常消息包含具体 `reason` |
| `cancelled` | `Cancelled` | 子会话回合被取消 |
| `mcp` | `McpError` | MCP 工具调用或服务器协议返回错误 |
| `already_resolved` 或其余未知码 | `PraxisError` | 问题已有人应答或未归类的宿主错误 |

宿主响应用户取消当前回合时直接终止整个解释器进程组，Python 代码不会捕获到该取消异常。

## 权限边界

`praxis` 库自身不实施访问控制，权限全部由 Rust 宿主依据 `PRAXIS_CALL_TOKEN` 所绑定的会话与回合执行。任何从模型代码传入的 ID 仅作为目标寻址，无法伪造调用方身份或突破回合限制。

## 系统提示内容

Python 解释器的基础系统提示中固定包含模块已预导入说明、`await praxis.history.read(limit=20)` 样例与并发 `spawn` + `wait` 示例，其余接口说明随代码内嵌的 docstring 由 `help(praxis)` 提供，MCP 工具结构保持按需加载不占用常驻上下文。
