"""Praxis 宿主库。Python 解释器启动时已经导入，并放进全局名字 praxis。

全部函数都是 async，每次调用读取 PRAXIS_HOST 和 PRAXIS_CALL_TOKEN，经 Unix socket
连接宿主。不要在导入时缓存这两个变量。句柄只保存 id，可以留给后面的代码块；
调用本身必须发生在同一次执行里。

spawn、wait、agents 和当前会话的 Agent 还不在这个库里，它们要等 Daemon 的
Agents 改动。delegate 目前直接包装宿主的同步 delegate 请求。
"""

import asyncio
import json
import os
import time
from dataclasses import dataclass, fields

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


# invalid 对应内置 ValueError，不继承 PraxisError。见 python.md。
_CODES = {
    "not_found": NotFound,
    "denied": Denied,
    "busy": Busy,
    "limit": LimitExceeded,
    "failed": AgentFailed,
    "cancelled": Cancelled,
    "mcp": McpError,
}


def _take(cls, data):
    names = {item.name for item in fields(cls)}
    return cls(**{key: value for key, value in data.items() if key in names})


async def _call(op, **fields):
    host = os.environ.get("PRAXIS_HOST")
    token = os.environ.get("PRAXIS_CALL_TOKEN")
    if not host or not token:
        raise PraxisError(_OUTSIDE)
    payload = {"op": op}
    for key, value in fields.items():
        if value is not None:
            payload[key] = value
    reader, writer = await asyncio.open_unix_connection(host)
    writer.write(json.dumps([token, payload], ensure_ascii=False).encode())
    await writer.drain()
    writer.write_eof()
    raw = await reader.read()
    writer.close()
    await writer.wait_closed()
    if not raw.strip():
        raise PraxisError("宿主没有返回响应")
    reply = json.loads(raw)
    error = reply.get("error")
    if error is not None:
        code = error.get("code") if isinstance(error, dict) else None
        message = error.get("message") if isinstance(error, dict) else str(error)
        if code == "invalid":
            raise ValueError(message)
        raise _CODES.get(code, PraxisError)(message)
    return reply["result"]


@dataclass
class Event:
    """一条已提交的会话事件。"""

    seq: int
    kind: str
    text: str


@dataclass
class Page:
    """output.lines 的一页。nextOffset 是下一页的字节位置。"""

    lines: list
    nextOffset: int
    eof: bool


@dataclass
class Chunk:
    """一次 process.read。exitCode 在进程退出前是 None。"""

    text: str
    nextOffset: int
    eof: bool
    exitCode: int | None
    running: bool


@dataclass
class Skill:
    name: str
    description: str
    scope: str
    path: str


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


class history:
    """已提交的会话事件。"""

    @staticmethod
    async def read(*, after=0, limit=None):
        """读取 seq 大于 after 的事件。limit 省略表示不限制条数。"""
        rows = await _call("history.read", after=after, limit=limit)
        return [_take(Event, row) for row in rows]


class output:
    """按 outputId 读取程序输出。"""

    @staticmethod
    async def lines(id, *, offset=0, contains=None, limit=None):
        """从字节 offset 起读取匹配行。"""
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


class mcp:
    """已启用的 MCP 服务。"""

    @staticmethod
    async def servers():
        """返回服务名称列表。"""
        return await _call("mcp.servers")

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


class context:
    """当前会话的工作视图。"""

    @staticmethod
    async def usage():
        """返回 Usage。meter 是宿主给出的一行摘要，seq 是当前历史序号。"""
        return _take(Usage, await _call("session.context"))

    @staticmethod
    async def fold(through=None):
        """折叠到 through，省略则折叠到当前序号。返回实际折叠到的 seq。"""
        return (await _call("session.fold", through=through))["through"]

    @staticmethod
    async def unfold():
        """展开工作视图。"""
        await _call("session.unfold")

    @staticmethod
    async def pin(seq):
        """固定一条 user_message。seq 不是用户消息时宿主返回 invalid。"""
        await _call("session.pin", seq=seq)

    @staticmethod
    async def unpin(seq):
        """解除固定。"""
        await _call("session.unpin", seq=seq)


async def delegate(prompt, *, model=None, effort=None):
    """在独立上下文的子会话里运行 prompt，返回答复文本。

    这是宿主同步 delegate 请求的包装。model 和 effort 省略时不发送，由父会话决定。
    """
    result = await _call("delegate", prompt=prompt, model=model, effort=effort)
    return result["answer"]
