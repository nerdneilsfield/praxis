"""Fake-host checks for the embedded praxis library."""

import asyncio
import json
import os
import tempfile
import unittest
from pathlib import Path

sys_path = Path(__file__).resolve().parents[2] / "src" / "python"
import sys

sys.path.insert(0, str(sys_path))
import praxis


class FakeHost:
    def __init__(self, reply):
        self.reply = reply
        self.requests = []
        self._dir = tempfile.TemporaryDirectory()
        self.path = str(Path(self._dir.name) / "host")

    async def __aenter__(self):
        self.server = await asyncio.start_unix_server(self._handle, self.path)
        os.environ["PRAXIS_HOST"] = self.path
        os.environ["PRAXIS_CALL_TOKEN"] = "token"
        return self

    async def __aexit__(self, *_args):
        self.server.close()
        await self.server.wait_closed()
        os.environ.pop("PRAXIS_HOST", None)
        os.environ.pop("PRAXIS_CALL_TOKEN", None)
        self._dir.cleanup()

    async def _handle(self, reader, writer):
        raw = await reader.read()
        self.requests.append(json.loads(raw))
        reply = self.reply(self.requests[-1]) if callable(self.reply) else self.reply
        if reply is not None:
            writer.write(json.dumps(reply).encode())
            await writer.drain()
        writer.close()
        await writer.wait_closed()


class PraxisTests(unittest.IsolatedAsyncioTestCase):
    async def test_history_read_request_omits_empty_limit(self):
        async with FakeHost({"result": [{"seq": 1, "kind": "user_message", "text": "hi"}]}) as host:
            events = await praxis.history.read(after=4)
        self.assertEqual(events[0].kind, "user_message")
        self.assertEqual(host.requests[0][0], "token")
        self.assertEqual(host.requests[0][1], {"op": "history.read", "after": 4})

    async def test_history_read_sends_limit(self):
        async with FakeHost({"result": []}) as host:
            await praxis.history.read(limit=2)
        self.assertEqual(host.requests[0][1]["limit"], 2)

    async def test_error_codes(self):
        cases = {
            "not_found": praxis.NotFound,
            "denied": praxis.Denied,
            "busy": praxis.Busy,
            "limit": praxis.LimitExceeded,
            "failed": praxis.AgentFailed,
            "cancelled": praxis.Cancelled,
            "mcp": praxis.McpError,
            "other": praxis.PraxisError,
        }
        for code, exc in cases.items():
            body = {"error": {"code": code, "message": code}}
            with self.subTest(code=code):
                async with FakeHost(body):
                    with self.assertRaises(exc) as caught:
                        await praxis.history.read()
                    self.assertEqual(str(caught.exception), code)

    async def test_invalid_is_value_error(self):
        body = {"error": {"code": "invalid", "message": "bad seq"}}
        async with FakeHost(body):
            with self.assertRaises(ValueError) as caught:
                await praxis.history.read()
        self.assertNotIsInstance(caught.exception, praxis.PraxisError)
        self.assertEqual(str(caught.exception), "bad seq")

    async def test_missing_env_and_empty_body(self):
        os.environ.pop("PRAXIS_HOST", None)
        os.environ.pop("PRAXIS_CALL_TOKEN", None)
        with self.assertRaises(praxis.PraxisError) as caught:
            await praxis.history.read()
        self.assertEqual(str(caught.exception), "praxis 只能在执行中的程序里使用")

        async with FakeHost(None):
            with self.assertRaises(praxis.PraxisError) as caught:
                await praxis.history.read()
        self.assertEqual(str(caught.exception), "宿主没有返回响应")

    async def test_delegate_returns_answer_and_omits_null_options(self):
        async with FakeHost({"result": {"childSessionId": "c1", "answer": "done"}}) as host:
            answer = await praxis.delegate("ship it")
        self.assertEqual(answer, "done")
        self.assertEqual(host.requests[0][1], {"op": "delegate", "prompt": "ship it"})

    async def test_mcp_call_prefers_structured_content_and_maps_is_error(self):
        async with FakeHost(
            {
                "result": {
                    "content": [{"type": "text", "text": "hello"}],
                    "structuredContent": {"text": "hello"},
                    "isError": False,
                }
            }
        ) as host:
            self.assertEqual(await praxis.mcp.call("echo", "echo", text="hello"), {"text": "hello"})
        self.assertEqual(
            host.requests[0][1],
            {"op": "mcp.call", "server": "echo", "tool": "echo", "arguments": {"text": "hello"}},
        )

        async with FakeHost({"result": {"content": [{"type": "text", "text": "[1, 2]"}]}}):
            self.assertEqual(await praxis.mcp.call("echo", "echo"), [1, 2])

        async with FakeHost({"result": {"isError": True, "content": [{"type": "text", "text": "nope"}]}}):
            with self.assertRaises(praxis.McpError) as caught:
                await praxis.mcp.call("echo", "echo")
        self.assertEqual(str(caught.exception), "nope")

    async def test_process_wait_polls_until_exit(self):
        replies = [
            {"result": {"taskId": "t1", "outputId": "t1"}},
            {"result": {"text": "", "nextOffset": 0, "eof": False, "exitCode": None, "running": True}},
            {"result": {"text": "hi\n", "nextOffset": 3, "eof": True, "exitCode": 0, "running": False}},
        ]

        def reply(_request):
            return replies.pop(0)

        async with FakeHost(reply) as host:
            proc = await praxis.process.start("echo hi")
            code = await proc.wait(timeout=2)
        self.assertEqual((proc.taskId, code), ("t1", 0))
        self.assertEqual(
            [item[1]["op"] for item in host.requests],
            ["process.start", "process.read", "process.read"],
        )

    async def test_process_wait_timeout(self):
        body = {"result": {"text": "", "nextOffset": 0, "eof": False, "exitCode": None, "running": True}}
        async with FakeHost(body):
            proc = praxis.Process("t1", "t1")
            with self.assertRaises(TimeoutError):
                await proc.wait(timeout=0)

    async def test_pin_request(self):
        async with FakeHost({"result": {"seq": 3}}) as host:
            await praxis.context.pin(3)
            await praxis.context.unpin(3)
        self.assertEqual(host.requests[0][1], {"op": "session.pin", "seq": 3})
        self.assertEqual(host.requests[1][1], {"op": "session.unpin", "seq": 3})


if __name__ == "__main__":
    unittest.main()
