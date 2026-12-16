# Python 库 · 用程序调用运行时

[设计哲学](SPEC.md) · [Core](core.md) · [Agents](agents.md) · [Orchestration](orchestration.md)

模型在 Python 解释器里写程序。如果只通过子进程运行 `praxis host ...`，每次查询历史、取完整输出、调用 MCP 工具或派生子会话都要多起一个进程，返回的是字符串，错误只能按文本匹配，也无法同时等待几个子会话。

`praxis` 库把这些宿主能力变成 Python 里的 `async` 函数。模型可以并发派生子会话，用普通的 `asyncio` 组合等待、超时和失败处理，把结果当作 Python 对象继续计算。这是“工具是函数”“委派也是函数”在 Python 里的直接形式。

## 进入解释器

库的源码 [`src/python/praxis/__init__.py`](../../src/python/praxis/__init__.py) 随二进制内嵌（`include_str!`）。Python 解释器启动时，宿主计算源码 SHA-256 并写入 `<state_dir>/<hash>/praxis/__init__.py`，将 `<hash>` 目录放入 `PRAXIS_PYTHON`，启动脚本把该目录插到 `sys.path` 最前面，导入 `praxis` 并放进全局命名空间。模型不需要 `import` 就能使用，也不依赖 `pip`。

库只使用标准库。库文件与宿主由同一个二进制写出，Daemon 换了二进制会重启解释器，所以两侧的协议总是同一版本，不做版本协商。

Bash 解释器里通过 `praxis host agent spawn` 与 `wait` 组合调用子会话，Python 侧提供封装两步的 `praxis.delegate`，两者底层共用同一套宿主请求。

## 调用约定

全部函数都是 `async def`。解释器已经支持顶层 `await`，模型直接写 `await praxis.delegate(...)`，并发时写 `asyncio.gather(...)`，限时用 `asyncio.timeout(...)`。库不提供同步版本：同步版本要么另开事件循环，要么占一个线程，维护两套接口的收益不足以抵消。

宿主连接只在一次执行（一个代码块）期间有效：执行开始时写入 `PRAXIS_HOST`（形如 `fd:99`，解释器继承的宿主通道）和 `PRAXIS_CALL_TOKEN`，执行结束时清除，之后宿主不再处理这个凭据的请求。库在每次调用时读取这两个环境变量，不在导入时缓存。由此带来两条使用规则：

句柄可以跨代码块保存。`Session`、`Agent`、`Group`、`Process` 等对象只保存目标 ID，下一个代码块里仍可继续调用它们的方法或向它们发消息。

等待必须在同一个代码块里完成。代码块结束时还没完成的协程和异步迭代器不会继续运行；下一个代码块里继续使用它们会抛出 `PraxisError`。需要跨代码块继续观测时，重新调用 `wait()` 或 `events(after=...)`。

在常规执行之外调用库函数，抛出 `PraxisError("praxis 只能在执行中的程序里使用")`。

## API

```python
# 会话、子会话与组，语义见 agents.md 与 orchestration.md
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

async def delegate(prompt: str, *, model: str | None = None, effort: str | None = None) -> str
async def wait(agents: list[Agent], *, any: bool = False, timeout: float | None = None) -> list[Agent]
async def agents() -> list[Agent]
async def sessions() -> list[Session]
def session(ref: str) -> Session
async def group(name: str) -> Group
async def reply(question_id: str, text: str) -> None
async def ask_user(questions: list[dict] | dict) -> list[dict]
async def mode() -> str  # 当前会话模式：build 或 plan；也可用 await mode.get()
parent: Agent | None  # 由模块 __getattr__ 读取 PRAXIS_PARENT 动态返回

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
context.compact(instructions: str | None = None) -> None
context.pin(seq: int) -> None
context.unpin(seq: int) -> None

# 目标
goal.get() -> dict | None
goal.set(text: str) -> dict
goal.done(summary: str) -> dict
# Todo
todo.get() -> list[Todo]
todo.set(items) -> list[Todo]
todo.update(id, *, status=None, text=None) -> Todo
# 计划模式
plan.propose(summary: str) -> str | dict
# 定时任务（仅 Daemon 托管可用）
schedule.add(prompt: str, *, at: str | float | None = None, every: str | float | None = None, cron: str | None = None, session: Session | str | None = None) -> str
schedule.list() -> list[Schedule]
schedule.remove(id: str) -> None
# 网页
web.fetch(url: str, *, raw: bool = False) -> Fetched
```

`Todo` 的字段是 `id`、`text`、`status`。`todo.set` 替换整个列表，`items` 的每项可以是字符串，或 `{id?, text, status?}` 字典；缺少 `id` 时在会话内递增分配，缺少 `status` 时为 `pending`。`status` 取 `pending | in_progress | done`。每次修改写入一条替换完整列表的 `todo_updated` 事件。`todo.update` 返回修改后的 `Todo`。

`schedule.add` 的 `at`、`every` 与 `cron` 参数必须恰传一个；`session` 省略时投递给当前会话，触发时通过收件箱排队唤醒目标会话。在 `exec --foreground` 下调用 `schedule.*` 会抛出 `Denied`。

返回值是 `dataclass`，字段名与宿主 JSON 一致（如 `nextOffset`、`taskId`、`exitCode`、`meter`、`seq`）。`skills.read` 返回正文文本，`context.fold` 返回折叠到的 `seq`，`context.unfold` 返回 `None`。

`mcp.call` 把关键字参数序列化为 JSON 对象。结果若 `isError` 为真，抛出 `McpError`，消息是 text 内容；否则有 `structuredContent` 就返回它；否则把 `type` 为 `text` 的内容按顺序拼接，能 `json.loads` 就返回解析结果，不能就保留字符串；都没有时返回原始字典。

`Process.wait` 由库每 `0.05` 秒轮询一次 `read`，直到 `exitCode` 不是 `None`，宿主不新增请求；到达 `timeout` 时抛出内置 `TimeoutError`。

`web.fetch` 由宿主发出 HTTP 请求：只发 GET，跟随重定向，30 秒超时，只接受 http 和 https。请求不经过解释器所在的进程，所以不受解释器的网络限制。正文最多读取 `[execution].result_bytes` 的 256 倍（默认 4 MiB），余下部分丢弃；`Content-Type` 不是文本类（`text/*`、JSON、XML、JavaScript、YAML）时抛 `ValueError`（`invalid`），不做有损解码，文本按 `charset` 解码。HTML 用 htmd 转成 Markdown（跳过 `script` 与 `style`），其余文本类型原样返回；`raw=True` 时一律不转换。返回的 `Fetched` 含 `url`（重定向后的最终地址）、`status`、`contentType`、`text`、`outputId` 和 `truncated`；正文写入输出归档，`text` 只带前 `[execution].result_bytes` 字节，完整内容用 `output.lines(outputId)` 读取，页面被截断或被丢弃时 `truncated` 为真。

`delegate` 在库内相当于 `spawn(..., notify=False)` 后立即 `wait()`，防止等待返回后又向父会话重复入队通知。这个协程被取消时，库先向子会话发送 `cancel`，再把取消继续抛出。

`wait`、`Agent.wait`、`Session.ask`、`Group.wait` 的 `timeout` 以秒计，传给宿主时四舍五入成毫秒。宿主返回 `timed_out: true` 时抛出内置 `TimeoutError`，但不取消仍在运行的子会话。`finished` 中状态为 `failed` 或 `cancelled` 时，分别抛出 `AgentFailed` 和 `Cancelled`，消息是 `reason`。`wait` 返回已经结束的 `Agent` 列表，顺序与宿主返回的 `finished` 一致。

`plan.propose(summary)` 通过 `ask_user` 的同一套问题机制打开一个 `kind="question"` 事项，三个选项为“批准并执行”“继续修改”“留在 plan”，题目包含 `summary`。只在 plan 模式下可用，其他模式返回 `invalid`（Python 抛 `ValueError`）；`exec --foreground` 下返回 `denied`。选“批准并执行”时立即写入 `mode_changed` 切回 build 并返回 `"已批准，开始执行"`，当前回合继续执行，下一次程序执行按 build 的 sandbox 策略重建解释器；其他选择返回 `{"choice": ..., "text": ...}`。用户拒绝、超时或回合取消时抛出 `Declined`。`await praxis.mode()`（或 `await praxis.mode.get()`）返回当前会话模式 `build` 或 `plan`。plan 模式下 sandbox 强制只读并禁用越权（`approval = "never"`），plan 规则通过请求末尾 note 注入。

`ask_user` 向用户提结构化问题，对应宿主请求 `user.ask {questions}`，只在 Daemon 托管的回合里可用；`exec --foreground` 下返回 `denied`。`questions` 是列表，每项为 `{"question": str, "header": str?, "options": [{"label": str, "description": str?}]?, "multi": bool = False}`，只传一个 dict 时库把它包成列表，空列表返回 `invalid`。Daemon 为这次提问打开 `kind="question"` 的待决定事项，`decision_opened` 带上 `questions`；用户在 TUI 里逐题作答。有选项的题目单选或多选（`multi`），界面总会多给一项“其他（自由输入）”；省略 `options` 或给空列表的题目是可换行的文本框，切到这道题就直接输入，Enter 确定，Shift+Enter 换行，Esc 拒绝回答。返回值与问题一一对应，每项为 `{"choices": [选中的 label], "text": str | None}`，`text` 是“其他”里输入的内容。用户拒绝、提问超时或回合取消时抛出 `Declined`；程序放弃等待（例如被 `asyncio.timeout` 取消或进程退出），或发出请求的这次执行已经结束（例如 `create_task` 之后没有等待）时，宿主按拒绝结案。等待期间同一程序的其他宿主请求照常处理。

`praxis.goal.set(text)` 写入会话事件 `goal_set`，不接受检查命令参数，模型无法修改检查命令；检查命令只能来自用户的 `/goal --check "…" <text>`、CLI 的 `praxis session <ID> goal --check "…" <text>` 或配置 `[goal].check`。`goal.get()` 返回 `{"text", "check", "done", "summary"}`，没有目标时为 `None`；`check` 是生效的检查命令。`goal.done(summary)` 在工作区以会话的 shell（于 sandbox 内）运行检查命令，没有检查命令时直接写入 `goal_done`；检查命令在本次 `goal.done` 执行的期限内运行，受 `[execution].timeout_ms` 约束，最多 10 分钟，回合取消时停止。通过时写入 `goal_done` 并返回 `{"done": true}`；未通过时返回 `{"done": false, "exitCode": ..., "output": ...}`，`output` 是标准输出接着标准错误，各保留最后 `[execution].result_bytes` 字节，截断时以 `[truncated]` 开头。有未完成目标时，回合开始会在输入末尾追加一条 note，内容是目标原文，有 todo 时附上当前 todo。

`praxis.parent` 每次访问读取环境变量 `PRAXIS_PARENT`。有父会话时环境变量设为父会话 ID，向其调用的 `session_id` 对应固定目标 `"parent"`；顶层会话清除该变量，`parent` 为 `None`。`spawn` 与 `send` 的 `notify` 默认真，`group` 省略时子会话加入调用方当前所在组；`worktree=True` 时 Daemon 为子会话分配独立 Git worktree（省略或假时不发送该字段）。

## 钩子

钩子让用户在会话的固定位置插入自己的程序。Python 钩子是文件里与事件同名的函数，参数是事件字典，见[配置参考](../configuration.md#钩子)：

| 事件 | 时机 | 运行方式 |
| --- | --- | --- |
| `before_execution(event)` | 模型提交的程序运行之前 | 新的会话 Python 解释器，可用 `praxis` |
| `after_execution(event)` | 程序运行之后、结果交给模型之前 | 新的会话 Python 解释器，可用 `praxis` |
| `turn_end(event)` | 模型给出最终文本、回合即将关闭时 | 独立的 `python3`，没有 `PRAXIS_HOST`，`praxis` 为 `None` |

文件放在全局 `config.toml` 同级的 `hooks/` 目录，或工作区的 `.praxis/hooks/`（仅项目受信任时加载）。宿主为每次事件在 `[sandbox]` 设定的沙盒内启动一个新的解释器，按路径顺序加载每个文件、把 `praxis` 放进它的全局命名空间并调用对应函数，函数可以是 `async def`。一个文件抛出异常不影响其他文件，回溯作为该钩子的输出。

返回值决定会话怎么做：字符串是给模型的 note（`before_execution`、`after_execution` 的 note 紧跟程序输出，`turn_end` 的只展示给用户）；`{"block": "原因"}` 在 `before_execution` 阻止程序运行，在 `turn_end` 让模型带着原因继续当前回合，在 `after_execution` 只作为 note；`None` 无事。超过 60 秒未结束的解释器被停止。

例如在每次程序运行之后格式化改动过的 Rust 文件，并在模型忘记限制并行度时拦住它：

```python
# .praxis/hooks/lint.py
import subprocess

def before_execution(event):
    if "cargo build" in event["code"] or "cargo test" in event["code"]:
        if "-j" not in event["code"]:
            return {"block": "this machine has 6 cores: pass -j2"}

def after_execution(event):
    changed = subprocess.run(
        ["git", "diff", "--name-only", "--diff-filter=ACM", "HEAD"],
        capture_output=True, text=True, check=True,
    ).stdout.split()
    files = [name for name in changed if name.endswith(".rs")]
    if not files:
        return None
    subprocess.run(["rustfmt", "--edition", "2024", *files], check=False)
    return f"formatted {len(files)} file(s): {' '.join(files)}"
```

`event` 的字段：`event`、`session_id`、`turn_id`、`workspace`，执行类事件另有 `python`、`code` 与模型调用时的 `call_id`，`after_execution` 再带 `exitCode`、`output` 与 `error`。

## 宿主通信协议

协议采用单行 JSON 请求二元组 `[token, Request]`。每次调用新建一对 socket，把一端经 `$PRAXIS_HOST` 指向的通道用 `SCM_RIGHTS` 发给宿主（Python 用 `socket.send_fds`），在另一端写入请求、关闭写端并读取响应，见 [Core](core.md#哪些能力仍然需要宿主)。`Request` 枚举独立于 `clap` 的命令行定义，由单独的 `serde` 类型定义，`praxis host` 子命令负责把命令行参数转换成它，`praxis` 库则直接发送该请求，全部操作语义见 [Core](core.md) 与 [Agents](agents.md)。

`agent.wait`、`agent.events`、`session.events`、`session.ask` 与 `group.wait` 等流式请求允许在最终 `"result"` 或 `"error"` 之前写出多行 `{"event": ...}`。客户端断开连接只结束这一次等待或事件观察，不影响正在运行的目标会话。

## 错误

宿主错误返回 `{"error": {"code", "message"}}`。除 `invalid` 映射到内置 `ValueError` 外，表中的错误码均对应继承自 `PraxisError` 的子类；`invalid` 单独使用 `ValueError`，因为参数错误和宿主故障不是同一类。`already_resolved` 及表外未归类的错误码默认抛出基类 `PraxisError`。凭据不符时宿主不写响应，库收到空连接后抛出 `PraxisError("宿主没有返回响应")`。

| code | 异常 | 典型场景 |
| --- | --- | --- |
| `not_found` | `NotFound` | 会话、产物 `outputId`、问题 ID、技能、MCP 服务或 Todo 项不存在 |
| `invalid` | `ValueError` | 参数不合法，例如 `seq` 超出范围、在非 Git 仓库使用 `worktree=True`、`web.fetch` 的地址不是 http 或 https |
| `denied` | `Denied` | 操作不在当前会话权限内，例如嵌套派生或跨权限操作他人的子会话 |
| `busy` | `Busy` | 目标会话正在执行不能并行的互斥操作 |
| `limit` | `LimitExceeded` | 超出并发上限或跨会话唤醒深度限制 |
| `failed` | `AgentFailed` | 子会话的回合失败或网页抓取失败（连接失败、超时），`message` 是失败原因 |
| `cancelled` | `Cancelled` | 子会话的回合被取消 |
| `mcp` | `McpError` | MCP 服务返回错误 |
| `declined` | `Declined` | 用户拒绝回答 `ask_user`，或提问超时、回合被取消 |

用户取消当前回合时，宿主终止整个解释器进程组，Python 代码看不到异常。

## 系统提示

系统提示列出当前实际加载的模块概览——包括 `praxis` 异步库（支持顶层 `await`）、`history`/`output`/`process`/`skills`/`mcp`/`context`/`goal`/`todo`/`mode`/`plan`/`schedule`/`web`、子会话操作（`spawn`、`wait`、`agents`、`delegate`、`parent`）、跨会话协作（`sessions()`、`session(ref)` 及其方法、`reply`）、组操作（`group(name)`）和向用户提问（`ask_user`，抛出 `Declined`），并附上 `await praxis.history.read(limit=20)` 与并发 `spawn` 再 `wait` 的简短示例，不把完整函数签名、docstring 或参数 schema 固定在系统前缀里，以免模型每次推理都为此付费。完整参数与文档由 `help(praxis)` 提供，MCP 工具结构由 `mcp.tools(server)` 按需取得。

## 权限

库能做的事不超过当前回合。宿主按 `PRAXIS_CALL_TOKEN` 确定调用方的会话和回合，不接受模型传入的调用方身份。库不做额外校验，所有权限检查都在宿主侧完成，避免规则分散或被脚本绕过。

## 测试

Python 侧单元测试（[`tests/python/test_praxis.py`](../../tests/python/test_praxis.py)）用 `asyncio.start_unix_server` 启动模拟宿主，验证请求格式、错误映射和流式事件，不依赖 Rust。Rust 侧集成测试（[`tests/agents.rs`](../../tests/agents.rs) 与 [`tests/turn_smoke.rs`](../../tests/turn_smoke.rs)）在真实解释器里运行 `praxis` 代码，覆盖并发派生、跨代码块保存句柄、父回合结束时取消子会话，以及在执行外调用报错。
