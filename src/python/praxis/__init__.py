"""Praxis 宿主库。Python 解释器启动时已经导入，并放进全局名字 praxis。

documents 在 Python 沙箱中同步处理文件。宿主操作均为 async，每次调用读取 PRAXIS_HOST 和 PRAXIS_CALL_TOKEN。PRAXIS_HOST
形如 fd:N，是解释器从宿主继承的通道；每次调用新建一对 socket，把一端经通道发给
宿主，在另一端收发。不要在导入时缓存这两个变量。句柄只保存 id，可以留给后面的代码块；
调用本身必须发生在同一次执行里。

子智能体通过 agent.spawn、agent.reuse、agent.wait 和 agent.list 调用宿主。delegate 在库内是
spawn 后立即 wait。Session 上的 status、send、cancel、events、watch、unwatch、
control 和 ask 走 session.*。praxis.reply 回答一个问题。Agent 是 Session 的子类，
只多一个 wait。
praxis.session(ref) 按引用取得任意会话。praxis.parent 每次读取环境变量
PRAXIS_PARENT：有所有者时运行时写入其会话 ID，顶层会话不设置。该句柄的 id
是所有者的会话 ID，发给宿主的 session 固定为 parent。praxis.self 每次读取
PRAXIS_SELF，返回当前会话的 Session；它的 control 以自身为目标，支持
set_model 与 set_effort。
先用 await praxis.capabilities() 查看可用操作，再用 help(praxis.jobs.start) 等查看签名。
praxis.models() 返回 /models 目录（含价格和可用账户）。praxis.fork() 按已提交
上下文分叉当前会话并返回 Agent；praxis.auto.start()/stop() 请求或关闭自主模式；
praxis.refine()/praxis.distill() 排队记忆与技能整理；praxis.revert() 经撤销决定
还原最近改动；praxis.name() 与 praxis.reload() 重命名和重载当前会话；
praxis.forum.list()/get()/post()/reply()/update() 访问全局多智能体论坛；
praxis.ports.forward()/list()/close() 管理本地开发端口代理转发；
praxis.memory.list()/search()/create()/update()/delete() 读写持久化结构化记忆。
"""

import asyncio
import base64
import json
import os
import socket
import time
from collections.abc import Sequence
from dataclasses import dataclass, field, fields

from . import documents

_OUTSIDE = "praxis 只能在执行中的程序里使用"
_POLL_SECONDS = 0.05


class PraxisError(Exception):
    """宿主调用失败。"""


class NotFound(PraxisError):
    """输出、会话、技能或 MCP 服务不存在。"""


class Denied(PraxisError):
    """当前会话无权做这个操作。"""


class Busy(PraxisError):
    """目标正在执行不能并行的操作。"""


class LimitExceeded(PraxisError):
    """超出并发上限。"""


class AgentFailed(PraxisError):
    """子智能体的回合失败。message 是失败原因。"""


class Cancelled(PraxisError):
    """子智能体的回合被取消。"""


class McpError(PraxisError):
    """MCP 服务返回错误。"""


class Declined(PraxisError):
    """用户拒绝回答提问，或提问超时、回合被取消。"""


# invalid 对应内置 ValueError，不继承 PraxisError。见 python.md。
_CODES = {
    "not_found": NotFound,
    "denied": Denied,
    "busy": Busy,
    "limit": LimitExceeded,
    "failed": AgentFailed,
    "cancelled": Cancelled,
    "mcp": McpError,
    "declined": Declined,
}


def _take(cls, data):
    names = {item.name for item in fields(cls)}
    return cls(**{key: value for key, value in data.items() if key in names})


def _check(reply):
    error = reply.get("error") if isinstance(reply, dict) else None
    if error is None:
        return
    code = error.get("code") if isinstance(error, dict) else None
    message = error.get("message") if isinstance(error, dict) else str(error)
    if code == "invalid":
        raise ValueError(message)
    raise _CODES.get(code, PraxisError)(message)


async def _open(op, **fields):
    host = os.environ.get("PRAXIS_HOST")
    token = os.environ.get("PRAXIS_CALL_TOKEN")
    if not host or not token:
        raise PraxisError(_OUTSIDE)
    channel = socket.socket(fileno=os.dup(int(host.removeprefix("fd:"))))
    mine, theirs = socket.socketpair()
    payload = {"op": op, **{k: v for k, v in fields.items() if v is not None}}
    with channel, theirs:
        reader, writer = await asyncio.open_unix_connection(sock=mine)
        # Keep both ends alive until the host has received its descriptor.
        socket.send_fds(channel, [b"p"], [theirs.fileno()])
        await reader.readexactly(1)
        writer.write(json.dumps([token, payload], ensure_ascii=False).encode())
        await writer.drain()
        writer.write_eof()
    return reader, writer


async def _read_frame(reader):
    """Drain large NDJSON events incrementally without disabling transport backpressure."""
    frame = bytearray()
    while True:
        try:
            frame.extend(await reader.readuntil(b"\n"))
            return frame
        except asyncio.LimitOverrunError as exc:
            frame.extend(await reader.readexactly(exc.consumed))
        except asyncio.IncompleteReadError as exc:
            frame.extend(exc.partial)
            return frame


async def _call(op, **fields):
    reader, writer = await _open(op, **fields)
    try:
        raw = await reader.read()
    finally:
        writer.close()
        await writer.wait_closed()
    if not raw.strip():
        raise PraxisError("宿主没有返回响应")
    reply = json.loads(raw)
    _check(reply)
    return reply["result"]


async def _wait_result(session_ids, *, any=False, timeout=None):
    """timeout 以秒计，发给宿主时四舍五入成毫秒。"""
    milliseconds = None if timeout is None else int(round(timeout * 1000))
    reader, writer = await _open(
        "agent.wait",
        session_ids=session_ids,
        any=any,
        timeout=milliseconds,
    )
    try:
        result = None
        while True:
            line = await _read_frame(reader)
            if not line:
                break
            reply = json.loads(line)
            _check(reply)
            if "result" in reply:
                result = reply["result"]
    finally:
        writer.close()
        await writer.wait_closed()
    if not isinstance(result, dict):
        raise PraxisError("宿主没有返回响应")
    if result.get("timed_out"):
        raise TimeoutError("agent.wait timed out")
    return result.get("finished") or []


def _finished_text(row):
    status = row.get("status")
    reason = row.get("reason") or ""
    if status == "failed":
        raise AgentFailed(reason or "agent failed")
    if status == "cancelled":
        raise Cancelled(reason or "agent cancelled")
    text = row.get("text")
    return text if isinstance(text, str) else ""


def _event_from(frame):
    payload = frame.get("payload")
    if isinstance(payload, dict) and isinstance(payload.get("text"), str):
        text = payload["text"]
    elif isinstance(payload, dict) and isinstance(payload.get("content"), str):
        text = payload["content"]
    elif payload is None:
        text = ""
    else:
        text = json.dumps(payload, ensure_ascii=False)
    return Event(
        seq=frame["seq"], kind=frame["kind"], text=text,
        turn_id=frame.get("turn_id"), at=frame.get("at"), payload=payload,
    )


@dataclass
class Event:
    """一条已提交的会话事件。"""

    seq: int
    kind: str
    text: str
    turn_id: str | None = None
    at: str | None = None
    payload: object = None


class CallOutput(str):
    """前 512 个字符的预览。按完成事件读取同一会话的归档。"""

    def __new__(cls, preview, session_id, seq, output_id):
        value = super().__new__(cls, preview)
        value.session_id = session_id
        value.seq = seq
        value.outputId = output_id
        return value

    async def lines(self, *, offset=0, contains=None, limit=50, tail=False):
        """返回 Page。下一页传 offset=page.nextOffset。"""
        if self.outputId is None:
            raise NotFound("没有归档，仅有预览")
        return _take(Page, await _call(
            "session.callOutput", session_id=self.session_id, seq=self.seq,
            offset=offset, contains=contains, limit=limit, tail=tail,
        ))

    async def tail(self, limit=50):
        """读取归档最后 limit 行。"""
        return await self.lines(limit=limit, tail=True)

    async def search(self, text, *, offset=0, limit=50):
        """从字节 offset 起查找含有指定文本的行。"""
        return await self.lines(offset=offset, contains=text, limit=limit)


@dataclass
class Hit:
    project: str
    session_id: str
    name: str | None
    turn_id: str
    seq: int
    cursor: int
    at: str
    kind: str
    snippet: str
    match_ranges: list = field(default_factory=list)
    score: float | None = None


@dataclass
class HistoryLink:
    """同一会话的直接引用。用 history.around(window.session_id, link.seq) 回读。"""
    relation: str
    seq: int
    kind: str


@dataclass
class HistoryWindow:
    links: list[HistoryLink]
    session_id: str
    center_seq: int
    events: list[Event]
    before_truncated: bool
    after_truncated: bool


@dataclass
class SearchPage:
    items: list[Hit]
    next_before: int | None


@dataclass
class ToolCall:
    """已完成的工具调用。outputId 为 None 时只有预览。"""

    seq: int
    turn_id: str
    at: str
    tool: str | None
    command: str | None
    exit_code: int | None
    duration_ms: int | None
    output: CallOutput
    outputId: str | None
    truncated: bool
    failed: bool
    error: str | None = None
    timed_out: bool = False


@dataclass
class Page:
    """output.lines 的一页。nextOffset 是下一页的字节位置。"""

    lines: list
    nextOffset: int
    eof: bool


@dataclass
class Chunk:
    """一次 process.read。exitCode 在进程退出前是 None；单次最多读取 64 KiB，超出时 capped 为 True。"""

    text: str
    nextOffset: int
    eof: bool
    exitCode: int | None
    running: bool
    capped: bool = False


@dataclass
class Skill:
    name: str
    description: str
    scope: str
    path: str


@dataclass
class Model:
    """models.list 的一项。key 可用于 self.control 的 set_model 或 spawn(model=…)."""
    key: str
    id: str
    provider: str | None
    api: str
    context_window: int
    reserve_output_tokens: int
    pricing: dict
    usable: bool
    accounts: list
    current: bool = False
    fast: bool = False


@dataclass
class Tool:
    """MCP 工具。inputSchema 是 JSON Schema，其余宿主字段忽略。"""

    name: str
    description: str | None = None
    inputSchema: dict | None = None


@dataclass
class Usage:
    """session.context 的当前响应。meter 是一行用量摘要。"""

    meter: str
    seq: int


@dataclass
class ContextStatus:
    """session.context.status 的只读详细状态。"""

    window: int
    estimated_input: int
    measured_input: int | None
    auto_compact_at: int | None
    remaining_before_compact: int | None
    max_output: int
    current_output_budget: int
    last_compaction: dict | None = None
    folded_through_seq: int = 0


@dataclass
class Todo:
    """Todo 列表的一项。status 是 pending、in_progress 或 done；phase 是所属阶段名，可为 None。"""

    id: int
    text: str
    status: str
    phase: str | None = None
    notes: str | None = None


@dataclass
class Schedule:
    """一条定时任务。next_at 和 created_at 是 Unix 毫秒时间戳。"""

    id: str
    session_id: str
    prompt: str
    kind: str
    spec: str
    next_at: int
    created_by: str | None = None
    created_at: int = 0


def _schedule_spec(value):
    if value is None:
        return None
    if isinstance(value, bool):
        raise ValueError("schedule duration cannot be bool")
    if isinstance(value, int):
        return f"{value}s"
    if isinstance(value, float):
        return f"{int(round(value * 1000))}ms"
    return value


class schedule:
    """Daemon 定时任务。"""

    @staticmethod
    async def add(prompt, *, at=None, every=None, cron=None, session=None):
        """新增定时任务，返回任务 id。at/every/cron 恰传一个；session 省略时为自己。"""
        ref = session._wire_id if isinstance(session, Session) else session
        result = await _call(
            "schedule.add",
            prompt=prompt,
            at=_schedule_spec(at),
            every=_schedule_spec(every),
            cron=cron,
            session=ref,
        )
        return result["id"]

    @staticmethod
    async def list():
        """列出与当前会话相关的定时任务。"""
        rows = await _call("schedule.list")
        return [_take(Schedule, row) for row in rows]

    @staticmethod
    async def runs(schedule_id, *, before=None, limit=20):
        """按新到旧返回运行记录 items 和翻页游标 next_before。"""
        return await _call("schedule.runs", schedule_id=schedule_id, before=before, limit=limit)

    @staticmethod
    async def remove(id):
        """删除定时任务。"""
        await _call("schedule.remove", id=id)


class history:
    """已提交的会话事件。"""

    @staticmethod
    async def search(
        query="",
        *,
        session=None,
        project=None,
        workspace=None,
        include_bots=True,
        session_ids=None,
        group=None,
        kinds=None,
        exclude=None,
        since=None,
        until=None,
        sort=None,
        before=None,
        limit=20,
    ):
        """搜索历史，不标记已读。kinds 可选 title、question、answer、report、error、tool（命令）、output（结果）。
        用 contains:片段 搜索字面子串。返回 SearchPage，可将 items 中的 Hit 交给 history.around。
        已有过滤条件时可省略关键词。workspace 精确匹配目录，project 覆盖同一项目。
        session_ids 限定多个会话 ID，空列表无结果。include_bots=False 排除 Bot 对话。sort 可选 recent 或 relevance。
        将 next_before 传给 before 翻页（仅 recent 排序），None 表示已到末页。
        工作区 Bot 只搜索本工作区，其他会话默认搜索守护进程可见的会话，独立运行时默认只搜当前会话。
        """
        ref = session.id if isinstance(session, Session) else session
        scope = {
            "session_id": ref,
            "project": os.path.abspath(project) if project is not None else None,
        }
        if workspace is not None:
            scope["workspace"] = os.path.abspath(workspace)
        if session_ids is not None:
            scope["session_ids"] = list(session_ids)
        if not include_bots:
            scope["include_bots"] = False
        if group is not None:
            scope["group"] = group
        page = await _call(
            "history.search",
            query=query,
            scope=scope,
            kinds=kinds,
            exclude=exclude or None,
            since=since,
            until=until,
            sort=sort,
            before=before,
            limit=limit,
        )
        return SearchPage([_take(Hit, row) for row in page["items"]], page["next_before"])

    @staticmethod
    async def around(session, seq=None, *, before=20, after=20):
        """读取指定 seq 前后的会话事件窗口及 links（来源、替换、执行、压缩关系），不标记已读。

        第一个参数可传 Hit、Session 或会话 id（None 表示当前会话）。
        """
        if isinstance(session, Hit):
            if seq is not None:
                raise ValueError("seq must be omitted when passing a Hit")
            ref, seq = session.session_id, session.seq
        else:
            if seq is None:
                raise ValueError("seq is required")
            ref = session.id if isinstance(session, Session) else session
        data = await _call(
            "history.around",
            session_id=ref,
            seq=seq,
            before=before,
            after=after,
        )
        return HistoryWindow(
            links=[_take(HistoryLink, row) for row in data["links"]],
            session_id=data["session_id"],
            center_seq=data["center_seq"],
            events=[_event_from(row) for row in data["events"]],
            before_truncated=data["before_truncated"],
            after_truncated=data["after_truncated"],
        )

    @staticmethod
    async def read(*, after=0, limit=None):
        """读取 seq 大于 after 的事件。limit 省略表示不限制条数。"""
        rows = await _call("history.read", after=after, limit=limit)
        return [_take(Event, row) for row in rows]


class output:
    """按 outputId 读取程序输出。"""

    @staticmethod
    async def lines(id, *, offset=0, contains=None, limit=500):
        """从字节 offset 起读取一页匹配行。用 nextOffset 续读，limit=None 读完。"""
        return _take(
            Page,
            await _call(
                "output.lines", id=id, offset=offset, contains=contains, limit=limit
            ),
        )


@dataclass
class Process:
    """后台进程。只保存 taskId，下一个代码块里仍可 read、wait、stop。"""

    taskId: str
    outputId: str

    async def read(self, *, offset=0, limit=None):
        """读取从字节 offset 起的输出。"""
        return _take(
            Chunk,
            await _call("process.read", id=self.taskId, offset=offset, limit=limit),
        )

    async def wait(self, *, timeout=None):
        """轮询 read，直到进程退出，返回退出码。超时抛出 TimeoutError。"""
        deadline = None if timeout is None else time.monotonic() + timeout
        while True:
            chunk = await self.read()
            if chunk.exitCode is not None:
                return chunk.exitCode
            if deadline is not None and time.monotonic() >= deadline:
                raise TimeoutError("process.wait timed out")
            await asyncio.sleep(_POLL_SECONDS)

    async def stop(self):
        """停止进程并返回退出码。"""
        result = await _call("process.stop", id=self.taskId)
        return result["exitCode"]


class process:
    """本回合持有的后台进程。"""

    @staticmethod
    async def start(command):
        """用会话的 shell 启动命令，返回 Process。"""
        started = await _call("process.start", command=command)
        return _take(Process, started)


@dataclass
class Job:
    """由 daemon 托管的持久作业，可跨回合查询、读取日志和停止。"""

    id: str
    session_id: str
    turn_id: str
    command: str
    cwd: str
    state: str
    output_id: str
    wake: bool = False
    wake_status: str = "none"
    created_at: int = 0
    running: bool = False
    name: str | None = None
    pid: int | None = None
    exit_code: int | None = None
    reason: str | None = None
    stopped_by: str | None = None
    wake_seq: int | None = None
    started_at: int | None = None
    ended_at: int | None = None

    async def status(self):
        """从 daemon 刷新作业状态，返回最新 Job。"""
        return _take(Job, await _call("jobs.get", id=self.id))

    async def read(self, *, offset=0, limit=None, tail_bytes=None):
        """读取从字节 offset 起的输出，或用 tail_bytes 读取尾部（与非零 offset 互斥），返回 Chunk。"""
        return _take(
            Chunk,
            await _call(
                "jobs.read",
                id=self.id,
                offset=offset,
                limit=limit,
                tail_bytes=tail_bytes,
            ),
        )

    async def wait(self, *, timeout=None):
        """轮询作业状态直到进入终态，返回终态 Job。超时抛出 TimeoutError。"""
        deadline = None if timeout is None else time.monotonic() + timeout
        while True:
            current = await self.status()
            if not current.running:
                return current
            if deadline is not None and time.monotonic() >= deadline:
                raise TimeoutError("jobs.wait timed out")
            await asyncio.sleep(_POLL_SECONDS)

    async def stop(self):
        """停止作业进程组并返回最新 Job。"""
        return _take(Job, await _call("jobs.stop", id=self.id))


class jobs:
    """由 daemon 托管、跨回合存活的持久作业。"""

    @staticmethod
    async def start(command, *, name=None, wake=False):
        """在当前沙箱和工作目录启动 daemon 作业。回合结束后仍运行，保存返回的 id。

        job = await praxis.jobs.start("printf done")
        print(job.id)
        后续回合用 job = await praxis.jobs.get(保存的ID)，再用
        print((await job.read()).text) 查看输出。只需本回合时用 praxis.process.start。
        """
        return _take(
            Job,
            await _call("jobs.start", command=command, name=name, wake=wake),
        )

    @staticmethod
    async def list(*, session=None, state=None):
        """列出持久作业，可按会话或状态筛选。"""
        rows = await _call("jobs.list", session=session, state=state)
        return [_take(Job, row) for row in rows]

    @staticmethod
    async def get(ref, *, session=None):
        """按 ID 或唯一名称查询持久作业；重名会抛出 ValueError 并列出候选。"""
        return _take(Job, await _call("jobs.get", id=ref, session=session))


class mcp:
    """已启用的 MCP 服务。"""

    @staticmethod
    async def servers():
        """返回服务名称列表。"""
        return await _call("mcp.servers")

    @staticmethod
    async def search(query, limit=8):
        """按名称或描述搜索已启用服务的工具。返回 tools 摘要和按服务名索引的 errors。"""
        return await _call("mcp.search", query=query, limit=limit)

    @staticmethod
    async def tools(server):
        """返回该服务的工具列表。"""
        rows = await _call("mcp.tools", server=server)
        return [_take(Tool, row) for row in rows]

    @staticmethod
    async def call(server, tool, /, **args):
        """调用工具。参数序列化为 JSON 对象。

        isError 为真时抛出 McpError。否则有 structuredContent 就返回它；
        否则把 type 为 text 的 content 按顺序拼接，能解析成 JSON 则返回对象，
        否则返回字符串。都没有时返回宿主的原始结果。
        """
        result = await _call("mcp.call", server=server, tool=tool, arguments=args)
        if isinstance(result, dict) and result.get("isError"):
            raise McpError(_mcp_text(result) or "MCP tool failed")
        if isinstance(result, dict) and result.get("structuredContent") is not None:
            return result["structuredContent"]
        text = _mcp_text(result)
        if text is None:
            return result
        try:
            return json.loads(text)
        except json.JSONDecodeError:
            return text


def _mcp_text(result):
    content = result.get("content") if isinstance(result, dict) else None
    if not isinstance(content, list):
        return None
    parts = [
        part.get("text", "")
        for part in content
        if isinstance(part, dict) and part.get("type") == "text"
    ]
    if not parts:
        return None
    return "".join(parts)


class skills:
    """可调用的 Skill。"""

    @staticmethod
    async def list():
        """返回 Skill 列表。"""
        rows = await _call("skills.list")
        return [_take(Skill, row) for row in rows]

    @staticmethod
    async def read(name):
        """返回 Skill 正文。"""
        return (await _call("skills.read", name=name))["text"]


class goal:
    """当前会话的目标。"""

    @staticmethod
    async def get():
        """返回当前目标字典 {text, check, done, summary}，没有目标时为 None。"""
        return await _call("goal.get")

    @staticmethod
    async def set(text):
        """设置目标原文并返回目标字典。检查命令只能由用户配置。"""
        return await _call("goal.set", text=text)

    @staticmethod
    async def done(summary, *, timeout=None):
        """运行检查命令，通过时写入 goal_done 并返回 {"done": True}。

        未通过时返回 {"done": False, "exitCode": ..., "output": ...}。
        没有检查命令时直接完成。
        """
        return await _call("goal.done", summary=summary, timeout_ms=_timeout_ms(timeout))

    @staticmethod
    async def block(reason, *, category=None):
        """标记当前目标受外部条件阻塞并记录原因，/auto 模式下会停止后续自动推进。"""
        return await _call("goal.block", reason=reason, category=category)


class context:
    """当前会话的工作视图。"""

    @staticmethod
    async def usage():
        """返回 Usage。meter 是宿主给出的一行摘要，seq 是当前历史序号。"""
        return _take(Usage, await _call("session.context"))

    @staticmethod
    async def status():
        """只读返回当前上下文窗口、估算/实测输入、自动压缩阈值、输出预算与上次压缩。"""
        return _take(ContextStatus, await _call("session.context.status"))

    @staticmethod
    async def fold(through=None):
        """折叠到 through，省略则折叠到当前序号。返回实际折叠到的 seq。"""
        return (await _call("session.fold", through=through))["through"]

    @staticmethod
    async def unfold():
        """展开工作视图。"""
        await _call("session.unfold")

    @staticmethod
    async def compact(instructions=None):
        """在本回合下一次模型请求前压缩上下文，instructions 写明摘要必须保留的内容。

        程序运行时上下文不能改写，所以只是登记；之后的 meter 显示压缩结果。
        同一边界前多次调用以最后一次的 instructions 为准。
        """
        await _call("session.compact", instructions=instructions)

    @staticmethod
    async def pin(seq):
        """固定一条 user_message。seq 不是用户消息时宿主返回 invalid。"""
        await _call("session.pin", seq=seq)

    @staticmethod
    async def unpin(seq):
        """解除固定。"""
        await _call("session.unpin", seq=seq)


class todo:
    """当前会话的 Todo 列表。"""

    @staticmethod
    async def get():
        """返回 Todo 列表。"""
        rows = await _call("todo.get")
        return [_take(Todo, row) for row in rows]

    @staticmethod
    async def set(items):
        """替换整个列表。items 的每项是字符串或 {id?, text, status?, phase?, notes?} 字典。多步工作按阶段分组：phase 用「调研」「实现」「验证」这类短名，同名属于同一阶段，同一时刻只留一项 in_progress。"""
        if isinstance(items, (str, dict)):
            items = [items]
        normalized = []
        for item in items:
            if isinstance(item, str):
                normalized.append(item)
            elif isinstance(item, dict):
                normalized.append({k: v for k, v in item.items() if v is not None})
            else:
                raise ValueError("todo items must be strings or objects")
        rows = await _call("todo.set", items=normalized)
        return [_take(Todo, row) for row in rows]

    @staticmethod
    async def update(id, *, status=None, text=None, notes=None):
        """修改一项的状态、文本或验收备注。传入空字符串清空备注。"""
        row = await _call("todo.update", id=id, status=status, text=text, notes=notes)
        return _take(Todo, row)


@dataclass
class Fetched:
    """web.fetch 的结果。text 受 result_bytes 限制，完整正文用 output.lines(outputId) 读取。"""

    url: str
    status: int
    contentType: str | None
    text: str
    outputId: str
    truncated: bool


@dataclass
class WebLink:
    """web.scrape 提取的单个绝对化、去重后的链接。"""

    url: str
    text: str | None = None
    title: str | None = None


@dataclass
class ScrapedPage:
    """web.scrape 的统一结构化结果。error 非空时表示可恢复失败。"""

    ok: bool
    backend: str
    url: str
    final_url: str
    status: int
    content_type: str
    title: str | None = None
    description: str | None = None
    canonical: str | None = None
    language: str | None = None
    markdown: str | None = None
    html: str | None = None
    links: list[WebLink] = field(default_factory=list)
    output_id: str | None = None
    truncated: bool = False
    error: str | None = None


@dataclass
class MapEntry:
    """web.map 发现的单个同源规范化 URL 条目。"""

    url: str
    source: str
    title: str | None = None
    description: str | None = None


@dataclass
class MapResult:
    """web.map 的统一结构化结果。error 非空时表示可恢复失败。"""

    ok: bool
    backend: str
    url: str
    final_url: str
    status: int
    links: list[MapEntry] = field(default_factory=list)
    truncated: bool = False
    error: str | None = None


@dataclass
class CrawlResult:
    """web.crawl 的统一结构化结果（MCP 透传）。error 非空时表示可恢复失败。"""

    ok: bool
    backend: str
    url: str | None = None
    job_id: str | None = None
    status: str | None = None
    total: int | None = None
    completed: int | None = None
    pages: list[ScrapedPage] = field(default_factory=list)
    output_id: str | None = None
    truncated: bool = False
    error: str | None = None


@dataclass
class SearchResponse:
    """web.search 的统一结构化结果。error 非空时可由模型改选其他 backend。"""

    ok: bool
    backend: str
    query: str
    call_id: str
    results: list = field(default_factory=list)
    citations: list = field(default_factory=list)
    provider_executed: bool = False
    error: str | None = None
    session_id: str | None = None
    turn_id: str | None = None


class web:
    """网页抓取。请求由宿主发出，不受解释器所在环境的网络限制。"""

    @staticmethod
    async def fetch(url, *, raw=False):
        """GET 一个 http 或 https 地址，跟随重定向，30 秒超时。

        HTML 转成 Markdown，其余文本类型原样返回；raw 为真时不转换。只接受
        文本类的 Content-Type，其余抛 ValueError；正文最多读取 result_bytes 的
        256 倍，余下丢弃并置 truncated。url 是重定向之后的最终地址。
        """
        return _take(Fetched, await _call("web.fetch", url=url, raw=raw or None))

    @staticmethod
    async def scrape(
        url,
        *,
        formats=None,
        only_main_content=True,
        include_tags=None,
        exclude_tags=None,
        max_length=None,
        backend=None,
    ):
        """抓取并解析单个网页为 metadata、Markdown、HTML 与去重绝对链接。

        失败时不抛致命异常，而是返回带 error 的 ScrapedPage。
        """
        row = await _call(
            "web.scrape",
            url=url,
            formats=list(formats) if formats is not None else None,
            only_main_content=bool(only_main_content),
            include_tags=list(include_tags) if include_tags is not None else None,
            exclude_tags=list(exclude_tags) if exclude_tags is not None else None,
            max_length=max_length,
            backend=backend,
        )
        links = [_take(WebLink, item) for item in row.get("links") or []]
        return _take(ScrapedPage, {**row, "links": links})

    @staticmethod
    async def map(
        url,
        *,
        search=None,
        limit=100,
        include_paths=None,
        exclude_paths=None,
        backend=None,
    ):
        """从单页发现同源、规范化、去重后的站点 URL 目录。

        失败时不抛致命异常，而是返回带 error 的 MapResult。
        """
        row = await _call(
            "web.map",
            url=url,
            search=search,
            limit=limit,
            include_paths=list(include_paths) if include_paths is not None else None,
            exclude_paths=list(exclude_paths) if exclude_paths is not None else None,
            backend=backend,
        )
        links = [_take(MapEntry, item) for item in row.get("links") or []]
        return _take(MapResult, {**row, "links": links})

    @staticmethod
    async def crawl(
        url=None,
        *,
        job_id=None,
        limit=None,
        max_depth=None,
        include_paths=None,
        exclude_paths=None,
        backend=None,
    ):
        """通过 MCP（CRW/Firecrawl）发起或查询多页爬取任务。

        传入 url 发起任务，传入 job_id 查询任务状态与结果。失败时不抛致命异常，
        而是返回带 error 的 CrawlResult。
        """
        row = await _call(
            "web.crawl",
            url=url,
            job_id=job_id,
            limit=limit,
            max_depth=max_depth,
            include_paths=list(include_paths) if include_paths is not None else None,
            exclude_paths=list(exclude_paths) if exclude_paths is not None else None,
            backend=backend,
        )
        pages = [
            _take(
                ScrapedPage,
                {
                    **item,
                    "links": [_take(WebLink, link) for link in item.get("links") or []],
                },
            )
            for item in row.get("pages") or []
        ]
        return _take(CrawlResult, {**row, "pages": pages})

    @staticmethod
    async def search(query, *, limit=5, backend=None):
        """统一搜索接口：优先 MCP/Magpie，其次配置的 Praxis 后端，返回来源 URL 与 citations。

        失败时不抛致命异常，而是返回带 error 的 SearchResponse 供模型改用其他后端。
        """
        return _take(
            SearchResponse,
            await _call("web.search", query=query, limit=limit, backend=backend),
        )


@dataclass
class Status:
    """agent.status 和 agent.list 的一项。status 是 running、idle、failed 或 cancelled。"""

    session_id: str
    status: str
    name: str | None = None
    turn_id: str | None = None
    usage: dict | None = None
    progress: dict | None = None


def _notify(value):
    if value == "auto":
        return None
    if not isinstance(value, bool):
        raise ValueError("notify must be 'auto', True or False")
    return value


@dataclass
class Report:
    turn_id: str | None
    task: str | None = None
    summary: str | None = None
    validation: str | None = None
    blockers: str | None = None
    files: list[str] | None = None
    data: object = None


async def submit_report(summary, *, validation=None, blockers=None, data=None):
    """将本回合的结论、实际验证、阻塞和可选结构化数据存入历史，不另发消息。"""
    await _call(
        "report.submit",
        summary=summary,
        validation=validation,
        blockers=blockers,
        data=data,
    )


class report:
    """结构化回合报告提交入口。"""

    @staticmethod
    async def submit(summary, *, validation=None, blockers=None, data=None):
        """同 submit_report：将结论、验证、阻塞和可选结构化 data 写入 agent_report。"""
        await submit_report(summary, validation=validation, blockers=blockers, data=data)


@dataclass
class Delivery:
    """一次发送的凭据。只有 delivered 才有实际接收回合 turn_id。"""

    session_id: str
    seq: int
    duplicate: bool
    state: str
    turn_id: str | None
    replaced_by: int | None

    async def _refresh(self, cancel):
        row = await _call("session.delivery", session=self.session_id, seq=self.seq, cancel=cancel)
        self.state = row["state"]
        self.turn_id = row["turn_id"]
        self.replaced_by = row["replaced_by"]
        return self

    async def status(self):
        """刷新并返回本凭据，不跟随替换消息。"""
        return await self._refresh(False)

    async def wait(self, timeout=None):
        """等待交付或停止自动投递，不等业务结果。超时只结束等待。"""
        deadline = None if timeout is None else time.monotonic() + timeout
        while True:
            await self.status()
            if self.state not in ("queued", "delivering"):
                return self
            if deadline is not None and time.monotonic() >= deadline:
                raise TimeoutError("delivery.wait timed out")
            await asyncio.sleep(_POLL_SECONDS)

    async def cancel(self):
        """撤回自己尚未交付的消息。已被取走时返回实际状态，不取消回合。"""
        return await self._refresh(True)


class _Inbox:
    """只管理当前发送者发往目标会话的排队消息。每次返回 paused 和 pending。"""

    def __init__(self, target):
        self._target = target

    async def _request(self, action, **fields):
        return await _call("session.inbox", session=self._target,
                           operation=dict(action=action, **fields))

    async def list(self):
        return await self._request("list")

    async def edit(self, seq, text):
        return await self._request("edit", seq=seq, text=text)

    async def move(self, seq, before=None):
        return await self._request("move", seq=seq, before=before)

    async def remove(self, seq):
        return await self._request("remove", seq=seq)


class Session:
    """一个会话的句柄。只保存 id，下一个代码块里仍可调用。"""

    def __init__(self, id, name=None, *, wire_id=None, _self=False, workspace=None,
                 project=None, state=None, is_bot=False, bot_scope=None, archived=False, parent_id=None, fork_parent_id=None):
        self.fork_parent_id = fork_parent_id
        self.parent_id = parent_id
        self.workspace = workspace
        self.project = project
        self.state = state
        self.is_bot = is_bot
        self.bot_scope = bot_scope
        self.archived = archived
        self.id = id
        self.name = name
        self._wire_id = id if wire_id is None else wire_id
        self._self = _self
        self.inbox = _Inbox(self._wire_id)

    async def status(self):
        """返回 Status，并把 name 更新为宿主当前记录的名字。"""
        row = await _call("session.status", session=self._wire_id)
        self.name = row.get("name")
        return _take(Status, row)

    inspect = status

    async def _page(self, after, before, limit, calls, turn_id=None, full=False, failed=None):
        if not 1 <= limit <= 100:
            raise ValueError("limit must be between 1 and 100")
        return await _call(
            "session.history", session=self._wire_id, after=after,
            before=before, limit=limit, calls=calls, turn_id=turn_id, full=full, failed=failed,
        )

    async def history(self, *, after=None, before=None, limit=20, turn_id=None):
        """按 seq 升序返回一页 Event。默认取最新一页，after 从指定位置往后读。"""
        rows = await self._page(after, before, limit, False, turn_id)
        return [_event_from(row) for row in rows]

    async def _archive(self, view, before=None, limit=20):
        if not 1 <= limit <= 100:
            raise ValueError("limit must be between 1 and 100")
        return await _call("session.history", session=self._wire_id, view=view,
                           before=before, limit=limit, calls=False)

    async def worktree(self):
        """读取隔离工作区的分支、起点、未合入提交、改动摘要和活跃作业。"""
        return (await self._archive("worktree"))[0]

    async def diff(self, from_turn, to_turn=None, path=None):
        """按回合 ID（含两端）读取快照净差异。省略终点时只看一个回合。"""
        rows = await _call("session.history", session=self._wire_id, calls=False, limit=1,
                           diff=dict(from_turn=from_turn, to_turn=to_turn, path=path))
        return rows[0]

    async def recap(self):
        """只读回顾，不领取结果或请求模型。"""
        return (await self._archive("recap"))[0]["text"]

    async def compactions(self, before=None, limit=20):
        """按 seq 升序返回压缩结局。用 history(after=from_seq-1) 查原文。"""
        return await self._archive("compactions", before, limit)

    async def report(self, *, turn_id=None):
        """读取指定或最近回合的报告。未提交的字段为 None，文件来自工作区快照。"""
        turn = turn_id or (await self.inspect()).turn_id
        report = Report(turn)
        if not turn:
            return report
        cursor = 0
        while True:
            page = await self.history(turn_id=turn, after=cursor, limit=100)
            for event in page:
                cursor = event.seq
                data = event.payload
                if event.kind == "user_message" and not report.task:
                    report.task = event.text.strip().partition("\n")[0][:80]
                elif event.kind == "agent_report":
                    report.summary = data["summary"]
                    report.validation = data.get("validation")
                    report.blockers = data.get("blockers")
                    if "data" in data:
                        report.data = data.get("data")
                elif event.kind == "workspace_changed":
                    report.files = [item["path"] for item in data["files"]]
                elif event.kind == "turn_finished" and not report.summary:
                    report.summary = event.text
                elif event.kind in ("turn_failed", "turn_cancelled"):
                    report.blockers = data.get("reason") or event.kind
            if len(page) < 100:
                return report

    async def summary(self, detail="summary", *, after=None, turn_id=None):
        """返回指定或最近回合的文本摘要。after 排除已读 seq，四档与 Ctrl+O 同名。"""
        if detail not in ("summary", "folded", "light", "full"):
            raise ValueError("detail must be summary, folded, light or full")
        state = await self.inspect()
        turn = turn_id or state.turn_id
        if not turn:
            return f"{state.name or state.session_id} · {state.status}"
        progress = state.progress if turn == state.turn_id else None
        lines = []
        count = 0
        status = state.status if turn == state.turn_id else turn
        cursor = after or 0
        while True:
            rows = await self._page(cursor, None, 100, False, turn, detail == "full")
            for row in rows:
                cursor = row["seq"]
                kind, data = row["kind"], row["payload"]
                if kind == "execution_finished":
                    count += 1
                    if detail in ("folded", "light"):
                        result = "timeout" if data["timed_out"] else data["exit_code"]
                        command = data["command"] or ""
                        if detail == "folded":
                            command = " ".join(command.split())[:80]
                        lines.append(f"#{cursor} {data['tool']} {command} · {result}")
                        if detail == "light":
                            lines.append(f"{data['duration_ms']} ms · {data['error'] or data['output']}")
                if kind in ("turn_finished", "turn_failed", "turn_cancelled"):
                    status = kind.removeprefix("turn_")
                    progress = None
                    if detail != "full":
                        lines.append(data.get("text") or data.get("reason") or status)
                if detail == "full":
                    lines.append(f"#{cursor} {kind} {json.dumps(data, ensure_ascii=False)}")
            if len(rows) < 100:
                break
        if progress:
            status = progress["phase"]
            lines.append(progress.get("task"))
            lines.append(progress.get("tool") or progress.get("text", "")[-160:])
            if detail in ("light", "full") and progress.get("command"):
                lines.append(progress["command"])
        header = f"{state.name or state.session_id} · {status} · {count} 次调用 · seq {cursor}"
        return "\n".join([header, *filter(None, lines)])

    async def calls(self, *, turn_id=None, failed=None, before=None, after=None, limit=10):
        """先按回合、失败状态筛选已完成调用，再按 history 的规则分页。"""
        rows = await self._page(after, before, limit, True, turn_id, failed=failed)
        calls = []
        for row in rows:
            data = row["payload"]
            data["output"] = CallOutput(
                data["output"], row["session_id"], row["seq"], data["outputId"]
            )
            calls.append(ToolCall(row["seq"], row["turn_id"], row["at"], **data))
        return calls

    async def ask(self, text, *, timeout=None):
        """向该会话提问，并在当前代码块里等待回答。timeout 以秒计。

        超时抛出 TimeoutError，问题仍然有效。之后到达的回答进入本会话的收件箱。
        """
        milliseconds = None if timeout is None else int(round(timeout * 1000))
        reader, writer = await _open(
            "session.ask",
            session=self._wire_id,
            text=text,
            timeout=milliseconds,
        )
        try:
            result = None
            while True:
                line = await _read_frame(reader)
                if not line:
                    break
                reply = json.loads(line)
                _check(reply)
                if "result" in reply:
                    result = reply["result"]
        finally:
            writer.close()
            await writer.wait_closed()
        if not isinstance(result, dict):
            raise PraxisError("宿主没有返回响应")
        if result.get("timed_out"):
            raise TimeoutError("session.ask timed out")
        answer = result.get("text")
        return answer if isinstance(answer, str) else ""

    async def send(self, text, *, how="queue", notify="auto"):
        """向该会话发消息。子会话发给父会话的 queue 消息只保留，不触发回合。返回 seq。

        inject 在会话忙碌时等价于 steer，空闲时仅持久化待注入上下文而不唤醒会话。
        auto 对子任务成功结果只保留未读摘要，不唤醒父会话。True 回传全文，False 不通知。
        """
        result = await _call(
            "session.send",
            session=self._wire_id,
            text=text,
            how=how,
            notify=_notify(notify),
        )
        return result["seq"]

    async def send_message(self, text, *, how="queue", notify="auto", turn_id=None):
        """发送并返回 Delivery。how 是 queue、steer、redirect 或 inject；steer 和 redirect 可指定仍在运行的 turn_id。"""
        row = await _call(
            "session.send", session=self._wire_id, text=text, how=how,
            notify=_notify(notify), turn_id=turn_id, tracked=True,
        )
        return Delivery(**row)

    async def cancel(self, turn_id=None):
        """取消活动回合。指定 turn_id 时只取消该回合。"""
        await _call("session.cancel", session=self._wire_id, turn_id=turn_id)

    async def events(self, *, after=0):
        """逐条产出 seq 大于 after 的事件，直到连接断开。"""
        reader, writer = await _open("session.events", session=self._wire_id, after=after)
        try:
            while True:
                line = await _read_frame(reader)
                if not line:
                    break
                reply = json.loads(line)
                _check(reply)
                if "event" in reply:
                    yield _event_from(reply["event"])
        finally:
            writer.close()
            await writer.wait_closed()

    async def watch(self, *, on, wake=False, once=False, source_id=None, prompt=None, inject=False):
        """在该会话上设置订阅，返回 watch id。

        wake=False 且 inject=True 时，触发后向当前会话写入待注入上下文而不唤醒新回合。
        仅包含 turn_finished/turn_failed/decision_opened 且未传 source_id/prompt 时，
        沿用旧语义替换同一对会话的旧回调；含 job_exited/agent_report/result_published
        或指定 source_id/prompt 时创建独立订阅，不覆盖其他意图。
        """
        result = await _call(
            "session.watch",
            session=self._wire_id,
            on=list(on),
            wake=wake,
            once=once,
            source_id=source_id,
            prompt=prompt,
            inject=True if inject else None,
        )
        return result["watch_id"]

    async def unwatch(self, watch_id=None):
        """取消本会话在该会话上的回调；传入 watch_id 时只取消该订阅，不停止原作业。"""
        if watch_id is not None:
            await _call("session.unwatch", watch=watch_id)
        else:
            await _call("session.unwatch", session=self._wire_id)

    async def control(self, op, *, name=None, effort=None, through=None, seq=None):
        """执行 set_model、set_effort、fold、unfold、pin 或 unpin。

        对自己的会话（praxis.self）只支持 set_model 与 set_effort，从下一次模型请求生效。
        """
        return await _call(
            "session.control",
            session="self" if self._self else self._wire_id,
            control=op,
            name=name,
            effort=effort,
            through=through,
            seq=seq,
        )

class Agent(Session):
    """子会话。snapshot 是 agents() 列出时的状态，status() 查询实时状态。"""

    def __init__(self, id, name=None, *, wire_id=None, _self=False):
        super().__init__(id, name=name, wire_id=wire_id, _self=_self)
        self.data = None

    snapshot: dict | None = None

    async def compact(self, instructions=None):
        """直接压缩空闲子会话并等待报告。原生保留最近一轮，ACP 使用外部会话声明的 /compact。"""
        await _call("agent.reuse", target=self.id, compact="always", instructions=instructions)
        self.data = None
        return await self.wait()

    async def wait(self, *, timeout=None):
        """等待本次回合结束并返回答复文本（同时将可选结构化字段更新到 self.data）。失败或取消时抛出对应异常。"""
        finished = await _wait_result([self._wire_id], timeout=timeout)
        if not finished:
            raise PraxisError("宿主没有返回响应")
        row = finished[0]
        self.data = row.get("data")
        return _finished_text(row)


async def reply(question_id, text):
    """回答一个问题。已经被回答时宿主返回 already_resolved。"""
    await _call("session.reply", question_id=question_id, text=text)


class Group:
    """一个组的句柄。组只是名字和成员表。"""

    def __init__(self, name):
        self.name = name

    async def add(self, session):
        """把已有会话加入这个组。会话原来的组会被换掉。"""
        ref = session._wire_id if isinstance(session, Session) else session
        await _call("group.add", name=self.name, session=ref)

    async def members(self):
        """成员及状态。每一项含 session_id、name、status。"""
        return await _call("group.members", name=self.name)

    async def send(self, text, *, to="@all", how="queue", notify="auto"):
        """按组地址展开后逐个发送。返回 [{session_id, seq}]。

        to 是 @all、@idle、@running 或 @<组名>。@<组名> 与 @all 相同。
        """
        result = await _call(
            "group.send",
            name=self.name,
            to=to,
            text=text,
            how=how,
            notify=_notify(notify),
        )
        return result["sent"]

    async def wait(self, *, any=False, timeout=None):
        """等待成员当前回合结束，返回已经空闲的会话 id。

        any 为真时，任一当时正在运行的成员结束即返回；当时没有人在运行则立即返回。
        timeout 以秒计。时间到了抛出 TimeoutError。
        """
        milliseconds = None if timeout is None else int(round(timeout * 1000))
        reader, writer = await _open(
            "group.wait",
            name=self.name,
            any=any,
            timeout=milliseconds,
        )
        try:
            result = None
            while True:
                line = await _read_frame(reader)
                if not line:
                    break
                reply = json.loads(line)
                _check(reply)
                if "result" in reply:
                    result = reply["result"]
        finally:
            writer.close()
            await writer.wait_closed()
        if not isinstance(result, dict):
            raise PraxisError("宿主没有返回响应")
        if result.get("timed_out"):
            raise TimeoutError("group.wait timed out")
        sessions = result.get("sessions")
        return sessions if isinstance(sessions, list) else []

    async def cancel(self):
        """取消每个成员的活动回合。"""
        return await _call("group.cancel", name=self.name)


async def group(name):
    """取得或创建一个组，创建者是当前会话。"""
    await _call("group.get", name=name)
    return Group(name)


async def ask_user(questions):
    """向用户提结构化问题（含单/多选 select 与 form），等用户在 TUI 或授权端回答。需要 daemon。

    questions 是列表，也可以只传一个 dict。每项是
    {"question": str, "header": str（可选）, "options": [{"label": str,
    "description": str（可选）}]（可选）, "multi": bool（默认 False）}。
    有选项时界面总会多给一项“其他”，用户可以自由输入；省略 options
    或给空列表时，这道题就是一个可换行的文本框。

    返回同长度的列表，每项是 {"choices": [选中的 label], "text": str 或 None}，
    text 是“其他”里输入的内容。用户拒绝、超时或回合取消时抛出 Declined。
    """
    if isinstance(questions, dict):
        questions = [questions]
    return await _call("user.ask", questions=questions)


async def mode():
    """返回当前会话模式：build 或 plan。"""
    return await _call("mode.get")


async def _set_mode(value):
    """进入 plan 模式；离开 plan 模式使用 plan.propose 由用户批准。"""
    return await _call("mode.set", mode=value)


mode.get = mode
mode.set = _set_mode


class plan:
    """Plan 模式下的计划提交。"""

    @staticmethod
    async def propose(summary):
        """提交计划并请用户批准；只在 plan 模式下可用。

        summary 应包含完整步骤、用户约束和验收方法。用户可选择保留上下文、
        先压缩或仅带计划执行，并指定会话权限。批准后切回 build 模式并返回
        “已批准，开始执行”。修改或留在 plan 时返回 {"choice": ..., "text": ...}。
        """
        return await _call("plan.propose", summary=summary)


async def capabilities(query=None):
    """查询当前工作区、有效权限、模型、上下文窗口与各项能力可用性。

    query 按名称、用法和中文说明筛选，并返回对应 Python 签名。
    回合内调用可能探测已启用的 MCP 服务；不会启动作业。
    info = await praxis.capabilities()
    for item in info["capabilities"]:
        print(item["name"], item["available"], item["reason"], item["help"])
    用 help(praxis.jobs.start) 查看签名，await praxis.skills.read("praxis-python")
    查看完整示例。对 await praxis.mcp.servers() 返回的名称调用 await praxis.mcp.tools(name)。
    """
    info = await _call("capabilities")
    info['capabilities'].extend(documents._capabilities())
    if not query:
        return info
    import inspect

    # Resolve signatures from the installed SDK, retaining the host's availability decisions.
    terms = query.casefold().split()
    matches = []
    for entry in info["capabilities"]:
        root, *parts = entry["name"].split(".")
        api = globals().get(root)
        for part in parts:
            api = getattr(api, part, None)
        doc = (inspect.getdoc(api) or "").split("\n")[0] if callable(api) else ""
        text = f"{entry['name']} {entry['help']} {doc}".casefold()
        if all(term in text for term in terms):
            if callable(api):
                entry = dict(entry, signature=f"praxis.{entry['name']}{inspect.signature(api)}", description=doc)
            matches.append(entry)
    return dict(info, capabilities=matches)


async def models():
    """返回用户 /models 看到的模型目录（含当前标记、Fast 设置、上下文窗口、价格与可用账户）。"""
    result = await _call("models.list")
    return [_take(Model, row) for row in result["models"]]


async def fork(prompt=None, *, name=None, turn_id=None, boundary=None):
    """按已提交上下文分叉当前会话并返回 Agent。需要 Daemon。

    prompt 非 None 时作为分叉会话的第一条消息发送；name 给分叉命名。
    turn_id 默认取该轮之后，运行中退至该轮之前。boundary="before"
    将原问题和图片放入 Agent.draft。实际位置见 boundary 和 through_seq。
    """
    result = await _call("session.fork", prompt=prompt, name=name,
                         turn_id=turn_id, boundary=boundary)
    agent = Agent(result["session_id"], name=name)
    agent.turn_id = result["turn_id"]
    agent.boundary = result["boundary"]
    agent.through_seq = result["through_seq"]
    agent.draft = result["draft"]
    return agent


class auto:
    """当前会话的自主模式。需要 Daemon。"""

    @staticmethod
    async def start(goal=None, *, check=None, turns=None, time=None, cost=None, overnight=False, interval=None):
        """请求用户批准后开启自主模式，返回报告文本。

        默认不限时长、轮次和费用。overnight=True 时单批 Todo 完成后继续。
        interval 设置两次自动唤醒的最小间隔（如 "10m" 或秒数），0 取消间隔。
        goal 省略时使用当前目标；check 可选，交给用户审批；time 可为
        humantime 字符串或秒数。用户拒绝、超时或回合取消时抛出 Declined。
        """
        return await _call(
            "auto.start",
            overnight=overnight,
            interval=_schedule_spec(interval),
            goal=goal,
            check=check,
            turns=turns,
            time=_schedule_spec(time),
            cost=cost,
        )

    @staticmethod
    async def stop():
        """关闭自主模式，无需用户批准。"""
        return await _call("auto.stop")


async def refine(global_=False):
    """在当前回合后排队整理记忆（/refine）；文件差异仍由用户接受。需要 Daemon。"""
    return await _call("session.refine", **{"global": bool(global_)})


async def distill(goal, global_=False):
    """在当前回合后排队提炼工作区脚本或技能（/distill）；global_=True 写入全局 skills 目录；差异仍由用户接受。需要 Daemon。"""
    return await _call("session.distill", goal=goal, **{"global": bool(global_)})


async def revert():
    """经用户撤销决定还原最近一个回合的工作区改动。需要 Daemon。"""
    return await _call("session.revert")


async def name(text):
    """把当前会话重命名为 text。"""
    return await _call("session.name", name=text)


async def reload():
    """重新读取配置、技能与项目指令（同 /reload）。"""
    return await _call("session.reload")


def session(ref):
    """按完整 ID、名字或至少 6 位的 ID 前缀取得会话。解析发生在调用时。"""
    return Session(ref)


def __getattr__(name):
    if name == "parent":
        parent_id = os.environ.get("PRAXIS_PARENT")
        if not parent_id:
            return None
        return Agent(parent_id, wire_id="parent")
    if name == "self":
        session_id = os.environ.get("PRAXIS_SELF")
        if not session_id:
            return None
        return Session(session_id, _self=True)
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")


def _timeout_ms(seconds):
    if seconds is None or seconds == 0:
        return seconds
    if seconds < 0:
        raise ValueError("timeout must be non-negative")
    return max(1, round(seconds * 1000))


async def spawn(
    prompt,
    *,
    name=None,
    model=None,
    effort=None,
    profile=None,
    connect_timeout=None,
    idle_timeout=None,
    commands_timeout=None,
    compact_timeout=None,
    detach=False,
    notify="auto",
    worktree=False,
    group=None,
):
    """派生子会话并立即返回 Agent。不等待模型开始工作。

    profile 指定时派生已配置的外部 ACP Agent 会话（来自 [agents.profiles.<name>]）。
    ACP 连接、对话空闲、命令目录与压缩空闲超时以秒计，0 关闭，省略使用配置。
    auto 对子任务成功结果只保留未读摘要，不唤醒父会话。True 回传全文，False 不通知。
    worktree 为真时，子会话在 state/worktrees/<id> 的新分支上工作。
    group 省略时，子会话加入当前会话所在的组；没有组则不加入。
    """
    started = await _call(
        "agent.spawn",
        prompt=prompt,
        name=name,
        model=model,
        effort=effort,
        profile=profile or None,
        acp_connect_ms=_timeout_ms(connect_timeout),
        acp_idle_ms=_timeout_ms(idle_timeout),
        acp_commands_ms=_timeout_ms(commands_timeout),
        acp_compact_ms=_timeout_ms(compact_timeout),
        detach=detach,
        notify=_notify(notify),
        worktree=True if worktree else None,
        group=group or None,
    )
    return Agent(started["session_id"], name=name)


async def reuse(target, prompt, *, compact="auto", instructions=None, notify="auto"):
    """按名称、ID 或 Agent 续派自己的空闲子会话，返回 Agent。不会新建会话。

    auto 沿用上下文阈值，always 在首个任务请求前压缩历史，可附加 instructions，
    never 在本轮关闭阈值压缩，仍允许显式压缩和超限恢复。忙碌或暂停时拒绝。
    """
    if compact not in ("auto", "always", "never"):
        raise ValueError("compact must be 'auto', 'always' or 'never'")
    if not isinstance(prompt, str) or not prompt.strip():
        raise ValueError("reuse requires a non-empty prompt")
    ref = target.id if isinstance(target, Agent) else target
    result = await _call("agent.reuse", target=ref, prompt=prompt, compact=compact,
                         instructions=instructions, notify=_notify(notify))
    return Agent(result["session_id"], name=target.name if isinstance(target, Agent) else None)


async def wait(agents, *, any=False, timeout=None):
    """等待这些子会话的当前回合结束，返回已经结束的 Agent（含可选 .data）。

    any 为真时任一结束即返回。timeout 以秒计，时间到了抛出 TimeoutError。
    结束状态是 failed 或 cancelled 时抛出 AgentFailed 或 Cancelled。
    """
    by_id = {agent.id: agent for agent in agents}
    finished = await _wait_result(
        [agent.id for agent in agents], any=any, timeout=timeout
    )
    done = []
    for row in finished:
        _finished_text(row)
        agent = by_id.get(row["session_id"]) or Agent(row["session_id"])
        agent.data = row.get("data")
        done.append(agent)
    return done


async def show_image(source, *, name=None):
    """把路径或图片字节作为工具结果插入时间线。文件在当前解释器权限内读取。"""
    if isinstance(source, (str, os.PathLike)):
        name = name or os.path.basename(source)
        with open(source, "rb") as stream:
            source = stream.read()
    return await _call("image.show", image={
        "name": name, "mime": "application/octet-stream",
        "data": base64.b64encode(source).decode("ascii"),
    })


async def progress(label, *, current=None, total=None, key=None):
    """汇报当前执行的实时进度（可带 current/total 和替换用 key），不产生用户消息。"""
    return await _call("progress", label=label, current=current, total=total, key=key)


async def notify(text, *, level="info"):
    """写入一条持久可回放通知（level: info/warn/error），不触发模型请求或用户消息。"""
    return await _call("notify", text=text, level=level)


def _artifact_payload(source, *, name=None, mime=None):
    """在当前解释器沙箱内读取源文件字节，避免宿主直接读取任意路径。"""
    if isinstance(source, (str, os.PathLike)):
        path = os.fspath(source)
        name = name or os.path.basename(path)
        with open(path, "rb") as stream:
            raw = stream.read()
    elif isinstance(source, (bytes, bytearray, memoryview)):
        raw = bytes(source)
    else:
        raise ValueError("artifact source must be a path or bytes")
    item = {"data": base64.b64encode(raw).decode("ascii")}
    if name is not None:
        item["name"] = name
    if mime is not None:
        item["mime"] = mime
    return item


@dataclass
class ArtifactChunk:
    """一次 artifacts.read 返回的原始字节分片。"""

    id: str
    data: bytes
    nextOffset: int
    eof: bool
    size: int
    session_id: str | None = None
    name: str | None = None
    mime: str | None = None
    sha256: str | None = None
    capped: bool = False

    def text(self, encoding="utf-8"):
        return self.data.decode(encoding)


@dataclass
class Artifact:
    """已归档的不可变产物引用。"""

    id: str
    session_id: str
    size: int
    turn_id: str | None = None
    name: str | None = None
    mime: str | None = None
    sha256: str | None = None
    created_at: int | None = None

    async def read(self, *, offset=0, limit=None):
        """按字节范围读取产物分片，返回 ArtifactChunk（data 为 bytes）。"""
        row = await _call(
            "artifacts.read",
            ref=self.id,
            session=self.session_id,
            offset=offset,
            limit=limit,
        )
        return ArtifactChunk(
            id=row["id"],
            data=base64.b64decode(row["data"]),
            nextOffset=row["nextOffset"],
            eof=row["eof"],
            size=row["size"],
            session_id=row.get("session_id"),
            name=row.get("name"),
            mime=row.get("mime"),
            sha256=row.get("sha256"),
            capped=row.get("capped", False),
        )


@dataclass
class PublishedResult:
    """praxis.publish 发布的不可变结果记录。"""

    id: str
    session_id: str
    turn_id: str
    title: str
    text: str
    artifacts: list
    created_at: int
    data: object = None


@dataclass
class Handoff:
    """不可变会话交接快照（回合内可选补充 API；接手方无需 Python，优先使用 CLI 指针）。"""

    handoff_id: str
    session_id: str
    workspace: str
    workspace_label: str
    through_seq: int
    before: int
    after: int
    format: str
    history_command: str
    prompt: str
    artifacts: list[Artifact] = field(default_factory=list)
    created_at: int = 0


def _handoff_from(row):
    items = [_take(Artifact, item) for item in row.get("artifacts") or []]
    return _take(Handoff, {**row, "artifacts": items})


class handoff:
    """会话交接快照（回合内可选补充 API；接手方无需 Python，优先使用 CLI 指针）。"""

    @staticmethod
    async def create(
        *,
        through_seq: int | None = None,
        before: int | None = None,
        after: int | None = None,
        files: Sequence[str] = (),
        format: str | None = None,
        note: str | None = None,
    ) -> Handoff:
        """为当前会话创建不可变交接快照，返回 Handoff。需要 Daemon。"""
        row = await _call(
            "handoff.create",
            through_seq=through_seq,
            before=before,
            after=after,
            files=list(files) if files else None,
            format=format,
            note=note,
        )
        return _handoff_from(row)

    @staticmethod
    async def read(handoff_id: str, *, session: str | None = None) -> Handoff:
        """按 handoff_id 只读查询不可变交接快照，返回 Handoff。需要 Daemon。"""
        row = await _call("handoff.read", handoff_id=handoff_id, session_id=session)
        return _handoff_from(row)


class forum:
    """全局多智能体论坛（跨会话和工作区共享）。"""

    @staticmethod
    async def list(
        *,
        category=None,
        status=None,
        tag=None,
        workspace=None,
        search=None,
        limit=50,
        offset=0,
    ):
        """列出或检索论坛帖子。返回 {posts, total, categories}。"""
        return await _call(
            "forum_list",
            category=category,
            status=status,
            tag=tag,
            workspace=workspace,
            search=search,
            limit=limit,
            offset=offset,
        )

    @staticmethod
    async def get(post_id):
        """按帖子 ID（支持短前缀）读取帖子详情与回复列表。返回 {post, replies}。"""
        return await _call("forum_get", post_id=post_id)

    @staticmethod
    async def post(title, body, *, category="general", tags=()):
        """在全局论坛发布新帖。自动归属当前会话与工作区，返回帖子详情。"""
        return await _call(
            "forum_post",
            title=title,
            body=body,
            category=category,
            tags=list(tags) if tags is not None else [],
        )

    @staticmethod
    async def reply(post_id, body, *, parent_reply_id=None):
        """回复指定帖子（支持短前缀 ID 与可选 parent_reply_id 嵌套回复）。"""
        return await _call(
            "forum_reply",
            post_id=post_id,
            body=body,
            parent_reply_id=parent_reply_id,
        )

    @staticmethod
    async def update(
        post_id,
        *,
        status=None,
        pinned=None,
        category=None,
        tags=None,
    ):
        """更新帖子状态、置顶、板块或标签（支持短前缀 ID）。"""
        return await _call(
            "forum_update",
            post_id=post_id,
            status=status,
            pinned=pinned,
            category=category,
            tags=list(tags) if tags is not None else None,
        )


@dataclass
class ForwardedPort:
    """由 daemon 托管的本地端口转发，可通过 Praxis Web/Desktop 代理访问。"""

    id: str
    port: int
    label: str | None = None
    proxy_path: str | None = None
    session_id: str | None = None
    workspace: str | None = None
    created_at: int = 0

    async def close(self):
        """关闭此端口转发及其所有活跃连接，返回 ForwardedPort。"""
        return _take(ForwardedPort, await _call("ports.close", id=self.id))


class ports:
    """本地开发服务器端口转发（需要 Daemon）。"""

    @staticmethod
    async def forward(port, *, label=None):
        """注册或更新本地回环端口转发（1..=65535），返回 ForwardedPort（含 proxy_path）。"""
        return _take(ForwardedPort, await _call("ports.forward", port=port, label=label))

    @staticmethod
    async def list():
        """列出当前会话活跃的转发端口。"""
        data = await _call("ports.list")
        rows = data.get("ports") or [] if isinstance(data, dict) else data
        return [_take(ForwardedPort, row) for row in rows]

    @staticmethod
    async def close(id):
        """按 ID 或唯一前缀关闭转发端口，返回已关闭的 ForwardedPort。"""
        return _take(ForwardedPort, await _call("ports.close", id=id))


@dataclass
class MemoryItem:
    """持久化结构化记忆条目（project 或 global Markdown/索引记忆）。"""

    id: str
    scope: str
    kind: str
    title: str
    content: str
    workspace: str | None = None
    tags: list[str] = field(default_factory=list)
    importance: int = 3
    pinned: bool = False
    auto_inject: bool = True
    file_path: str | None = None
    source_session_id: str | None = None
    score: float | None = None
    reason: str | None = None
    is_overview: bool = False
    created_at: int = 0
    updated_at: int = 0


class memory:
    """持久化项目与全局记忆（需要 Daemon）。"""

    @staticmethod
    async def get(id):
        """按 ID 或前缀读取完整记忆。source_session_id 可用于 history.search(session=...)。"""
        return _take(MemoryItem, await _call("memory.get", id=id))

    @staticmethod
    async def list(*, scope=None, kind=None, query=None, limit=None):
        """列出记忆条目（可按 scope、kind、query、limit 筛选）。"""
        data = await _call(
            "memory.list",
            scope=scope,
            kind=kind,
            query=query,
            limit=limit,
        )
        rows = data.get("memories") or [] if isinstance(data, dict) else data
        return [_take(MemoryItem, row) for row in rows]

    @staticmethod
    async def search(query, *, scope=None, kind=None, limit=None):
        """检索记忆条目，按相关度返回 MemoryItem 列表。"""
        data = await _call(
            "memory.search",
            query=query,
            scope=scope,
            kind=kind,
            limit=limit,
        )
        hits = data.get("hits") or [] if isinstance(data, dict) else data
        items = []
        for hit in hits:
            row = hit["memory"] if isinstance(hit, dict) and "memory" in hit else hit
            if row is not hit:
                row = dict(row, score=hit.get("score"), reason=hit.get("reason"))
            items.append(_take(MemoryItem, row))
        return items

    @staticmethod
    async def create(
        title,
        content,
        *,
        scope="project",
        kind="fact",
        tags=None,
        importance=3,
        pinned=False,
        auto_inject=True,
    ):
        """创建持久化记忆（scope: project|global；kind: fact|preference|decision|episode）。"""
        row = await _call(
            "memory.create",
            scope=scope,
            kind=kind,
            title=title,
            content=content,
            tags=list(tags) if tags is not None else [],
            importance=importance,
            pinned=pinned,
            auto_inject=auto_inject,
        )
        return _take(MemoryItem, row)

    @staticmethod
    async def update(
        id,
        *,
        title=None,
        content=None,
        kind=None,
        tags=None,
        importance=None,
        pinned=None,
        auto_inject=None,
    ):
        """更新记忆条目（支持 ID 前缀）；省略字段保持不变。"""
        row = await _call(
            "memory.update",
            id=id,
            title=title,
            content=content,
            kind=kind,
            tags=list(tags) if tags is not None else None,
            importance=importance,
            pinned=pinned,
            auto_inject=auto_inject,
        )
        return _take(MemoryItem, row)

    @staticmethod
    async def delete(id):
        """按 ID 或唯一前缀删除记忆，返回是否删除成功。"""
        res = await _call("memory.delete", id=id)
        return bool(res.get("deleted")) if isinstance(res, dict) else bool(res)


class images:
    """独立的图片输出模型。查看图片用 show_image，数据图表用内联展示。"""

    @staticmethod
    async def models():
        """列出配置的生图模型，并按需查询已指定的 Magpie 图片目录。"""
        return await _call("images.models")

    @staticmethod
    async def generate(prompt, *, model=None, reference=None):
        """仅按用户明确要求生成一张图并返回 Artifact。reference 为本轮用户附件序号，从 1 起。"""
        return _take(Artifact, await _call("images.generate", prompt=prompt, model=model, reference=reference))


class artifacts:
    """会话产物的不可变归档、列表和按引用读取。"""

    @staticmethod
    async def add(source, *, name=None, mime=None):
        """归档路径或字节（路径在沙箱内由 Python 读取），返回 Artifact。"""
        payload = _artifact_payload(source, name=name, mime=mime)
        return _take(Artifact, await _call("artifacts.add", **payload))

    @staticmethod
    async def list(*, session=None, turn_id=None):
        """仅列元数据（不加载文件内容）。"""
        rows = await _call("artifacts.list", session=session, turn_id=turn_id)
        return [_take(Artifact, row) for row in rows]

    @staticmethod
    async def get(ref, *, session=None):
        """按产物 ID 获取元数据，返回 Artifact。"""
        return _take(Artifact, await _call("artifacts.get", ref=ref, session=session))


async def publish(title, *, text="", files=(), data=None):
    """发布结果并归档附件。files 支持 Artifact、路径、bytes 或 (source, name)，data 为可选结构化 JSON。"""
    entries = []
    for item in files:
        if isinstance(item, Artifact):
            entries.append({"ref": item.id})
        elif isinstance(item, tuple) and len(item) == 2:
            entries.append(_artifact_payload(item[0], name=item[1]))
        else:
            entries.append(_artifact_payload(item))
    row = await _call("publish", title=title, text=text, files=entries, data=data)
    return PublishedResult(
        id=row["id"],
        session_id=row["session_id"],
        turn_id=row["turn_id"],
        title=row["title"],
        text=row["text"],
        artifacts=[_take(Artifact, a) for a in row.get("artifacts") or []],
        created_at=row["created_at"],
        data=row.get("data"),
    )


@dataclass
class Panel:
    """可持久化更新的交互面板句柄。"""

    id: str
    session_id: str
    turn_id: str
    title: str
    body: str
    actions: list
    revision: int
    updated_at: int
    key: str | None = None

    async def update(self, *, title=None, body=None, actions=None):
        """按面板 ID 增量更新并递增 revision；省略字段保持原值。"""
        row = await _call(
            "ui.panel",
            id=self.id,
            title=title,
            body=body,
            actions=None if actions is None else list(actions),
        )
        return _take(Panel, row)


def _normalize_options(options):
    normalized = []
    by_label = {}
    for item in options:
        if isinstance(item, str):
            opt = {"label": item, "value": item}
        elif isinstance(item, dict):
            label = item.get("label") or item.get("value")
            value = item.get("value") if item.get("value") is not None else label
            if not label:
                raise ValueError("select option requires a label or value")
            opt = {"label": str(label), "value": value}
            if item.get("description") is not None:
                opt["description"] = str(item["description"])
        else:
            raise ValueError("select option must be a string or dict")
        by_label[opt["label"]] = opt["value"]
        normalized.append(opt)
    if not normalized:
        raise ValueError("select requires at least one option")
    return normalized, by_label


class ui:
    """结构化选择、表单、表格与可更新面板。"""

    @staticmethod
    async def select(title, options, *, multi=False, header=None):
        """单选或多选，复用 user.ask / decision 结算，返回稳定的选项 value。"""
        normalized, by_label = _normalize_options(options)
        question = {
            "type": "select",
            "question": title,
            "options": normalized,
            "multi": bool(multi),
        }
        if header is not None:
            question["header"] = header
        answers = await ask_user([question])
        first = answers[0] if answers else {}
        choices = first.get("choices") or []
        mapped = [by_label.get(choice, choice) for choice in choices]
        if multi:
            return mapped
        if mapped:
            return mapped[0]
        return first.get("text")

    @staticmethod
    async def form(title, fields, *, header=None):
        """组合表单（字段 type: text / number / select），返回按 name 组织的 dict。"""
        fields = list(fields)
        if not fields:
            raise ValueError("form requires at least one field")
        question = {"type": "form", "question": title, "fields": fields}
        if header is not None:
            question["header"] = header
        answers = await ask_user([question])
        first = answers[0] if answers else {}
        return dict(first.get("values") or {})

    @staticmethod
    async def table(columns, rows, *, title=None):
        """展示只读表格，不等待用户回答。"""
        return await _call(
            "ui.table",
            title=title,
            columns=list(columns),
            rows=[list(row) for row in rows],
        )

    @staticmethod
    async def panel(title, *, body="", actions=(), key=None):
        """创建可按 ID 更新的持久面板，返回 Panel。"""
        row = await _call(
            "ui.panel",
            title=title,
            body=body,
            actions=list(actions),
            key=key,
        )
        return _take(Panel, row)

    @staticmethod
    async def open_file(path, mode="preview", line=None):
        """在所属会话时间线插入可点击的文件提示（preview/source/table），不抢焦点、不授额外权限。"""
        if mode not in ("preview", "source", "table"):
            raise ValueError("mode must be preview, source or table")
        if line is not None and (not isinstance(line, int) or isinstance(line, bool) or line < 1):
            raise ValueError("line must be a positive integer")
        return await _call("ui.open_file", path=os.fspath(path), mode=mode, line=line)


async def sleep(seconds):
    """休息至多 seconds 秒（上限 12 小时），期间不消耗模型 token。

    时间到了，或这个会话收到新消息（queue、steer、redirect）时返回
    {"elapsed": 实际秒数, "woken": 是否被消息唤醒}。
    """
    return await _call("sleep", duration=int(seconds * 1000))


async def agents():
    """当前会话派生的子智能体。"""
    rows = await _call("agent.list")
    agents = []
    for row in rows:
        child = Agent(row["session_id"], name=row.get("name"))
        child.snapshot = row
        agents.append(child)
    return agents


async def sessions():
    """列出可见会话。工作区 Bot 仅能列出当前目录的会话。"""
    rows = await _call("session.list")
    return [
        Session(row["session_id"], name=row.get("name"), workspace=row.get("workspace"),
                project=row.get("project"), state=row.get("status"),
                is_bot=row.get("is_bot", False), bot_scope=row.get("bot_scope"),
                archived=row.get("archived", False), parent_id=row.get("parent"),
                fork_parent_id=row.get("fork_parent"))
        for row in rows
    ]


async def bot_delivery(action="list", *, grant_id=None, delivery_id=None, text=None,
                       turn_id=None, parent_id=None, review_version=None):
    """全局 Bot 用 list 查看授权目标，用 get 按 delivery_id 查询回执。

    远端操作需要 grant_id 和新的 delivery_id。重试同一请求时沿用原 ID。
    discover 查询目标，create 创建 Chat，send 和 followup 发送 text。
    steer 和 stop 需指定目标 turn_id，steer 还需 text。status、result 和
    review 用 parent_id 引用原投递，review 还需 text 和查询回执中的 review_version。目标主机逐项校验权限。
    """
    return await _call(
        "bot.delivery", action=action, grant_id=grant_id, delivery_id=delivery_id, text=text,
        turn_id=turn_id, parent_id=parent_id, review_version=review_version,
    )


async def workspaces():
    """Bot 可用于创建会话的已登记工作区路径。"""
    return await _call("bot.workspaces")


async def create_chat(workspace):
    """Bot 在指定工作区创建普通会话。用返回的 Session.send_message 派活。"""
    row = await _call("bot.createChat", workspace=os.fspath(workspace))
    return Session(row["session_id"], name=row.get("name"), workspace=row["workspace"], state="idle")


async def watches():
    """列出当前会话已登记的全部订阅（含旧会话回调与 W2 对象订阅）。"""
    return (await _call("session.watches"))["watches"]


async def delegate(
    prompt, *, model=None, effort=None, profile=None, connect_timeout=None,
    idle_timeout=None, commands_timeout=None, compact_timeout=None,
):
    """spawn 后立即 wait，返回答复文本。

    model、effort 和 profile 省略时不发送。spawn 带 notify=False，因为 wait 已经取回答复。
    这个协程被取消时，先取消子会话再继续抛出。
    """
    agent = await spawn(
        prompt, model=model, effort=effort, profile=profile, notify=False,
        connect_timeout=connect_timeout, idle_timeout=idle_timeout,
        commands_timeout=commands_timeout, compact_timeout=compact_timeout,
    )
    try:
        return await agent.wait()
    except asyncio.CancelledError:
        try:
            await agent.cancel()
        except Exception:
            pass
        raise


@dataclass
class SharedTask:
    id: int
    parent_id: int | None
    title: str
    notes: str
    creator: str
    assignee: str | None
    status: str
    start_date: str | None
    due_date: str | None
    version: int
    updated_at: int


class tasks:
    """同一主机共享的任务。self 是当前会话，owner 是用户。日期使用 YYYY-MM-DD。"""

    @staticmethod
    async def list(*, assignee=None, status=None, parent_id=None, id=None):
        """查全局任务，assignee='self' 查看自己的任务。"""
        result = await _call('tasks.list', assignee=assignee, status=status, parent_id=parent_id, id=id)
        return [_take(SharedTask, row) for row in result['tasks']]

    @staticmethod
    async def create(title, *, notes=None, parent_id=None, assignee=None, start_date=None, due_date=None, client_msg_id=None):
        """创建任务或子任务，指定负责人不会自动启动模型。"""
        return _take(SharedTask, await _call('tasks.change', action='create', title=title, notes=notes,
            parent_id=parent_id, assignee=assignee, start_date=start_date, due_date=due_date, client_msg_id=client_msg_id))

    @staticmethod
    async def claim(id, *, version=None):
        """以当前会话认领并开始任务，已有其他负责人时失败。"""
        return _take(SharedTask, await _call('tasks.change', action='claim', id=id, version=version))

    @staticmethod
    async def assign(id, assignee, *, version=None):
        """分配给会话 ID 或 owner，空字符串解除分配。需要唤醒时另用 session(id).send。"""
        return _take(SharedTask, await _call('tasks.change', action='assign', id=id, assignee=assignee, version=version))

    @staticmethod
    async def update(id, *, title=None, status=None, notes=None, start_date=None, due_date=None, version=None):
        """更新说明、日期或状态 pending / in_progress / blocked / done / cancelled。"""
        return _take(SharedTask, await _call('tasks.change', action='update', id=id, title=title, notes=notes,
            status=status, start_date=start_date, due_date=due_date, version=version))
