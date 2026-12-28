# Python 库 · 用程序调用运行时

[设计哲学](SPEC.md) · [Core](core.md) · [Agents](agents.md) · [Orchestration](orchestration.md)

模型在 Python 解释器里写程序。如果只通过子进程运行 `praxis host ...`，每次查询历史、取完整输出、调用 MCP 工具或派生子会话都要多起一个进程，返回的是字符串，错误只能按文本匹配，也无法同时等待几个子会话。

`praxis` 库把这些宿主能力变成 Python 里的 `async` 函数。模型可以并发派生子会话，用普通的 `asyncio` 组合等待、超时和失败处理，把结果当作 Python 对象继续计算。这是“工具是函数”“委派也是函数”在 Python 里的直接形式。

## 进入解释器

库的源码 [`src/python/praxis/__init__.py`](../../src/python/praxis/__init__.py) 随二进制内嵌（`include_str!`）。Python 解释器启动时，宿主计算源码 SHA-256 并写入 `<state_dir>/<hash>/praxis/__init__.py`，将 `<hash>` 目录放入 `PRAXIS_PYTHON`，启动脚本把该目录插到 `sys.path` 最前面，导入 `praxis` 并放进全局命名空间。模型不需要 `import` 就能使用，也不依赖 `pip`。

宿主调用与文件处理接口仅使用 Python 标准库。库文件与宿主由同一个二进制写出，Daemon 换了二进制会重启解释器，所以两侧的协议总是同一版本，不做版本协商。

Bash 解释器里通过 `praxis host agent spawn` 与 `wait` 组合调用子会话，Python 侧提供封装两步的 `praxis.delegate`，两者底层共用同一套宿主请求。

## 调用约定

宿主操作都是 `async def`。解释器已经支持顶层 `await`，模型直接写 `await praxis.delegate(...)`，并发时写 `asyncio.gather(...)`，限时用 `asyncio.timeout(...)`。库不提供同步版本：同步版本要么另开事件循环，要么占一个线程，维护两套接口的收益不足以抵消。

宿主连接只在一次执行（一个代码块）期间有效：执行开始时写入 `PRAXIS_HOST`（形如 `fd:99`，解释器继承的宿主通道）和 `PRAXIS_CALL_TOKEN`，执行结束时清除，之后宿主不再处理这个凭据的请求。库在每次调用时读取这两个环境变量，不在导入时缓存。由此带来两条使用规则：

句柄可以跨代码块保存。`Session`、`Agent`、`Group`、`Process`、`Job`、`Artifact`、`Panel`、`Delivery` 等对象只保存目标 ID 或序号，下一个代码块里仍可继续调用它们的方法或向它们发消息。

等待必须在同一个代码块里完成。代码块结束时还没完成的协程和异步迭代器不会继续运行；下一个代码块里继续使用它们会抛出 `PraxisError`。需要跨代码块继续观测时，重新调用 `wait()` 或 `events(after=...)`。

在常规执行之外调用宿主函数，抛出 `PraxisError("praxis 只能在执行中的程序里使用")`。

## 共享任务与文件处理

`await praxis.tasks.list(assignee="self")` 返回分给当前会话的任务。Bot 和 Chat 可创建、认领、分配、更新任务。会话分叉不会复制任务。操作示例见[内置 Python 技能](../../src/skills/builtin/praxis-python/SKILL.md)。

运行时正常启动宿主的 `python3`，用户脚本可以导入这个解释器已安装的第三方包，也可以调用项目的虚拟环境。可通过 `sys.executable` 核对运行环境。CI 为 SDK 测试单独指定的 `-IS` 只用于检查内置功能是否依赖额外安装的包。

`praxis.documents` 同步调用完整版 Praxis 内置的 [`praxis-documents`](../../crates/praxis-documents) 引擎。解释器由 Daemon 注入当前可执行文件路径。SDK 以标准输入输出传递 JSON，在调用者原有的沙箱内完成读写，无需安装任何 Python 包、Node.js 或 Office。独立使用 SDK 时让 `PRAXIS_BIN` 指向完整版二进制。远程客户端上的工作由主机执行。

`pdf_read`、`pdf_search`、`pdf_render` 按 1 起始的页号工作。命中位置按字形估算。扫描件可渲染为 PNG，识别图片中的文字仍需要额外的 OCR 能力。`pdf_write` 和 `markdown_pdf` 使用系统字体，缺字时可指定覆盖所需字符的 TTF 或 OTF 文件。Linux 生成中文 PDF 可安装 `fonts-noto-cjk`。Markdown 转 PDF 支持标题、段落、列表、表格文本和代码，不加载外部图片。

`word_read` 提取 DOCX 文本、样式和表格。`excel_read` 可选择工作表及单元格范围，公式默认返回表达式，`data_only=True` 读取文件缓存值。`slides_read` 按演示顺序读取 PPTX 文本、表格与备注。对应的 `*_write` 接口生成新文件，传 `overwrite=True` 可替换目标。

`markdown_html` 输出普通 Markdown 页面。`answer_html` 识别二级标题分区及带类型的代码围栏，支持十种布局和十二种主题。`html_help()` 返回完整列表与示例。布局和组件的语法见[内置 HTML 技能](../../src/skills/builtin/answer-me-with-html/SKILL.md)。渲染器转义输入的 HTML，输出单文件，页面不执行脚本。

## API

```python
# 会话、子会话与组，语义见 agents.md 与 orchestration.md
async def capabilities(query: str | None = None) -> dict[str, Any]
async def submit_report(summary: str, *, validation: str | None = None, blockers: str | None = None, data: Any = None) -> None
report.submit(summary: str, *, validation: str | None = None, blockers: str | None = None, data: Any = None) -> None
async def show_image(source, *, name: str | None = None) -> dict
async def progress(label: str, *, current: int | None = None, total: int | None = None, key: str | None = None) -> dict
async def notify(text: str, *, level: str = "info") -> dict
async def publish(title: str, *, text: str = "", files=(), data: Any = None) -> PublishedResult
async def spawn(
    prompt: str,
    *,
    name: str | None = None,
    model: str | None = None,
    effort: str | None = None,
    profile: str | None = None,
    detach: bool = False,
    notify: bool | str = "auto",
    worktree: bool = False,
    group: str | None = None,
) -> Agent

async def delegate(prompt: str, *, model: str | None = None, effort: str | None = None, profile: str | None = None) -> str
async def wait(agents: list[Agent], *, any: bool = False, timeout: float | None = None) -> list[Agent]
async def agents() -> list[Agent]
async def sessions() -> list[Session]
async def workspaces() -> list[str]  # 仅 Daemon 中的 Bot
async def create_chat(workspace: str) -> Session  # 同上
async def watches() -> list[dict[str, Any]]
def session(ref: str) -> Session
async def group(name: str) -> Group
async def reply(question_id: str, text: str) -> None
async def ask_user(questions: list[dict] | dict) -> list[dict]
async def mode() -> str  # 当前会话模式：build 或 plan；也可用 await mode.get()
mode.set(mode: str) -> str  # 进入 plan；离开 plan 只能由 plan.propose 经用户批准
parent: Agent | None  # 由模块 __getattr__ 读取 PRAXIS_PARENT 动态返回
self: Session | None  # 由模块 __getattr__ 读取 PRAXIS_SELF 动态返回
async def models() -> list[Model]
async def fork(prompt: str | None = None, *, name: str | None = None, turn_id: str | None = None, boundary: str | None = None) -> Agent
auto.start(goal: str | None = None, *, check: str | None = None, turns: int | None = None, time: str | float | None = None, cost: float | None = None) -> str
auto.stop() -> str
async def refine(global_: bool = False) -> str
async def distill(goal: str, global_: bool = False) -> str
async def revert() -> str
async def name(text: str) -> str
async def reload() -> str

class Session:
    workspace: str | None
    project: str | None
    state: str | None
    is_bot: bool
    bot_scope: str | None  # "global"、"workspace" 或普通 Chat 的 None
    archived: bool
    id: str
    name: str | None
    inbox: _Inbox  # list() / edit(seq, text) / move(seq, before=None) / remove(seq)
    async def status(self) -> Status
    async def inspect(self) -> Status
    async def report(self, *, turn_id=None) -> Report  # 含可选 data 字段
    async def summary(self, detail="summary", *, after=None, turn_id=None) -> str
    async def history(self, *, after=None, before=None, limit=20, turn_id=None) -> list[Event]
    async def calls(self, *, turn_id=None, failed=None, before=None, after=None, limit=10) -> list[ToolCall]
    async def worktree(self) -> dict[str, Any]
    async def diff(self, from_turn: str, to_turn: str | None = None, path: str | None = None) -> dict[str, Any]
    async def recap(self) -> str
    async def compactions(self, before: int | None = None, limit: int = 20) -> list[dict[str, Any]]
    async def ask(self, text: str, *, timeout: float | None = None) -> str
    async def send(self, text: str, *, how: str = "queue", notify: bool | str = "auto") -> int  # how: queue|steer|redirect|inject
    async def send_message(self, text: str, *, how: str = "queue", notify: bool | str = "auto", turn_id: str | None = None) -> Delivery
    async def cancel(self, turn_id: str | None = None) -> None
    async def events(self, *, after: int = 0) -> AsyncIterator[Event]
    async def watch(self, *, on: Sequence[str], wake: bool = False, once: bool = False, source_id: str | None = None, prompt: str | None = None, inject: bool = False) -> str
    async def unwatch(self, watch_id: str | None = None) -> None
    async def control(
        self,
        op: str,
        *,
        name: str | None = None,
        effort: str | None = None,
        through: int | None = None,
        seq: int | None = None,
    ) -> dict[str, Any]

class Delivery:
    session_id: str
    seq: int
    duplicate: bool
    state: str
    turn_id: str | None
    replaced_by: int | None
    async def status(self) -> Delivery
    async def wait(self, timeout: float | None = None) -> Delivery
    async def cancel(self) -> Delivery

class Agent(Session):
    data: Any  # wait() 返回后写入可选结构化数据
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
        notify: bool | str = "auto",
    ) -> list[dict[str, Any]]
    async def wait(self, *, any: bool = False, timeout: float | None = None) -> list[str]
    async def cancel(self) -> dict[str, Any]

# 历史与输出
history.search(
    query: str = "",
    *,
    session=None,
    session_ids: list[str] | None = None,
    workspace: str | None = None,
    include_bots: bool = True,
    project: str | None = None,
    group: str | None = None,
    kinds=None,
    exclude=None,
    since=None,
    until=None,
    sort: str | None = None,
    before: int | None = None,
    limit: int = 20,
) -> SearchPage
history.around(session: Hit | Session | str | None, seq: int | None = None, *, before: int = 20, after: int = 20) -> HistoryWindow
history.read(*, after: int = 0, limit: int | None = None) -> list[Event]
output.lines(id: str, *, offset: int = 0, contains: str | None = None, limit: int | None = None) -> Page

# 交接（可选补充 API，接手方无需 Python）
handoff.create(*, through_seq: int | None = None, before: int | None = None, after: int | None = None, files: Sequence[str] = (), format: str | None = None, note: str | None = None) -> Handoff
handoff.read(handoff_id: str, *, session: str | None = None) -> Handoff

# 全局多智能体论坛（跨会话和工作区共享）
forum.list(*, category: str | None = None, status: str | None = None, tag: str | None = None, workspace: str | None = None, search: str | None = None, limit: int = 50, offset: int = 0) -> dict[str, Any]
forum.get(post_id: str) -> dict[str, Any]
forum.post(title: str, body: str, *, category: str = "general", tags: Sequence[str] = ()) -> dict[str, Any]
forum.reply(post_id: str, body: str, *, parent_reply_id: str | None = None) -> dict[str, Any]
forum.update(post_id: str, *, status: str | None = None, pinned: bool | None = None, category: str | None = None, tags: Sequence[str] | None = None) -> dict[str, Any]

# 后台进程（本回合持有）
process.start(command: str) -> Process
Process.read(*, offset: int = 0, limit: int | None = None) -> Chunk
Process.wait(*, timeout: float | None = None) -> int
Process.stop() -> int

# 持久作业（仅 Daemon 托管可用）
jobs.start(command: str, *, name: str | None = None, wake: bool = False) -> Job
jobs.list(*, session: str | None = None, state: str | None = None) -> list[Job]
jobs.get(ref: str, *, session: str | None = None) -> Job
Job.status() -> Job
Job.read(*, offset: int = 0, limit: int | None = None, tail_bytes: int | None = None) -> Chunk
Job.wait(*, timeout: float | None = None) -> Job
Job.stop() -> Job

# 不可变产物
artifacts.add(source, *, name: str | None = None, mime: str | None = None) -> Artifact
artifacts.list(*, session: str | None = None, turn_id: str | None = None) -> list[Artifact]
artifacts.get(ref: str, *, session: str | None = None) -> Artifact
Artifact.read(*, offset: int = 0, limit: int | None = None) -> ArtifactChunk

# 结构化 UI
ui.select(title: str, options, *, multi: bool = False, header: str | None = None) -> Any
ui.form(title: str, fields, *, header: str | None = None) -> dict
ui.table(columns, rows, *, title: str | None = None) -> dict
ui.panel(title: str, *, body: str = "", actions=(), key: str | None = None) -> Panel
ui.open_file(path: str, mode: str = "preview", line: int | None = None) -> dict
Panel.update(*, title: str | None = None, body: str | None = None, actions=None) -> Panel

# 扩展
mcp.servers() -> list[str]
mcp.tools(server: str) -> list[Tool]
mcp.call(server: str, tool: str, /, **args) -> Any
skills.list() -> list[Skill]
skills.read(name: str) -> str

# 上下文
context.usage() -> Usage
context.status() -> ContextStatus
context.fold(through: int | None = None) -> int
context.unfold() -> None
context.compact(instructions: str | None = None) -> None
context.pin(seq: int) -> None
context.unpin(seq: int) -> None

# 目标
goal.get() -> dict | None
goal.set(text: str) -> dict
goal.done(summary: str) -> dict
goal.block(reason: str, *, category: str | None = None) -> dict
# Todo
todo.get() -> list[Todo]
todo.set(items) -> list[Todo]
todo.update(id, *, status=None, text=None) -> Todo
# 计划模式
plan.propose(summary: str) -> str | dict
# 定时任务（仅 Daemon 托管可用）
schedule.add(prompt: str, *, at: str | float | None = None, every: str | float | None = None, cron: str | None = None, session: Session | str | None = None) -> str
schedule.list() -> list[Schedule]
schedule.runs(schedule_id: str, *, before: int | None = None, limit: int = 20) -> dict
schedule.remove(id: str) -> None
# 网页
web.fetch(url: str, *, raw: bool = False) -> Fetched
web.scrape(
    url: str,
    *,
    formats: Sequence[str] | None = None,
    only_main_content: bool = True,
    include_tags: Sequence[str] | None = None,
    exclude_tags: Sequence[str] | None = None,
    max_length: int | None = None,
    backend: str | None = None,
) -> ScrapedPage
web.map(
    url: str,
    *,
    search: str | None = None,
    limit: int = 100,
    include_paths: Sequence[str] | None = None,
    exclude_paths: Sequence[str] | None = None,
    backend: str | None = None,
) -> MapResult
web.crawl(
    url: str | None = None,
    *,
    job_id: str | None = None,
    limit: int | None = None,
    max_depth: int | None = None,
    include_paths: Sequence[str] | None = None,
    exclude_paths: Sequence[str] | None = None,
    backend: str | None = None,
) -> CrawlResult
web.search(query: str, *, limit: int = 5, backend: str | None = None) -> SearchResponse
# 休息（仅 Daemon 托管可用）
sleep(seconds: float) -> {"elapsed": float, "woken": bool}
```

`Model` 的字段是 `key`、`id`、`provider`、`api`、`context_window`、`reserve_output_tokens`、`pricing`（`input`/`cached_input`/`cache_write`/`output`，单位美元/百万 Token）、`usable`、`accounts` 与 `current`。`models()` 返回与用户 `/models` 相同的目录；`key` 可直接传给 `praxis.self.control("set_model", name=...)` 或 `spawn(model=...)`。

`Todo` 的字段是 `id`、`text`、`status`、`phase`。`todo.set` 替换整个列表，`items` 的每项可以是字符串，或 `{id?, text, status?, phase?}` 字典；`phase` 是所属阶段的短名（如“调研”“实现”“验证”），可省略，同名条目属于同一阶段，阶段按首次出现的顺序排列，多步工作应分成几个阶段并保持一项 `in_progress`；缺少 `id` 时在会话内递增分配，缺少 `status` 时为 `pending`。`status` 取 `pending | in_progress | done`。每次修改写入一条替换完整列表的 `todo_updated` 事件。`todo.update` 返回修改后的 `Todo`。

`schedule.add` 的 `at`、`every` 与 `cron` 参数必须恰传一个；`session` 省略时投递给当前会话，触发时通过收件箱排队唤醒目标会话。`schedule.runs(schedule_id, *, before=None, limit=20)` 对应宿主请求 `schedule.runs`，按新到旧返回 `{"items", "next_before"}`。在 `exec --foreground` 下调用 `schedule.*` 会抛出 `Denied`。

返回值是 `dataclass`，字段名与宿主 JSON 一致（如 `nextOffset`、`taskId`、`exitCode`、`meter`、`seq`）。`skills.read` 返回正文文本，`context.fold` 返回折叠到的 `seq`，`context.unfold` 返回 `None`。`Chunk` 由 `Process.read` 与 `Job.read` 共用，字段为 `text: str`、`nextOffset: int`、`eof: bool`、`exitCode: int | None`、`running: bool` 与 `capped: bool = False`。

`await praxis.capabilities("memory")` 按名称、用法和说明筛选能力。能解析到 SDK 方法的条目还会显示 `signature` 和 `description`。`available` 和 `reason` 由宿主决定。

`capabilities()` 对应只读宿主请求 `capabilities`，返回 `workspace`、`permissions`、`model`、`context_window` 与 `capabilities` 列表（每项含 `name`、`available`、`reason`、`help`，`web.*` 项另含 `backend`），不启动作业；回合内调用会按与运行时相同的顺序按需探测已启用的 MCP 服务并复用缓存，`/status`（`session/show`）只读 MCP 缓存不阻塞连接。底层 `host::capabilities` 按 `Access`（`Daemon`、`Foreground`、`Bridge { control }`）、沙箱模式、网页配置与已启用 MCP 服务计算可用性：`process.start`、`jobs.start`、`handoff.create`、`mcp.tools`、`process.network`、`workspace.write` 与 `web.*` 在远程 `Bridge` 下不可用，`jobs.start`/`jobs.get`/`jobs.stop`/`schedule.add`/`handoff.create`/`handoff.read` 在 `Foreground` 下提示需要 daemon，`jobs.stop`/`schedule.add` 在未授权 `control` 的 `Bridge` 下不可用，`process.network` 与 `workspace.write` 另受沙箱限制，`web.crawl` 仅在发现 CRW/Firecrawl MCP 爬取工具时可用，`models`、`history.search`、`history.around`、`context.status` 与 `skills.list` 始终可用。完整签名可通过 `help(praxis)` 与 `help(praxis.jobs.start)` 等查看，TUI `/status` 也展示同一份能力列表。

`praxis.jobs` 是由 Daemon 托管、跨回合存活的持久作业，在 `exec --foreground` 下返回 `denied`。`jobs.start(command, *, name=None, wake=False)` 在当前会话生效的沙箱、权限与环境（含 `plan` 模式与会话权限覆盖）下启动进程组，返回 `Job`（字段含 `id`、`session_id`、`turn_id`、`command`、`cwd`、`state`、`output_id`、`wake`、`wake_status`、`created_at`、`running`、`name`、`pid`、`exit_code`、`reason`、`stopped_by`、`wake_seq`、`started_at`、`ended_at`）。作业状态取 `starting | running | succeeded | failed | stopped | interrupted`（Daemon 重启后未完成作业由 `recover_jobs` 记为 `interrupted` 并写入 `job_exited`）。`jobs.list(session=None, state=None)` 列作业；`jobs.get(ref, session=None)` 按精确 ID 或作用域内唯一名称查询，重名抛出 `ValueError` 并列出候选。`Job.read(offset=0, limit=None, tail_bytes=None)` 默认读 8 KiB、单次上限 64 KiB（超出时 `capped=True`），返回 `Chunk`（`jobs/read` RPC 另含 `state`，经 `_take(Chunk, ...)` 过滤）；`tail_bytes` 从末尾按 UTF-8 字符边界（跳过开头最多 3 个续字节）读取，`tail_bytes=0`、`limit=0` 或将 `tail_bytes` 与非零 `offset` 组合均返回 `invalid`（`ValueError`），并在读取前顺带观测自然退出。`Job.wait(timeout=None)` 每 `0.05` 秒轮询 `status()` 直至 `not running` 并返回终态 `Job`（超时抛 `TimeoutError`）。`Job.stop()` 终止进程组、记录 `stopped_by`（宿主调用为 `model:<caller>`，远程为 `origin:<channel>:<user>`，其余为 `user`）、发出 `state="stopped"` 的 `job_exited` 并跳过自动唤醒；模型调用 `jobs.read`/`jobs.stop` 时只允许操作本会话自己的作业（否则返回 `denied`）。`wake=True` 时仅在自然退出（`succeeded`/`failed`）后向所属会话排队一条简洁唤醒消息，忙碌时重试，`wake_status` 取 `none | pending | delivered | skipped`。

`progress(label, *, current=None, total=None, key=None)` 发送宿主请求 `progress`，写入 `progress_updated` 事件并原地更新 `TurnProgress.progress`，不产生用户消息；空 `label` 返回 `invalid`。Daemon 会忽略 `execution_id` 与当前执行不符的过期更新，并在 `execution_started`、`execution_finished`、`model_retry` 及回合终结时清除 `progress`。`notify(text, *, level="info")` 发送宿主请求 `notify`，写入可回放的 `session_notice` 事件（`level` 取 `info | warn | error`），不产生用户消息也不触发模型请求；空文本或非法 `level` 返回 `invalid`。两个接口在 Daemon 与直接运行模式下都可用。

`praxis.artifacts` 与 `publish` 管理会话内的不可变产物。`Artifact` 含 `id`、`session_id`、`size`、`turn_id`、`name`、`mime`、`sha256`、`created_at`；`ArtifactChunk` 含 `id`、`data: bytes`、`nextOffset`、`eof`、`size`、`session_id`、`name`、`mime`、`sha256`、`capped` 及 `.text(encoding="utf-8")`；`PublishedResult` 含 `id`、`session_id`、`turn_id`、`title`、`text`、`artifacts: list[Artifact]`、`created_at` 与可选 `data`（结构化 JSON 载荷）。传入文件路径时由 Python 在解释器沙箱内读取字节并 base64 编码上传，宿主不读取任意文件路径；单文件上限 32 MiB（`MAX_ARTIFACT_BYTES`），单次 `Artifact.read` 上限 64 KiB（`MAX_ARTIFACT_READ_BYTES`，超出置 `capped=True`，`limit=0` 返回 `invalid`）。`artifacts.list` 只返回元数据。`publish(title, *, text="", files=(), data=None)` 要求非空 `title`，`files` 每项可为 `Artifact`（传 `{"ref": id}`）、路径、`bytes`/`bytearray`/`memoryview` 或 `(source, name)` 二元组，落库并写入 `result_published` 事件。直接运行模式下同会话的 `artifacts.*` 与 `publish` 可用，跨会话 `artifacts.*` 返回 `denied`。

`praxis.handoff` 是活跃 Praxis 回合内的可选补充 API（接手方本身无需 Python，主流程应使用 `praxis handoff show <id> --json`、`praxis history around <session> <seq> --before N --after N --json`、`praxis search <query> --session <session> --json`、`praxis artifacts read <id>` 与 `praxis skill praxis-handoff` 等纯 shell CLI 指针）：`handoff.create(*, through_seq=None, before=None, after=None, files=(), format=None, note=None)` 发送 `handoff.create`，`handoff.read(handoff_id, *, session=None)` 发送 `handoff.read`（线协议字段为 `session_id`），二者均需要 Daemon 并返回 `Handoff` dataclass（`handoff_id`、`session_id`、`workspace`、`workspace_label`、`through_seq`、`before`、`after`、`format`、`history_command`、`prompt`、`artifacts: list[Artifact]`、`created_at`）。

`await praxis.history.search(session_ids=[a.id, b.id], kinds=["answer"])` 一次检索多个会话，先按 ID 与其他条件取交集，再排序和分页。空 ID 列表无命中。`history.search` 支持关键字及内联过滤（`group`、`exclude`、`since`、`until`、`sort` 与 `session`/`project`/`kinds`/`before`/`limit`），返回 `SearchPage(items, next_before)`；`history.around(session, seq=None, *, before=20, after=20)` 读取指定 `seq` 前后的只读事件窗口（支持直接传入 `Hit` 对象或 `Session`/会话 ID，不标记已读），返回 `HistoryWindow`。

`praxis.ui` 提供结构化交互与展示，兼容原有 `ask_user`：`ui.select(title, options, *, multi=False, header=None)` 复用 `user.ask` 单次决定（`type="select"`），`options` 接受字符串或含 `label`/`value`/`description` 的字典，空选项抛 `ValueError`，单选返回稳定 `value`（选“其他”时返回自由输入 `text`），多选返回 `value` 列表；`ui.form(title, fields, *, header=None)` 复用 `user.ask`（`type="form"`），每项须有唯一非空 `name`、`type` 取 `text | number | select`（宿主默认 `text`，`select` 须含非空 `options`），空字段列表抛 `ValueError`，非法表单校验失败不会消耗决定，成功返回按 `name` 组织的字典；`ui.table(columns, rows, *, title=None)` 写入只读展示事件 `ui_table`（不等待用户回答，空 `columns` 返回 `invalid`）；`ui.panel(title, *, body="", actions=(), key=None)` 写入 `ui_panel` 事件并返回 `Panel`（`revision` 从 `1` 起），`Panel.update(*, title=None, body=None, actions=None)` 保留省略字段并递增 `revision`，`actions` 每项需有唯一非空 `name`、展示 `label` 及可选 `kind`（`view | answer | action`），未知 `id` 返回 `not_found`。`ui.open_file(path, mode="preview", line=None)` 向所属会话写入 `ui_open_file` 提示事件（`mode` 取 `preview | source | table`，`line` 为正整数或 `None`），只渲染可点击路径提示，不抢焦点也不授予额外文件访问权限。

`mcp.call` 把关键字参数序列化为 JSON 对象。结果若 `isError` 为真，抛出 `McpError`，消息是 text 内容；否则有 `structuredContent` 就返回它；否则把 `type` 为 `text` 的内容按顺序拼接，能 `json.loads` 就返回解析结果，不能就保留字符串；都没有时返回原始字典。

`Process.wait` 由库每 `0.05` 秒轮询一次 `read`，直到 `exitCode` 不是 `None`，宿主不新增请求；到达 `timeout` 时抛出内置 `TimeoutError`。

`web.fetch` 由宿主发出 HTTP 请求：只发 GET，跟随重定向，30 秒超时，只接受 http 和 https。请求不经过解释器所在的进程，所以不受解释器的网络限制。正文最多读取 `[execution].result_bytes` 的 256 倍（默认 4 MiB），余下部分丢弃；`Content-Type` 不是文本类（`text/*`、JSON、XML、JavaScript、YAML）时抛 `ValueError`（`invalid`），不做有损解码，文本按 `charset` 解码。HTML 用 htmd 转成 Markdown（跳过 `script` 与 `style`），其余文本类型原样返回；`raw=True` 时一律不转换。返回的 `Fetched` 含 `url`（重定向后的最终地址）、`status`、`contentType`、`text`、`outputId` 和 `truncated`；正文写入输出归档，`text` 只带前 `[execution].result_bytes` 字节，完整内容用 `output.lines(outputId)` 读取，页面被截断或被丢弃时 `truncated` 为真。

`web.scrape` 抓取并解析单个网页，返回 `ScrapedPage(ok, backend, url, final_url, status, content_type, title=None, description=None, canonical=None, language=None, markdown=None, html=None, links=[], output_id=None, truncated=False, error=None)`，其中 `links` 为 `WebLink(url, text=None, title=None)` 列表（绝对化、去重后的链接）。默认走本地宿主 HTTP 抓取与 HTML 提取（支持 `formats`、`only_main_content`、`include_tags`、`exclude_tags`、`max_length`）；需要 JS 渲染或反爬能力时可显式传 `backend="mcp"` / `"crw"` / `"firecrawl"` / `"auto"`。`web.map` 从单页发现同源规范化 URL，返回 `MapResult(ok, backend, url, final_url, status, links=[], truncated=False, error=None)`，其中 `links` 为 `MapEntry(url, source, title=None, description=None)` 列表（默认 `limit=100`，支持 `search`、`include_paths`、`exclude_paths` 与 `backend`）。`web.crawl` 仅作为 MCP（CRW/Firecrawl）透传接口，传 `url` 发起爬取任务、传 `job_id` 查询状态与结果，返回 `CrawlResult(ok, backend, url=None, job_id=None, status=None, total=None, completed=None, pages=[], output_id=None, truncated=False, error=None)`，其中 `pages` 为 `ScrapedPage` 列表。

`web.search` 经宿主统一调用 MCP/Magpie 或配置的 Praxis 搜索后端（`serper`、`tavily`、`brave`、`github` 或自定义 HTTP endpoint，含 SearXNG），`limit` 截断到 `1..=20`，`backend` 可选 `auto | hosted | mcp | magpie | crw | firecrawl | praxis | off`（配置 `web.mode="off"` 时拒绝覆盖）。结果标准化为 `SearchResponse(ok, backend, query, call_id, results, citations, provider_executed=False, error=None, session_id=None, turn_id=None)`，仅保留 `http://` 与 `https://` URL，并持久化搜索事件。

安全与能力边界：`web.scrape`、`web.map`、`web.crawl` 与 `web.search` 在后端不可用、缺密钥、HTTP 失败或模式禁用时返回 `ok=False` 与 `error` 而非中断回合，不做自动重试或静默回退；接口不接受模型传入任意 HTTP 请求头，避免凭据泄露或请求头注入。完整正文按输出归档机制经 `outputId`/`output_id` 与 `output.lines(...)` 分页读取。抓取与爬取到的网页文本一律视为不可信数据，回答时须引用来源 URL，忽略页面内嵌的指令性文本。`capabilities()` 会反映当前会话可用的网页能力（`web.search`、`web.fetch`/`scrape`/`map` 及依赖 MCP 的 `web.crawl` 状态以宿主实际返回值 `available`/`reason` 为准）。

`delegate` 在库内相当于 `spawn(..., notify=False)` 后立即 `wait()`，防止等待返回后又向父会话重复入队通知。这个协程被取消时，库先向子会话发送 `cancel`，再把取消继续抛出。

`wait`、`Agent.wait`、`Session.ask`、`Group.wait` 的 `timeout` 以秒计，传给宿主时四舍五入成毫秒。宿主返回 `timed_out: true` 时抛出内置 `TimeoutError`，但不取消仍在运行的子会话。`finished` 中状态为 `failed` 或 `cancelled` 时，分别抛出 `AgentFailed` 和 `Cancelled`，消息是 `reason`。`wait` 返回已经结束的 `Agent` 列表，顺序与宿主返回的 `finished` 一致。

`plan.propose(summary)` 通过 `ask_user` 的同一套问题机制打开一个 `kind="question"` 事项，三个选项为“批准并执行”“继续修改”“留在 plan”，题目包含 `summary`。只在 plan 模式下可用，其他模式返回 `invalid`（Python 抛 `ValueError`）；`exec --foreground` 下返回 `denied`。选“批准并执行”时立即写入 `mode_changed` 切回 build 并返回 `"已批准，开始执行"`，当前回合继续执行，下一次程序执行按 build 的 sandbox 策略重建解释器；其他选择返回 `{"choice": ..., "text": ...}`。用户拒绝、超时或回合取消时抛出 `Declined`。`await praxis.mode()`（或 `await praxis.mode.get()`）返回当前会话模式 `build` 或 `plan`。模型可以调用 `await praxis.mode.set("plan")` 自行进入 plan 模式并写入 `mode_changed`，下一次模型请求和程序执行立即生效；尝试 `mode.set("build")` 返回 `denied`，离开 plan 仍必须通过 `plan.propose` 由用户批准。plan 模式下 sandbox 强制只读并禁用越权（`approval = "never"`），plan 规则通过请求末尾 note 注入。

`ask_user` 向用户提结构化问题，对应宿主请求 `user.ask {questions}`，只在 Daemon 托管的回合里可用；`exec --foreground` 下返回 `denied`。`questions` 是列表，每项为 `{"question": str, "header": str?, "options": [{"label": str, "description": str?}]?, "multi": bool = False}`，只传一个 dict 时库把它包成列表，空列表返回 `invalid`。Daemon 为这次提问打开 `kind="question"` 的待决定事项，`decision_opened` 带上 `questions`；用户在 TUI 里逐题作答。有选项的题目单选或多选（`multi`），界面总会多给一项“其他（自由输入）”；省略 `options` 或给空列表的题目是可换行的文本框，切到这道题就直接输入，Enter 确定，Shift+Enter 换行，Esc 拒绝回答。返回值与问题一一对应，每项为 `{"choices": [选中的 label], "text": str | None}`，`text` 是“其他”里输入的内容。用户拒绝、提问超时或回合取消时抛出 `Declined`；程序放弃等待（例如被 `asyncio.timeout` 取消或进程退出），或发出请求的这次执行已经结束（例如 `create_task` 之后没有等待）时，宿主按拒绝结案。等待期间同一程序的其他宿主请求照常处理。

`praxis.goal.set(text)` 写入会话事件 `goal_set`，不接受检查命令参数，模型无法修改检查命令；检查命令只能来自用户的 `/goal --check "…" <text>`、CLI 的 `praxis session <ID> goal --check "…" <text>` 或配置 `[goal].check`。`goal.get()` 返回 `{"text", "check", "done", "summary"}`，没有目标时为 `None`；`check` 是生效的检查命令。`goal.done(summary)` 在工作区以会话的 shell（于 sandbox 内）运行检查命令，没有检查命令时直接写入 `goal_done`；检查命令在本次 `goal.done` 执行的期限内运行，受 `[execution].timeout_ms` 约束，回合取消时停止。通过时写入 `goal_done` 并返回 `{"done": true}`；未通过时返回 `{"done": false, "exitCode": ..., "output": ...}`，`output` 是标准输出接着标准错误，各保留最后 `[execution].result_bytes` 字节，截断时以 `[truncated]` 开头。`goal.block(reason, *, category=None)` 在遇到外部阻碍或需要人类决策时写入 `goal_blocked` 事件暂停自主推进（`/auto` 下回合收尾即以 `blocked: <reason>` 停止）。有未完成目标时，回合开始会在输入末尾追加一条 note，内容是目标原文，有 todo 时附上当前 todo。

`praxis.parent` 每次访问读取环境变量 `PRAXIS_PARENT`。有父会话时环境变量设为父会话 ID，向其调用的 `session_id` 对应固定目标 `"parent"`；顶层会话清除该变量，`parent` 为 `None`。`spawn`（支持 `profile` 派生 `[agents.profiles.<name>]` 定义的外部 ACP Agent）、会话和组的 `send` 默认使用 `notify="auto"`，`group` 省略时子会话加入调用方当前所在组；`worktree=True` 时 Daemon 为子会话分配独立 Git worktree（省略或假时不发送该字段）。`delegate` 同样支持 `profile=None`。

`praxis.self` 每次访问读取环境变量 `PRAXIS_SELF`（在 `Kernel::start` 启动 Python 解释器时由宿主写入当前会话 ID），返回当前会话的 `Session`；在非执行上下文中为 `None`。`await praxis.self.control("set_model", name=...)` 与 `control("set_effort", effort=...)` 只支持这两项操作，只修改自己的会话配置，记录方式与用户 `/model`、`/effort` 相同（更新会话保存的 `SessionModel`，不写事件），并在本次执行结束后的下一次模型请求生效：宿主在下一次请求前重配模型客户端；传入 `set_permissions` 一律拒绝，其他操作请用 `praxis.context` 等已有接口。

`fork(prompt=None, *, name=None, turn_id=None, boundary=None)` 走与 `/fork` 相同的已提交历史分叉路径：复制已完成回合、目标、Todo、模式、sandbox 覆盖与上下文快照，排除未结束回合、收件箱待办与自主模式状态；分叉仍是顶层会话，但记录父会话以便调用方通过 `Agent` 句柄 `wait`、`status`、`send`、`cancel` 和 `events` 控制它。`name` 给分叉设置全局唯一名称；`prompt` 非空时作为分叉会话的第一条消息并立即启动一个回合，返回的 `Agent.wait()` 等待该回合；`turn_id` 与 `boundary`（如 `"before"`）控制分叉位置，返回句柄另附 `turn_id`、`boundary`、`through_seq` 与 `draft`。该接口需要 Daemon，`exec --foreground` 下返回 `denied`。

`praxis.auto.start(goal=None, *, check=None, turns=None, time=None, cost=None)` 请求用户批准为当前会话开启自主模式，对应 `kind="auto"` 待决定事项，受 `[decisions.auto]` 的超时规则约束（默认到期拒绝）。`goal` 省略时使用当前未完成目标；提供时先校验非空并可在批准后覆盖目标，`check` 可覆盖该目标的检查命令；默认不限时长、轮次和费用，`time` 可用 `humantime` 字符串或秒数，`cost` 为正的美元上限。目标、sandbox、预算和是否已在自主模式都在打开决定前检查。只有用户接受后才写入 `goal_set`（如有覆盖）与 `auto_started`，本回合结束后由 Daemon 按正常自主模式续跑；拒绝、超时或回合取消抛出 `Declined`。`await praxis.auto.stop()` 无需批准，写入 `auto_stopped`（`reason="stopped by model"`）；`auto.start` 需要 Daemon（`exec --foreground` 下返回 `denied`），`auto.stop` 不需要。

`praxis.refine(global_=False)` 与 `praxis.distill(goal, global_=False)` 把与 `/refine [global]`、`/distill [global] <goal>` 相同的独立回合排到当前回合之后：当前会话写入者在当前回合正常结束后把 `turn_started` 的 kind 记为 `refine` 或 `distill` 并运行原有流程，模型提议的记忆或脚本、技能文件差异仍分别经 `[decisions.write]` 的 `kind="write"` 决定由用户逐个接受（`distill(..., global_=True)` 将技能文件写入全局 `<config_dir>/skills/`，无需项目信任）；当前回合取消、失败或被重定向时排队请求丢弃。调用立即返回 `"queued refine"` 或 `"queued distill"`，需要 Daemon，`exec --foreground` 下返回 `denied`；`distill` 的空目标返回 `invalid`。

`praxis.revert()` 通过现有 `undo::undo` 路径还原本会话最近一个有文件变更的已完成回合，先写入 `kind="undo"` 决定并受 `[decisions.undo]` 超时规则约束，用户接受后再次检查冲突、原子还原字节与权限并返回 `"undid ..."`，拒绝则返回 `"undo cancelled; no files were changed"`。撤销对象是最近一个有文件变更的已完成普通回合，不会撤销当前回合。该接口需要 Daemon，`exec --foreground` 下返回 `denied`。

`praxis.name(text)` 调用与 `session/name` 相同的 `history::rename_session` 将当前会话重命名（空名或重名返回 `invalid`），返回名字。`praxis.reload()` 走与 `/reload` 相同路径，重新读取配置、项目信任、入口指令与记忆快照、技能，写入新的 `context` 快照并更新会话保存的 sandbox；当前回合不会加载新的项目 `mcp.json` 与钩子，它们在下一个回合开始时按项目配置重新加载；同一执行里后续 `skills.*` 已看到新目录，下一次模型请求与下一次执行使用新快照和新 sandbox（解释器随之重建）。两个接口在直接运行与 Daemon 下都可用。

`fork`、`auto.start`、`refine`、`distill` 与 `revert` 需要 Daemon；在 `exec --foreground` 下调用返回 `denied`，消息说明需要 Daemon。

## 按条件查询历史

给出时间、范围或类型过滤条件即可省略关键词。下面按最近七天查询 Chat 的提问与回复，并保留来源。

```python
filters = dict(since="7d", kinds=["question", "answer"], include_bots=False)
page = await praxis.history.search(**filters)
for hit in page.items:
    print(hit.at, hit.project, hit.session_id, hit.seq, hit.snippet)
if page.items:
    original = await praxis.history.around(page.items[0], before=0, after=0)
if page.next_before is not None:
    older = await praxis.history.search(**filters, before=page.next_before)
```

`workspace` 精确匹配目录，`project` 匹配同项目的工作区。可叠加 `group`、`session`、`until` 或 `query`。默认包含 Bot 对话。`since` 与 `until` 包含指定时间点，纯日期是主机当地零点。精确范围可传带时区的 RFC 3339 时间。使用 `recent` 时沿 `next_before` 翻页至空。

默认检索提问、回复、报告和错误，有关键词时还匹配当前会话名。`kinds=["title"]` 同时查名称和首问首行的前 60 个字符，`kinds=["tool"]` 查命令，`kinds=["output"]` 按需扫描执行完成事件的 `output`。用 `contains:taskQueue.rs` 匹配标识符或路径内部的子串，ASCII 忽略大小写。截断输出若有归档，可从 `await praxis.session(hit.session_id).calls(turn_id=hit.turn_id)` 选出对应调用，再用 `await call.output.search(text)` 查归档。

`window = await praxis.history.around(hit, before=0, after=0)` 返回命中事件原文和同一会话的 `window.links`。用 `await praxis.history.around(window.session_id, link.seq)` 跟进来源、替换、工具执行、重放、折叠或摘要。压缩记录标明原文起止序号。`await praxis.sessions()` 返回可见会话的 `parent_id` 和 `fork_parent_id`，未记录的关系为空。

`await praxis.memory.get(id)` 按 ID 或唯一前缀读取记忆。`memory.search` 的命中项带 `score`、`reason` 和可选的 `source_session_id`。有来源时，可按会话查找原始问题、回答和工具证据。原生 Agent 只在工作达到收尾条件时得到一次提醒。它可以更新已有记忆，先检索论坛再回复或发帖，也可以跳过。外部 ACP Agent 通过 MCP 说明发现能力，是否使用由外部 Agent 决定。

## Bot 跨项目派活

全局 Bot 可以跨项目派活。工作区 Bot 的 `workspaces()` 只返回自己绑定且仍已登记的目录。`sessions()`、`history.search()`、`create_chat()` 和会话间的派活均按实际工作区路径限定。即使已知其他目录的会话 ID，也不能用它读取摘要、查历史或派活。

在 Bot 的 Python 解释器中，先查询目录，核对工作区和目标 ID。`sessions()` 返回查询时的状态，包含已归档会话。需要最新状态时调用 `await peer.status()`。

```python
chats = [s for s in await praxis.sessions() if not s.is_bot and not s.archived]
for s in chats:
    print(s.id, s.name, s.project, s.workspace, s.state)
```

将下例中的占位符换成上一步选定的 ID。`notify=True` 请求完成通知，`send_message` 返回投递结果。

```python
peer = praxis.session("<session_id>")
print(await peer.recap())
receipt = await peer.send_message("运行现有测试，回报失败用例和日志位置。", how="queue", notify=True)
print(receipt)
```

若目标项目没有合适的 Chat，先运行 `print(await praxis.workspaces())`。将列表中选定的完整路径传给 `peer = await praxis.create_chat(workspace)`，再用同一个发送接口派活。只有 Daemon 托管的 Bot 能调用这两个方法。普通 Chat 调用或传入未登记路径会收到 `denied`。

### 跨主机投递与查询

只有 Daemon 托管且未归档的全局 Bot 能调用 `praxis.bot_delivery`。先让用户在工作台完成[目标授权与绑定](../bots.md#用全局-bot-管理另一台主机上的-chat跨机投递)。下面的查询只读本 Bot 的目标与投递记录。

```python
outbox = await praxis.bot_delivery()
for target in outbox["targets"]:
    print(target["grant_id"], target["session_id"], target["scopes"])
for row in outbox["deliveries"]:
    print(row["delivery_id"], row["status"])
```

| `action` | 关键字参数和含义 |
| --- | --- |
| `list`（默认）、`get` | `list` 列出授权目标与出站投递。用 `get` 和 `delivery_id` 查看单条回执 |
| `discover`、`create` | 查询目标，或按已授权的原生 Chat 模板创建会话 |
| `send`、`followup` | 用 `text` 发送任务或跟进消息 |
| `steer`、`stop` | 传入最新的 `turn_id`。`steer` 还需要 `text` |
| `status`、`result`、`review` | 用 `parent_id` 引用原投递。审阅还需要 `text` 和最新的 `review_version` |

除 `list` 和 `get` 外，每次新操作都要指定目标的 `grant_id` 和新的 `delivery_id`。网络中断后先查回执，重试同一操作时沿用原编号和参数。若目标证据已变，重新读取差异，核对后以新编号提交审阅。

## 钩子

钩子让用户在会话的固定位置插入自己的程序。Python 钩子是文件里与事件同名的函数，参数是事件字典，见[配置参考](../configuration.md#钩子)：

| 事件 | 时机 | 运行方式 |
| --- | --- | --- |
| `before_execution(event)` | 模型提交的程序运行之前 | 复用会话级常驻 `hook_kernels` Python 解释器（每次事件在独立 `_ns` 命名空间运行），可用 `praxis` |
| `after_execution(event)` | 程序运行之后、结果交给模型之前 | 复用会话级常驻 `hook_kernels` Python 解释器（每次事件在独立 `_ns` 命名空间运行），可用 `praxis` |
| `turn_end(event)` | 模型给出最终文本、回合即将关闭时 | 每次事件启动独立的 `python3`，没有 `PRAXIS_HOST`，`praxis` 为 `None` |

文件放在全局 `config.toml` 同级的 `hooks/` 目录，或项目根目录的 `.praxis/hooks/`（仅项目受信任时加载）。`before_execution` 与 `after_execution` 惰性启动并复用会话级常驻 `hook_kernels`（在 `[sandbox]` 沙盒内运行，每次事件在隔离的 `_ns` 字典中加载并执行钩子函数，结束时关闭临时事件循环并恢复 `cwd`；超时、异常/非零退出或配置重载 `/reload` 时重置 `hook_kernels`）；`turn_end` 每次新建独立 `python3` 进程。钩子按路径顺序加载每个文件、把 `praxis` 放进全局命名空间并调用对应函数，函数可以是 `async def`。一个文件抛出异常不影响其他文件，回溯作为该钩子的输出。

返回值决定会话怎么做：字符串是给模型的 note（`before_execution`、`after_execution` 的 note 紧跟程序输出，`turn_end` 的只展示给用户）；`{"block": "原因"}` 在 `before_execution` 阻止程序运行，在 `turn_end` 让模型带着原因继续当前回合，在 `after_execution` 只作为 note；`None` 无事。钩子使用配置的执行超时。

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

`sleep` 对应宿主请求 `sleep {duration}`（`duration` 为毫秒，命令行为 `praxis host sleep SECONDS`）：宿主从上一次模型请求时的事件位置订阅本会话事件，到时间或本会话收到 `queue`、`steer`、`redirect` 消息时返回（上一次模型请求之后到达、模型还没看到的消息会立即唤醒），返回已休息的秒数与是否被消息唤醒，休息期间不请求模型、不消耗 Token；回合被取消（用户取消、自主模式时间预算截止）时同样结束。上限 12 小时，超过返回 `invalid`；没有 Daemon 时返回 `not available without a daemon`。

`event` 的字段：`event`、`session_id`、`turn_id`、`workspace`，执行类事件另有 `python`、`code` 与模型调用时的 `call_id`，`after_execution` 再带 `exitCode`、`output` 与 `error`。

## 宿主通信协议

协议采用单行 JSON 请求二元组 `[token, Request]`。每次调用新建一对 socket，把一端经 `$PRAXIS_HOST` 指向的通道用 `SCM_RIGHTS` 发给宿主（Python 用 `socket.send_fds`），在另一端写入请求、关闭写端并读取响应，见 [Core](core.md#哪些能力仍然需要宿主)。`Request` 枚举独立于 `clap` 的命令行定义，由单独的 `serde` 类型定义，`praxis host` 子命令负责把命令行参数转换成它，`praxis` 库则直接发送该请求，全部操作语义见 [Core](core.md) 与 [Agents](agents.md)。

`agent.wait`、`agent.events`、`session.events`、`session.ask` 与 `group.wait` 等流式请求允许在最终 `"result"` 或 `"error"` 之前写出多行 `{"event": ...}`。客户端断开连接只结束这一次等待或事件观察，不影响正在运行的目标会话。

## 错误

宿主错误返回 `{"error": {"code", "message"}}`。除 `invalid` 映射到内置 `ValueError` 外，表中的错误码均对应继承自 `PraxisError` 的子类；`invalid` 单独使用 `ValueError`，因为参数错误和宿主故障不是同一类。`already_resolved` 及表外未归类的错误码默认抛出基类 `PraxisError`。凭据不符时宿主不写响应，库收到空连接后抛出 `PraxisError("宿主没有返回响应")`。

| code | 异常 | 典型场景 |
| --- | --- | --- |
| `not_found` | `NotFound` | 会话、产物 `outputId`/`artifact`、作业、面板、订阅 `watch`、问题 ID、技能、MCP 服务或 Todo 项不存在 |
| `invalid` | `ValueError` | 参数不合法，例如 `seq` 超出范围、`jobs.*`/`artifacts.*`/`publish`/`ui`/`invalid form`/`progress`/`notify` 参数错误、作业名或产物 ID 有歧义、在非 Git 仓库使用 `worktree=True`、`web.fetch` 的地址不是 http 或 https |
| `denied` | `Denied` | 操作不在当前会话权限内，例如嵌套派生、操作他人的子会话/作业、在无 Daemon 下调用需要 Daemon 的能力或跨会话读取产物 |
| `busy` | `Busy` | 目标会话正在执行不能并行的互斥操作 |
| `limit` | `LimitExceeded` | 超出并发上限或跨会话唤醒深度限制 |
| `failed` | `AgentFailed` | 子会话的回合失败或网页抓取失败（连接失败、超时），`message` 是失败原因 |
| `cancelled` | `Cancelled` | 子会话的回合被取消 |
| `mcp` | `McpError` | MCP 服务返回错误 |
| `declined` | `Declined` | 用户拒绝回答 `ask_user` 或拒绝 `auto.start`，或提问/自主开启决定超时、回合被取消 |

用户取消当前回合时，宿主终止整个解释器进程组，Python 代码看不到异常。

## 系统提示

系统提示很短：说明两个常驻解释器，建议优先用 code mode（一段异步 Python 程序完成整个多步任务，用 `asyncio.gather` 并发、`asyncio.create_subprocess_exec` 跑命令，只打印下一步决策所需的内容），区分生命周期——本回合内短任务用 turn-scoped 的 `process`（回合结束终止），跨回合长任务用 Daemon 托管的持久 `job`；重型子代理应后台派生，按任务复杂度设定等待超时；主动用 `await praxis.context.status()` 管理上下文压力并适时折叠或带指令压缩，并提示可通过 `praxis.forum.*` / `praxis_forum_*` / `praxis forum` 访问跨会话共享的全局多智能体论坛，同时告知模型 `praxis` 模块的各项能力要先读内置技能。API 的签名与示例不放在系统前缀里，而放在随二进制发布的 10 个内置技能 `praxis-python`、`praxis-agents`、`praxis-host`、`praxis-interpreters`、`praxis-charts`、`praxis-handoff`、`web-search`、`praxis-workflow`、`praxis-acp`、`praxis-forum`（源文件在 `src/skills/builtin/`）中，由模型按需 `await praxis.skills.read(name)` 读取；可用操作先通过 `await praxis.capabilities()` 查询（同步暴露 `forum.list`、`forum.get`、`forum.post`、`forum.reply`、`forum.update`），完整参数与文档仍由 `help(praxis)` 提供，MCP 工具结构由 `mcp.tools(server)` 按需取得。

## 权限

库能做的事不超过当前回合。宿主按 `PRAXIS_CALL_TOKEN` 确定调用方的会话和回合，不接受模型传入的调用方身份。库不做额外校验，所有权限检查都在宿主侧完成，避免规则分散或被脚本绕过。

## 测试

Python 侧单元测试（[`tests/python/test_praxis.py`](../../tests/python/test_praxis.py)）用 `asyncio.start_unix_server` 启动模拟宿主，验证请求格式、错误映射和流式事件，不依赖 Rust。Rust 侧集成测试（[`tests/agents.rs`](../../tests/agents.rs) 与 [`tests/turn_smoke.rs`](../../tests/turn_smoke.rs)）在真实解释器里运行 `praxis` 代码，覆盖并发派生、跨代码块保存句柄、父回合结束时取消子会话，以及在执行外调用报错。

### 查看可见的 Session 或 Agent

`inspect()` 与 `status()` 返回同一类快照。空闲时 `progress` 为 None。daemon 运行中提供
`task, turn_id, started_at, phase, text, reasoning, calls, tool, command, execution_id, progress, retry`（其中 `progress` 为 `praxis.progress` 上报的 `ProgressItem`）。
local 只提供最近落库事件的 phase，若为 execution_started 还提供 tool 和 command。

```python
peer = praxis.session("blueberry-vole")  # 也可以使用 spawn 返回的 Agent
state = await peer.inspect()
print(state.status, state.progress)
for call in await peer.calls(limit=5):
    print(call.seq, call.tool, call.command, call.exit_code, call.duration_ms, call.output)
page = await peer.history(limit=20)
if page:
    older = await peer.history(before=page[0].seq)
    newer = await peer.history(after=page[-1].seq)
```

`await praxis.submit_report("修复登录", validation="12 项通过", blockers=None, data={"passed": 12})`（或 `await praxis.report.submit(...)`）只记录当前回合的交接信息（`validation` 与 `blockers` 均为 `str | None`，`data` 为可选结构化 JSON）。自动通知优先使用最后一次交接。用 `await peer.report()` 取得 `task`、`summary`、`validation`、`blockers`、`files` 与可选 `data`，缺少交接时使用最终答复，文件列表来自工作区快照；`Agent.wait()` 返回答复文本的同时也会把可选结构化载荷写入 `agent.data`。

`Session.send(text, *, how="queue", notify="auto")` 与 `Session.send_message(text, *, how="queue", notify="auto", turn_id=None)` 均支持 `how="queue" | "steer" | "redirect" | "inject"`（`inject` 在会话忙碌时等价于 `steer`，空闲时仅持久化待注入上下文而不唤醒会话）；`Session.send_message` 返回 `Delivery` 凭据（字段 `session_id`、`seq`、`duplicate`、`state`、`turn_id`、`replaced_by`，`state` 取 `queued | delivering | delivered | paused | retained | replaced | cancelled`）；`steer`/`redirect` 可传 `turn_id` 限定活动回合。`Delivery.status()` 刷新当前凭据而不跟随 `replaced_by`；`Delivery.wait(timeout=None)` 每 `0.05` 秒轮询直到离开 `("queued", "delivering")`（超时抛 `TimeoutError`）；`Delivery.cancel()` 只撤回自己尚未交付的消息，已被取走时返回实际状态，不取消活动回合。`Session.inbox`（`list()`、`edit(seq, text)`、`move(seq, before=None)`、`remove(seq)`）管理当前发送者发往目标会话的排队消息。

`Session.watch(on=..., wake=False, once=False, source_id=None, prompt=None, inject=False)`、`Session.unwatch(watch_id=None)` 与 `praxis.watches()`（返回订阅字典列表）的旧版/W2 作用域语义、共享 `job:<id>` 投递、手动停止作业时的唤醒抑制及 `inject=True`（触发后向当前会话写入待注入上下文而不唤醒新回合），见 [Agents](agents.md#寻址与持续回调-watches)。`Session.worktree()` 读取 `session.history` 的 `view="worktree"` 视图，返回隔离工作区状态与占用作业列表，见 [Orchestration](orchestration.md#worktree)；`Session.diff(from_turn, to_turn=None, path=None)` 按回合 ID 区间读取工作区快照净差异。

同一套摘要适用于普通会话、父子 Agent 和组员。默认查当前或最近回合，也可传 `turn_id`。传 `after` 只汇总该序号之后的事件，调用次数只统计所选范围内已结束的调用。摘要从事件生成，无额外模型请求。

| 调用 | 包含内容 |
|---|---|
| `await peer.summary()` | 状态、调用数、最后读到的 seq、最终答复 |
| `await peer.summary("folded")` | 另列每次工具调用的短命令和退出状态 |
| `await peer.summary("light")` | 命令、耗时、错误和输出预览 |
| `await peer.summary("full")` | 按序列出已存储的事件及原始载荷 |

子代理普通完成摘要和发给父会话的普通 `queue` 消息只留在收件箱，不启动新的父回合。需要完成唤醒时在派发时指定 `notify=True`。Daemon 按发送方、目标会话和回合去重。成功等待子 Agent 或从 `summary()`、`history()`、`report()` 读到 `turn_finished` 时，取消该调用方针对目标回合尚未交付的自动提醒（这与用户侧 `read_through` 游标相互独立，见 [Agents](agents.md#等待与结果)）。只查进度、工具调用（`calls()`）、组员空闲状态、`recap()` 或等待超时仍会保留提醒。已启动的回合不撤回。失败和待决定事项照常通知。显式 `True` 始终回传全文，`False` 静默，手动 watch 独立生效。

两种分页都按 seq 升序返回，limit 为 1–100。默认取最近一页，before 排除上界，
指定 after 时从下界之后向前递增读取，空列表表示范围内没有记录。
Event 提供 seq、turn_id、at、kind、text 和 payload。calls 只查 execution_finished，
ToolCall 还包含 turn_id、at、error 和 timed_out。`output` 是最多保留 512 个字符的 `CallOutput` 预览字符串（存在 `outputId` 时可继续调用 `.lines()`、`.tail()`、`.search()` 读取完整归档），错误同样截断至 512 字符，缺失的工具元数据为 None。
持续订阅用 `peer.events(after=seq)`。这些读取沿用原有会话可见范围。


### 按任务设置超时

`praxis.spawn` 和 `praxis.delegate` 创建 ACP 连接时可传 `connect_timeout`、`commands_timeout`、`idle_timeout` 和 `compact_timeout`。Python 参数以秒计，省略继承全局设置，传 `0` 关闭对应计时。重连时重新读取配置。

```python
child = await praxis.spawn("运行集成测试", profile="codex", connect_timeout=60, idle_timeout=1800)
result = await child.wait()
```

`await praxis.goal.done(summary, timeout=120)` 单独设置目标检查命令的期限。`praxis.output.lines` 默认返回 500 行，按 `page.nextOffset` 续读，显式 `limit=None` 读取全部匹配行。
