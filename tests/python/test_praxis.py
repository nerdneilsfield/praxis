"""Fake-host checks for the embedded praxis library."""

import asyncio
import base64
import json
import os
import socket
import tempfile
import unittest
from pathlib import Path

sys_path = Path(__file__).resolve().parents[2] / "src" / "python"
import sys

sys.path.insert(0, str(sys_path))
import praxis


class FakeHost:
    """The host end of a channel: every received descriptor is one request."""

    def __init__(self, reply):
        self.reply = reply
        self.requests = []
        self.release = asyncio.Event()
        self.tasks = []

    async def __aenter__(self):
        self.host, self.client = socket.socketpair(socket.AF_UNIX, socket.SOCK_DGRAM)
        self.host.setblocking(False)
        asyncio.get_running_loop().add_reader(self.host, self._accept)
        os.environ["PRAXIS_HOST"] = f"fd:{self.client.fileno()}"
        os.environ["PRAXIS_CALL_TOKEN"] = "token"
        return self

    def _accept(self):
        _, fds, _, _ = socket.recv_fds(self.host, 1, 1)
        for fd in fds:
            self.tasks.append(asyncio.ensure_future(self._serve(fd)))

    async def _serve(self, fd):
        reader, writer = await asyncio.open_unix_connection(sock=socket.socket(fileno=fd))
        try:
            writer.write(b"+")
            await self._handle(reader, writer)
        finally:
            writer.close()
            await writer.wait_closed()

    async def __aexit__(self, *_args):
        asyncio.get_running_loop().remove_reader(self.host)
        for task in self.tasks:
            task.cancel()
        await asyncio.gather(*self.tasks, return_exceptions=True)
        self.host.close()
        self.client.close()
        os.environ.pop("PRAXIS_HOST", None)
        os.environ.pop("PRAXIS_CALL_TOKEN", None)

    async def _handle(self, reader, writer):
        raw = await reader.read()
        self.requests.append(json.loads(raw))
        reply = self.reply(self.requests[-1]) if callable(self.reply) else self.reply
        if reply == "hold":
            await self.release.wait()
        elif isinstance(reply, list):
            for line in reply:
                writer.write(json.dumps(line).encode() + b"\n")
            await writer.drain()
        elif reply is not None:
            writer.write(json.dumps(reply).encode())
            await writer.drain()


class PraxisTests(unittest.IsolatedAsyncioTestCase):
    async def test_bot_delivery_preserves_target_turn_and_review_reference(self):
        async with FakeHost({"result": {"status": "pending"}}) as host:
            await praxis.bot_delivery("stop", grant_id="g", delivery_id="a", turn_id="turn")
            await praxis.bot_delivery("review", grant_id="g", delivery_id="b",
                                      parent_id="a", review_version=42, text="Check the diff")
        stop, review = (request[1] for request in host.requests)
        self.assertEqual((stop["op"], stop["action"], stop["turn_id"]), ("bot.delivery", "stop", "turn"))
        self.assertEqual(review["review_version"], 42)
        self.assertEqual((review["delivery_id"], review["parent_id"]), ("b", "a"))

    async def test_workflow_resumes_after_first_report(self):
        import runpy
        from unittest.mock import patch

        script = sys_path.parent / "skills/builtin/praxis-workflow/review.py"
        started = []
        waits = 0
        job = dict(id="job1", session_id="owner", turn_id="t", command="check",
                   cwd=".", state="succeeded", output_id="out", exit_code=0)

        def reply(request):
            nonlocal waits
            args = request[1]
            op = args["op"]
            sid = args.get("session")
            if op == "agent.spawn":
                started.append(args)
                return {"result": {"session_id": f"c{len(started)}"}}
            if op == "session.status":
                running = sid == "c2" and waits < 2
                return {"result": dict(session_id=sid, turn_id="t",
                                       status="running" if running else "idle")}
            if op == "group.wait":
                waits += 1
                return [{"result": {"timed_out": waits == 1}}]
            if op == "session.history":
                if not args["calls"]:
                    payload = dict(summary=sid, validation="checked" if sid == "c1" else None)
                    return {"result": [dict(seq=3, kind="agent_report", payload=payload)]}
                payload = dict(tool="bash", command="test", exit_code=0, duration_ms=3,
                               output="preview", outputId=sid, truncated=True, failed=False)
                return {"result": [dict(seq=2, session_id=sid, turn_id="t", at="", payload=payload)]}
            if op == "session.callOutput":
                return {"result": dict(lines=["actual output"], nextOffset=13, eof=True)}
            if op == "jobs.read":
                return {"result": dict(text="ok", nextOffset=2, eof=True, exitCode=0, running=False)}
            if op == "publish":
                return {"result": dict(id="published", session_id="owner", turn_id="t",
                                       title=args["title"], text=args["text"], created_at=1)}
            return {"result": job if op.startswith("jobs.") else {}}

        with tempfile.TemporaryDirectory() as folder, patch.dict(os.environ, PRAXIS_SELF="owner"):
            async with FakeHost(reply) as host:
                with self.assertRaises(TimeoutError):
                    await runpy.run_path(str(script))["review"](
                        folder, task="investigate", roles=["duplicates", "order"], goal="compare")
                self.assertTrue((Path(folder) / "report-1.json").exists())
                self.assertFalse((Path(folder) / "report-2.json").exists())
                review = runpy.run_path(str(script))["review"]
                reports, check = await review(folder, check="check")
                self.assertEqual(check["job"], "job1")
                self.assertEqual(reports[1]["calls"][0]["output"], ["actual output"])
                receipt = await review(folder, comparison="findings")
                self.assertEqual(await review(folder), receipt)
                self.assertEqual(len(started), 2)
                self.assertTrue(all(a["detach"] for a in started))
                calls = [a for _, a in host.requests]
                self.assertEqual([a["session_id"] for a in calls
                                  if a["op"] == "session.callOutput"], ["c2"])
                self.assertEqual(sum(a["op"] == "jobs.start" for a in calls), 1)
                published = [a for a in calls if a["op"] == "publish"]
                self.assertEqual(len(published), 1)
                self.assertEqual(len(published[0]["files"]), 3)

    async def test_sender_inbox(self):
        inbox = praxis.Session("target").inbox
        result = {"paused": True, "pending": []}
        async with FakeHost({"result": result}) as host:
            self.assertEqual(await inbox.list(), result)
            await inbox.edit(7, "new")
            await inbox.move(8)
            await inbox.remove(9)
        self.assertEqual([r["operation"] for _, r in host.requests], [
            {"action": "list"}, {"action": "edit", "seq": 7, "text": "new"},
            {"action": "move", "seq": 8, "before": None}, {"action": "remove", "seq": 9},
        ])

    async def test_handoff_create_and_read(self):
        payload = {
            "handoff_id": "h1",
            "session_id": "s1",
            "workspace": "/repo",
            "workspace_label": "repo",
            "through_seq": 42,
            "before": 10,
            "after": 5,
            "format": "bundle",
            "history_command": "praxis history around s1 42 --before 10 --after 5 --json",
            "prompt": "# Praxis Session Handoff (h1)\n",
            "artifacts": [
                {
                    "id": "a1",
                    "session_id": "s1",
                    "turn_id": "t1",
                    "name": "notes.md",
                    "mime": "text/markdown",
                    "size": 128,
                    "sha256": "deadbeef",
                    "created_at": 1000,
                }
            ],
            "created_at": 2000,
        }
        async with FakeHost({"result": payload}) as host:
            created = await praxis.handoff.create(
                through_seq=42,
                before=10,
                after=5,
                files=("notes.md",),
                format="bundle",
                note="continue verification",
            )
            loaded = await praxis.handoff.read("h1", session="s1")

        self.assertEqual(
            host.requests[0][1],
            {
                "op": "handoff.create",
                "through_seq": 42,
                "before": 10,
                "after": 5,
                "files": ["notes.md"],
                "format": "bundle",
                "note": "continue verification",
            },
        )
        self.assertEqual(
            host.requests[1][1],
            {"op": "handoff.read", "handoff_id": "h1", "session_id": "s1"},
        )
        for item in (created, loaded):
            self.assertIsInstance(item, praxis.Handoff)
            self.assertEqual(item.handoff_id, "h1")
            self.assertEqual(item.session_id, "s1")
            self.assertEqual(item.workspace, "/repo")
            self.assertEqual(item.workspace_label, "repo")
            self.assertEqual(item.through_seq, 42)
            self.assertEqual(item.before, 10)
            self.assertEqual(item.after, 5)
            self.assertEqual(item.format, "bundle")
            self.assertEqual(
                item.history_command,
                "praxis history around s1 42 --before 10 --after 5 --json",
            )
            self.assertEqual(item.prompt, "# Praxis Session Handoff (h1)\n")
            self.assertEqual(item.created_at, 2000)
            self.assertEqual(len(item.artifacts), 1)
            self.assertIsInstance(item.artifacts[0], praxis.Artifact)
            self.assertEqual(item.artifacts[0].id, "a1")
            self.assertEqual(item.artifacts[0].name, "notes.md")
            self.assertEqual(item.artifacts[0].size, 128)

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

    async def test_history_search_needs_no_keyword_with_filters(self):
        async with FakeHost({"result": {"items": [], "next_before": None}}) as host:
            await praxis.history.search(since="7d", workspace=".", include_bots=False)
        request = host.requests[0][1]
        self.assertEqual(request["query"], "")
        self.assertEqual(request["scope"]["workspace"], os.getcwd())
        self.assertFalse(request["scope"]["include_bots"])

    async def test_history_search_and_around_requests(self):
        hit_row = {
            "project": "/repo",
            "session_id": "s1",
            "name": "alpha",
            "turn_id": "t1",
            "seq": 7,
            "cursor": 19,
            "at": "2026-12-20T10:00:00Z",
            "kind": "answer",
            "snippet": "cache evict ok",
            "match_ranges": [[0, 5]],
            "score": 1.5,
        }
        async with FakeHost({"result": {"items": [hit_row], "next_before": None}}) as host:
            page = await praxis.history.search(
                "cache",
                session="s1",
                group="team",
                kinds=["answer"],
                exclude=["noise"],
                since="7d",
                until="1h",
                sort="relevance",
                limit=5,
            )
        self.assertEqual(page.items[0].match_ranges, [[0, 5]])
        self.assertEqual(page.items[0].score, 1.5)
        self.assertEqual(
            host.requests[0][1],
            {
                "op": "history.search",
                "query": "cache",
                "scope": {"session_id": "s1", "project": None, "group": "team"},
                "kinds": ["answer"],
                "exclude": ["noise"],
                "since": "7d",
                "until": "1h",
                "sort": "relevance",
                "limit": 5,
            },
        )

        win_payload = {
            "session_id": "s1",
            "center_seq": 7,
            "links": [{"seq": 15, "kind": "context_compact", "relation": "summarized_by"}],
            "events": [
                {"seq": 6, "turn_id": "t1", "kind": "user_message", "at": "t", "payload": {"content": "q"}},
                {"seq": 7, "turn_id": "t1", "kind": "turn_finished", "at": "t", "payload": {"text": "a"}},
            ],
            "before_truncated": True,
            "after_truncated": False,
        }
        async with FakeHost({"result": win_payload}) as host:
            win = await praxis.history.around(page.items[0], before=1, after=2)
        self.assertEqual(win.links[0].seq, 15)
        self.assertEqual((win.session_id, win.center_seq, win.before_truncated, win.after_truncated), ("s1", 7, True, False))
        self.assertEqual([(e.seq, e.kind, e.text) for e in win.events], [(6, "user_message", "q"), (7, "turn_finished", "a")])
        self.assertEqual(
            host.requests[0][1],
            {"op": "history.around", "session_id": "s1", "seq": 7, "before": 1, "after": 2},
        )

    async def test_web_fetch_request_omits_raw_unless_asked(self):
        result = {
            "url": "https://example.com/",
            "status": 200,
            "contentType": "text/html",
            "text": "# Hello",
            "outputId": "o1",
            "truncated": False,
        }
        async with FakeHost({"result": result}) as host:
            page = await praxis.web.fetch("https://example.com")
        self.assertEqual((page.url, page.status, page.text, page.outputId), (
            "https://example.com/",
            200,
            "# Hello",
            "o1",
        ))
        self.assertEqual(page.contentType, "text/html")
        self.assertFalse(page.truncated)
        self.assertEqual(
            host.requests[0][1], {"op": "web.fetch", "url": "https://example.com"}
        )
        async with FakeHost({"result": result}) as host:
            await praxis.web.fetch("https://example.com", raw=True)
        self.assertEqual(host.requests[0][1]["raw"], True)

    async def test_web_scrape(self):
        result = {
            "ok": True,
            "backend": "local",
            "url": "https://example.com/start",
            "final_url": "https://example.com/docs",
            "status": 200,
            "content_type": "text/html; charset=utf-8",
            "title": "Docs",
            "description": "Guide",
            "canonical": "https://example.com/docs",
            "language": "en",
            "markdown": "# Docs",
            "links": [{"url": "https://example.com/a", "text": "A"}],
            "output_id": "o2",
            "truncated": False,
        }
        async with FakeHost({"result": result}) as host:
            page = await praxis.web.scrape(
                "https://example.com/start",
                formats=["markdown", "links"],
                only_main_content=False,
                include_tags=["main"],
                exclude_tags=["aside"],
                max_length=1024,
                backend="local",
            )
        self.assertTrue(page.ok)
        self.assertEqual(page.backend, "local")
        self.assertEqual(page.final_url, "https://example.com/docs")
        self.assertEqual(page.title, "Docs")
        self.assertEqual(page.links, [praxis.WebLink(url="https://example.com/a", text="A")])
        self.assertIsNone(page.error)
        self.assertEqual(
            host.requests[0][1],
            {
                "op": "web.scrape",
                "url": "https://example.com/start",
                "formats": ["markdown", "links"],
                "only_main_content": False,
                "include_tags": ["main"],
                "exclude_tags": ["aside"],
                "max_length": 1024,
                "backend": "local",
            },
        )

    async def test_web_map(self):
        result = {
            "ok": True,
            "backend": "local",
            "url": "https://example.com/",
            "final_url": "https://example.com/",
            "status": 200,
            "links": [
                {
                    "url": "https://example.com/docs",
                    "title": "Docs",
                    "description": "Guide",
                    "source": "link",
                }
            ],
            "truncated": True,
        }
        async with FakeHost({"result": result}) as host:
            mapped = await praxis.web.map(
                "https://example.com/",
                search="docs",
                limit=10,
                include_paths=["/docs"],
                exclude_paths=["/docs/old"],
                backend="local",
            )
        self.assertIsInstance(mapped, praxis.MapResult)
        self.assertTrue(mapped.ok)
        self.assertEqual(mapped.backend, "local")
        self.assertEqual(mapped.final_url, "https://example.com/")
        self.assertTrue(mapped.truncated)
        self.assertIsNone(mapped.error)
        self.assertEqual(
            mapped.links,
            [
                praxis.MapEntry(
                    url="https://example.com/docs",
                    title="Docs",
                    description="Guide",
                    source="link",
                )
            ],
        )
        self.assertEqual(
            host.requests[0][1],
            {
                "op": "web.map",
                "url": "https://example.com/",
                "search": "docs",
                "limit": 10,
                "include_paths": ["/docs"],
                "exclude_paths": ["/docs/old"],
                "backend": "local",
            },
        )

    async def test_web_crawl(self):
        start_result = {
            "ok": True,
            "backend": "mcp:crw:crw_crawl",
            "url": "https://example.com/docs",
            "job_id": "job-1",
            "status": "queued",
        }
        async with FakeHost({"result": start_result}) as host:
            started = await praxis.web.crawl(
                "https://example.com/docs",
                limit=5,
                max_depth=2,
                include_paths=["/docs"],
                exclude_paths=["/docs/old"],
                backend="crw",
            )
        self.assertIsInstance(started, praxis.CrawlResult)
        self.assertTrue(started.ok)
        self.assertEqual(started.job_id, "job-1")
        self.assertEqual(started.status, "queued")
        self.assertEqual(started.pages, [])
        self.assertEqual(
            host.requests[0][1],
            {
                "op": "web.crawl",
                "url": "https://example.com/docs",
                "limit": 5,
                "max_depth": 2,
                "include_paths": ["/docs"],
                "exclude_paths": ["/docs/old"],
                "backend": "crw",
            },
        )

        poll_result = {
            "ok": True,
            "backend": "mcp:crw:crw_crawl_status",
            "job_id": "job-1",
            "status": "completed",
            "total": 1,
            "completed": 1,
            "output_id": "o3",
            "pages": [
                {
                    "ok": True,
                    "backend": "mcp:crw:crw_crawl_status",
                    "url": "https://example.com/docs/a",
                    "final_url": "https://example.com/docs/a",
                    "status": 200,
                    "content_type": "text/markdown",
                    "title": "Doc A",
                    "markdown": "# Doc A",
                    "links": [{"url": "https://example.com/docs/b", "text": "B"}],
                }
            ],
        }
        async with FakeHost({"result": poll_result}) as host:
            done = await praxis.web.crawl(job_id="job-1")
        self.assertTrue(done.ok)
        self.assertEqual(done.status, "completed")
        self.assertEqual(done.total, 1)
        self.assertEqual(done.completed, 1)
        self.assertEqual(done.output_id, "o3")
        self.assertEqual(len(done.pages), 1)
        self.assertIsInstance(done.pages[0], praxis.ScrapedPage)
        self.assertEqual(
            done.pages[0].links,
            [praxis.WebLink(url="https://example.com/docs/b", text="B")],
        )
        self.assertEqual(
            host.requests[0][1],
            {"op": "web.crawl", "job_id": "job-1"},
        )

    async def test_error_codes(self):
        cases = {
            "not_found": praxis.NotFound,
            "denied": praxis.Denied,
            "busy": praxis.Busy,
            "limit": praxis.LimitExceeded,
            "failed": praxis.AgentFailed,
            "cancelled": praxis.Cancelled,
            "mcp": praxis.McpError,
            "declined": praxis.Declined,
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

    async def test_delegate_is_spawn_then_wait_and_omits_null_options(self):
        def reply(request):
            op = request[1]["op"]
            if op == "agent.spawn":
                return {"result": {"session_id": "c1"}}
            if op == "agent.wait":
                return {
                    "result": {
                        "finished": [
                            {
                                "session_id": "c1",
                                "status": "finished",
                                "text": "done",
                                "reason": None,
                            }
                        ],
                        "timed_out": False,
                    }
                }
            raise AssertionError(op)

        async with FakeHost(reply) as host:
            answer = await praxis.delegate("ship it")
        self.assertEqual(answer, "done")
        self.assertEqual(
            host.requests[0][1],
            {"op": "agent.spawn", "prompt": "ship it", "detach": False, "notify": False},
        )
        self.assertEqual(
            host.requests[1][1],
            {"op": "agent.wait", "session_ids": ["c1"], "any": False},
        )

    async def test_spawn_and_delegate_forward_acp_profile_when_set(self):
        def reply(request):
            op = request[1]["op"]
            if op == "agent.spawn":
                return {"result": {"session_id": "c-acp"}}
            if op == "agent.wait":
                return {
                    "result": {
                        "finished": [
                            {
                                "session_id": "c-acp",
                                "status": "finished",
                                "text": "acp ok",
                                "reason": None,
                            }
                        ],
                        "timed_out": False,
                    }
                }
            raise AssertionError(op)

        async with FakeHost(reply) as host:
            child = await praxis.spawn("inspect repo", name="ext", profile="codex", connect_timeout=1.5)
            ans = await praxis.delegate("quick check", profile="codex", idle_timeout=0)
        self.assertEqual(host.requests[0][1]["acp_connect_ms"], 1500)
        self.assertEqual(host.requests[1][1]["acp_idle_ms"], 0)
        self.assertEqual(child.id, "c-acp")
        self.assertEqual(ans, "acp ok")
        self.assertEqual(host.requests[0][1]["profile"], "codex")
        self.assertEqual(host.requests[1][1]["profile"], "codex")

    async def test_wait_maps_timeout_failure_and_events(self):
        async with FakeHost({"result": {"finished": [], "timed_out": True}}) as host:
            agent = praxis.Agent("c1")
            with self.assertRaises(TimeoutError):
                await agent.wait(timeout=1.5)
        self.assertEqual(host.requests[0][1]["timeout"], 1500)

        failed = {
            "result": {
                "finished": [
                    {"session_id": "c1", "status": "failed", "text": None, "reason": "boom"}
                ],
                "timed_out": False,
            }
        }
        async with FakeHost(failed):
            with self.assertRaises(praxis.AgentFailed) as caught:
                await praxis.Agent("c1").wait()
        self.assertEqual(str(caught.exception), "boom")

        frames = [
            {"event": {"seq": 1, "kind": "turn_started", "payload": {}}},
            {
                "event": {
                    "seq": 2,
                    "kind": "turn_finished",
                    "payload": {"text": "hi" * 40000},
                }
            },
        ]
        async with FakeHost(frames):
            seen = [event async for event in praxis.Agent("c1").events(after=4)]
        self.assertEqual(
            [(event.seq, event.kind, event.text) for event in seen],
            [(1, "turn_started", "{}"), (2, "turn_finished", "hi" * 40000)],
        )

    async def test_spawn_list_and_status_keep_the_session_id(self):
        def reply(request):
            op = request[1]["op"]
            if op == "agent.spawn":
                return {"result": {"session_id": "c1"}}
            if op == "agent.list":
                return {
                    "result": [
                        {
                            "session_id": "c1",
                            "name": "scout",
                            "status": "running",
                            "turn_id": "t1",
                            "usage": {
                                "input_tokens": 1,
                                "output_tokens": 2,
                                "cost_usd": None,
                            },
                        }
                    ]
                }
            if op == "session.status":
                return {
                    "result": {
                        "session_id": "c1",
                        "name": "scout",
                        "status": "idle",
                        "turn_id": "t1",
                        "usage": {"input_tokens": 3, "output_tokens": 4, "cost_usd": 0.1},
                    }
                }
            raise AssertionError(op)

        async with FakeHost(reply) as host:
            agent = await praxis.spawn("look", name="scout")
            listed = await praxis.agents()
            status = await agent.status()
        self.assertEqual((agent.id, agent.name), ("c1", "scout"))
        self.assertEqual(listed[0].id, "c1")
        self.assertEqual(status.status, "idle")
        self.assertEqual(status.usage["input_tokens"], 3)
        self.assertEqual(host.requests[0][1]["name"], "scout")

    async def test_parent_sends_steer_to_the_owner_token(self):
        os.environ["PRAXIS_PARENT"] = "owner-id"
        try:
            self.assertEqual(praxis.parent.id, "owner-id")
            async with FakeHost({"result": {"seq": 4}}) as host:
                seq = await praxis.parent.send("hello", how="steer")
            self.assertEqual(seq, 4)
            self.assertEqual(
                host.requests[0][1],
                {
                    "op": "session.send",
                    "session": "parent",
                    "text": "hello",
                    "how": "steer",
                },
            )
        finally:
            os.environ.pop("PRAXIS_PARENT", None)
        self.assertIsNone(praxis.parent)

    async def test_cancelling_delegate_cancels_the_child(self):
        def reply(request):
            op = request[1]["op"]
            if op == "agent.spawn":
                return {"result": {"session_id": "c1"}}
            if op == "agent.wait":
                return "hold"
            if op == "session.cancel":
                return {"result": {}}
            raise AssertionError(op)

        async with FakeHost(reply) as host:
            task = asyncio.create_task(praxis.delegate("ship it"))
            try:
                for _ in range(50):
                    if any(item[1]["op"] == "agent.wait" for item in host.requests):
                        break
                    await asyncio.sleep(0.01)
                else:
                    self.fail(host.requests)
                task.cancel()
                with self.assertRaises(asyncio.CancelledError):
                    await task
                self.assertIn(
                    "session.cancel", [item[1]["op"] for item in host.requests]
                )
            finally:
                host.release.set()

    async def test_mcp_search_preserves_partial_results(self):
        result = {
            "tools": [{"server": "echo", "name": "echo", "description": "Echo text"}],
            "errors": {"offline": "connection failed"},
        }
        async with FakeHost({"result": result}) as host:
            self.assertEqual(await praxis.mcp.search("text", limit=1), result)
        self.assertEqual(
            host.requests[0][1], {"op": "mcp.search", "query": "text", "limit": 1}
        )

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

    async def test_session_send_and_list(self):
        def reply(request):
            op = request[1]["op"]
            if op == "session.send":
                return {"result": {"seq": 8}}
            if op == "session.list":
                return {"result": [{"session_id": "b1", "name": "builder", "parent": None, "status": "idle"}]}
            raise AssertionError(op)

        async with FakeHost(reply) as host:
            other = praxis.session("builder")
            seq = await other.send("ping", how="steer")
            listed = await praxis.sessions()
        self.assertEqual(seq, 8)
        self.assertEqual(listed[0].id, "b1")
        self.assertEqual(host.requests[0][1]["session"], "builder")
        self.assertEqual(host.requests[1][1]["op"], "session.list")
        self.assertIsInstance(listed[0], praxis.Session)
        self.assertIsInstance(praxis.Agent("c1"), praxis.Session)

    async def test_todo_requests_and_returns(self):
        def reply(request):
            op = request[1]["op"]
            if op == "todo.get":
                return {"result": [{"id": 1, "text": "a", "status": "pending"}]}
            if op == "todo.set":
                return {"result": [{"id": 1, "text": "a", "status": "pending"}]}
            if op == "todo.update":
                return {"result": {"id": 1, "text": "a", "status": "done", "notes": "verified"}}
            raise AssertionError(op)

        async with FakeHost(reply) as host:
            current = await praxis.todo.get()
            replaced = await praxis.todo.set(["a", {"text": "b", "status": "in_progress"}])
            updated = await praxis.todo.update(1, status="done", notes="verified")
        self.assertEqual(current[0].text, "a")
        self.assertEqual(replaced[0].id, 1)
        self.assertEqual(
            host.requests[1][1],
            {"op": "todo.set", "items": ["a", {"text": "b", "status": "in_progress"}]},
        )
        self.assertEqual(
            host.requests[2][1],
            {"op": "todo.update", "id": 1, "status": "done", "notes": "verified"},
        )
        self.assertEqual(updated.status, "done")
        self.assertEqual(updated.notes, "verified")

    async def test_pin_request(self):
        async with FakeHost({"result": {"seq": 3}}) as host:
            await praxis.context.pin(3)
            await praxis.context.unpin(3)
        self.assertEqual(host.requests[0][1], {"op": "session.pin", "seq": 3})
        self.assertEqual(host.requests[1][1], {"op": "session.unpin", "seq": 3})

    async def test_ask_user_sends_a_list(self):
        answer = [{"choices": ["A"], "text": None}]
        question = {"question": "Which?", "options": [{"label": "A"}]}
        async with FakeHost({"result": answer}) as host:
            self.assertEqual(await praxis.ask_user(question), answer)
        self.assertEqual(
            host.requests[0][1], {"op": "user.ask", "questions": [question]}
        )

    async def test_model_command_requests(self):
        row = {
            "key": "local/one",
            "id": "one",
            "provider": "local",
            "api": "openai-responses",
            "context_window": 64000,
            "reserve_output_tokens": 4096,
            "pricing": {"input": 1.0, "cached_input": 0.1, "cache_write": None, "output": 2.0},
            "usable": True,
            "accounts": ["default"],
            "fast": True,
            "current": True,
        }

        def reply(request):
            op = request[1]["op"]
            if op == "models.list":
                return {"result": {"current": "local/one", "models": [row]}}
            if op == "session.fork":
                return {"result": {
                    "session_id": "forked", "turn_id": None, "boundary": None,
                    "through_seq": 8, "draft": None,
                }}
            if op == "session.control":
                return {"result": {"report": "model local/two"}}
            if op == "session.refine":
                return {"result": "queued refine"}
            if op == "session.distill":
                return {"result": "queued distill"}
            return {"result": ""}

        os.environ["PRAXIS_SELF"] = "owner-session"
        try:
            async with FakeHost(reply) as host:
                self.assertEqual(praxis.self.id, "owner-session")
                report = await praxis.self.control("set_model", name="local/two")
                models = await praxis.models()
                forked = await praxis.fork("go", name="worker")
                await praxis.fork()
                await praxis.mode.set("plan")
                await praxis.auto.start("ship", turns=3, time=2, cost=1.5, overnight=True, interval=60)
                await praxis.auto.stop()
                await praxis.refine()
                await praxis.refine(True)
                await praxis.distill("save check")
                await praxis.distill("save global skill", global_=True)
                await praxis.revert()
                await praxis.name("renamed")
                await praxis.reload()
        finally:
            os.environ.pop("PRAXIS_SELF", None)
        self.assertIsNone(praxis.self)

        self.assertEqual(report, {"report": "model local/two"})
        self.assertEqual(
            host.requests[0][1],
            {
                "op": "session.control",
                "session": "self",
                "control": "set_model",
                "name": "local/two",
            },
        )
        self.assertEqual(host.requests[1][1], {"op": "models.list"})
        self.assertEqual(models[0].key, "local/one")
        self.assertTrue(models[0].usable)
        self.assertEqual(models[0].accounts, ["default"])
        self.assertEqual(models[0].pricing["input"], 1.0)
        self.assertTrue(models[0].current)
        self.assertTrue(models[0].fast)
        self.assertEqual(
            host.requests[2][1],
            {"op": "session.fork", "prompt": "go", "name": "worker"},
        )
        self.assertEqual(
            host.requests[3][1], {"op": "session.fork"}
        )
        self.assertIsInstance(forked, praxis.Agent)
        self.assertEqual((forked.id, forked.name, forked.through_seq), ("forked", "worker", 8))
        self.assertEqual(host.requests[4][1], {"op": "mode.set", "mode": "plan"})
        self.assertEqual(
            host.requests[5][1],
            {
                "op": "auto.start",
                "overnight": True,
                "interval": "60s",
                "goal": "ship",
                "turns": 3,
                "time": "2s",
                "cost": 1.5,
            },
        )
        self.assertEqual(host.requests[6][1], {"op": "auto.stop"})
        self.assertEqual(host.requests[7][1], {"op": "session.refine", "global": False})
        self.assertEqual(host.requests[8][1], {"op": "session.refine", "global": True})
        self.assertEqual(
            host.requests[9][1],
            {"op": "session.distill", "goal": "save check", "global": False},
        )
        self.assertEqual(
            host.requests[10][1],
            {"op": "session.distill", "goal": "save global skill", "global": True},
        )
        self.assertEqual(host.requests[11][1], {"op": "session.revert"})
        self.assertEqual(host.requests[12][1], {"op": "session.name", "name": "renamed"})
        self.assertEqual(host.requests[13][1], {"op": "session.reload"})

    async def test_schedule_add_list_remove(self):
        row = {
            "id": "sched-1",
            "session_id": "s1",
            "prompt": "ping",
            "kind": "every",
            "spec": "30m",
            "next_at": 1700000000000,
            "created_by": "s1",
            "created_at": 1699998200000,
        }

        def reply(request):
            op = request[1]["op"]
            if op == "schedule.add":
                return {"result": row}
            if op == "schedule.list":
                return {"result": [row]}
            if op == "schedule.remove":
                return {"result": {}}
            raise AssertionError(op)

        async with FakeHost(reply) as host:
            sched_id = await praxis.schedule.add("ping", every="30m")
            await praxis.schedule.add("once", at=2, session=praxis.session("worker"))
            listed = await praxis.schedule.list()
            await praxis.schedule.remove(sched_id)

        self.assertEqual(sched_id, "sched-1")
        self.assertEqual(
            host.requests[0][1],
            {"op": "schedule.add", "prompt": "ping", "every": "30m"},
        )
        self.assertEqual(
            host.requests[1][1],
            {"op": "schedule.add", "prompt": "once", "at": "2s", "session": "worker"},
        )
        self.assertEqual(host.requests[2][1], {"op": "schedule.list"})
        self.assertEqual(
            host.requests[3][1], {"op": "schedule.remove", "id": "sched-1"}
        )
        self.assertIsInstance(listed[0], praxis.Schedule)
        self.assertEqual(listed[0].id, "sched-1")
        self.assertEqual(listed[0].kind, "every")

    async def test_capabilities_and_builtin_job_example(self):
        import ast
        import inspect

        skill = (sys_path.parent / "skills/builtin/praxis-python/SKILL.md").read_text()
        example = skill.split("## Capability discovery", 1)[1].split("\n## ", 1)[0]
        start, query = [part.split("```", 1)[0] for part in example.split("```python\n")[1:]]
        self.assertEqual(str(inspect.signature(praxis.jobs.start)), "(command, *, name=None, wake=False)")
        info = {"workspace": "/work", "capabilities": [
            {"name": "jobs.start", "available": True, "reason": None, "help": "help(praxis.jobs.start)"}
        ]}
        job = dict(id="j1", session_id="s", turn_id="t", command="printf done",
                   cwd="/work", output_id="out", state="succeeded", exit_code=0)
        replies = {"capabilities": info, "jobs.start": job, "jobs.get": job,
                   "jobs.read": dict(text="done", nextOffset=4, eof=True, exitCode=0, running=False)}
        output = []
        async with FakeHost(lambda req: {"result": replies[req[1]["op"]]}) as host:
            for code in (start, query):
                scope = {"praxis": praxis, "print": lambda *args: output.extend(args)}
                if output:
                    scope["job_id"] = output[0]
                await eval(compile(code, "praxis-python", "exec", ast.PyCF_ALLOW_TOP_LEVEL_AWAIT), scope)
        self.assertEqual(output, ["j1", "succeeded", 0, "done"])
        self.assertEqual(host.requests[0][1], {"op": "capabilities"})
        self.assertEqual(host.requests[2][1]["id"], "j1")

    async def test_jobs_start_list_get_and_duplicate_error(self):
        row = {
            "id": "job-1",
            "session_id": "s1",
            "turn_id": "t1",
            "command": "echo hi",
            "cwd": "/work",
            "state": "running",
            "output_id": "out-1",
            "wake": True,
            "wake_status": "pending",
            "created_at": 1700000000000,
            "running": True,
            "name": "build",
            "pid": 1234,
        }

        def reply(request):
            op = request[1]["op"]
            if op == "jobs.start":
                return {"result": row}
            if op == "jobs.list":
                return {"result": [row]}
            if op == "jobs.get":
                return {"result": row}
            raise AssertionError(op)

        async with FakeHost(reply) as host:
            job = await praxis.jobs.start("echo hi", name="build", wake=True)
            listed = await praxis.jobs.list(session="s1", state="running")
            fetched = await praxis.jobs.get("build", session="s1")

        self.assertIsInstance(job, praxis.Job)
        self.assertEqual(
            (job.id, job.name, job.state, job.running, job.wake, job.wake_status),
            ("job-1", "build", "running", True, True, "pending"),
        )
        self.assertEqual(
            host.requests[0][1],
            {"op": "jobs.start", "command": "echo hi", "name": "build", "wake": True},
        )
        self.assertEqual(
            host.requests[1][1],
            {"op": "jobs.list", "session": "s1", "state": "running"},
        )
        self.assertEqual(
            host.requests[2][1],
            {"op": "jobs.get", "id": "build", "session": "s1"},
        )
        self.assertIsInstance(listed[0], praxis.Job)
        self.assertEqual(listed[0].id, "job-1")
        self.assertIsInstance(fetched, praxis.Job)
        self.assertEqual(fetched.output_id, "out-1")

        dup = {"error": {"code": "invalid", "message": "duplicate job name 'build': job-1, job-2"}}
        async with FakeHost(dup):
            with self.assertRaises(ValueError) as caught:
                await praxis.jobs.get("build")
        self.assertNotIsInstance(caught.exception, praxis.PraxisError)
        self.assertEqual(str(caught.exception), "duplicate job name 'build': job-1, job-2")

    async def test_job_status_read_and_stop(self):
        base = {
            "id": "job-1",
            "session_id": "s1",
            "turn_id": "t1",
            "command": "sleep 60",
            "cwd": "/work",
            "state": "running",
            "output_id": "out-1",
            "wake": True,
            "wake_status": "pending",
            "created_at": 1700000000000,
            "running": True,
            "name": "worker",
            "pid": 1234,
        }
        chunk_body = {
            "text": "tail\n",
            "nextOffset": 10,
            "eof": False,
            "exitCode": None,
            "running": True,
        }
        stopped_body = {
            **base,
            "state": "stopped",
            "running": False,
            "stopped_by": "s1",
            "wake_status": "skipped",
            "exit_code": None,
            "ended_at": 1700000001000,
        }

        def reply(request):
            op = request[1]["op"]
            if op == "jobs.get":
                return {"result": base}
            if op == "jobs.read":
                return {"result": chunk_body}
            if op == "jobs.stop":
                return {"result": stopped_body}
            raise AssertionError(op)

        job = praxis.Job(**base)
        async with FakeHost(reply) as host:
            status = await job.status()
            chunk = await job.read(offset=4, limit=128)
            tail = await job.read(limit=64, tail_bytes=32)
            stopped = await job.stop()

        self.assertIsInstance(status, praxis.Job)
        self.assertEqual((status.id, status.state, status.running), ("job-1", "running", True))
        self.assertIsInstance(chunk, praxis.Chunk)
        self.assertIsInstance(tail, praxis.Chunk)
        self.assertEqual((chunk.text, tail.nextOffset), ("tail\n", 10))
        self.assertEqual(host.requests[0][1], {"op": "jobs.get", "id": "job-1"})
        self.assertEqual(
            host.requests[1][1],
            {"op": "jobs.read", "id": "job-1", "offset": 4, "limit": 128},
        )
        self.assertEqual(
            host.requests[2][1],
            {"op": "jobs.read", "id": "job-1", "offset": 0, "limit": 64, "tail_bytes": 32},
        )
        self.assertEqual(host.requests[3][1], {"op": "jobs.stop", "id": "job-1"})
        self.assertIsInstance(stopped, praxis.Job)
        self.assertEqual(
            (stopped.state, stopped.running, stopped.stopped_by, stopped.wake_status),
            ("stopped", False, "s1", "skipped"),
        )

    async def test_job_wait_polls_until_terminal(self):
        running = {
            "id": "job-1",
            "session_id": "s1",
            "turn_id": "t1",
            "command": "echo done",
            "cwd": "/work",
            "state": "running",
            "output_id": "out-1",
            "wake": False,
            "wake_status": "none",
            "created_at": 1700000000000,
            "running": True,
        }
        finished = {
            **running,
            "state": "succeeded",
            "running": False,
            "exit_code": 0,
            "ended_at": 1700000001000,
        }
        replies = [{"result": running}, {"result": finished}]

        def reply(_request):
            return replies.pop(0)

        job = praxis.Job(**running)
        async with FakeHost(reply) as host:
            done = await job.wait(timeout=2)

        self.assertIsInstance(done, praxis.Job)
        self.assertEqual((done.id, done.state, done.running, done.exit_code), ("job-1", "succeeded", False, 0))
        self.assertEqual(
            [item[1]["op"] for item in host.requests],
            ["jobs.get", "jobs.get"],
        )

    async def test_job_wait_timeout(self):
        running = {
            "id": "job-1",
            "session_id": "s1",
            "turn_id": "t1",
            "command": "sleep 60",
            "cwd": "/work",
            "state": "running",
            "output_id": "out-1",
            "running": True,
        }
        async with FakeHost({"result": running}):
            job = praxis.Job(**running)
            with self.assertRaises(TimeoutError):
                await job.wait(timeout=0)

    async def test_progress_request_and_omits_none(self):
        async with FakeHost({"result": {}}) as host:
            await praxis.progress("处理中", current=3, total=10, key="batch")
            await praxis.progress("处理中", current=3)
        self.assertEqual(
            host.requests[0][1],
            {
                "op": "progress",
                "label": "处理中",
                "current": 3,
                "total": 10,
                "key": "batch",
            },
        )
        self.assertEqual(
            host.requests[1][1],
            {"op": "progress", "label": "处理中", "current": 3},
        )

        body = {"error": {"code": "invalid", "message": "empty label"}}
        async with FakeHost(body):
            with self.assertRaises(ValueError) as caught:
                await praxis.progress("")
        self.assertNotIsInstance(caught.exception, praxis.PraxisError)
        self.assertEqual(str(caught.exception), "empty label")

    async def test_notify_request_and_invalid_errors(self):
        async with FakeHost({"result": {}}) as host:
            await praxis.notify("已完成阶段一", level="warn")
            await praxis.notify("已完成阶段一")
        self.assertEqual(
            host.requests[0][1],
            {"op": "notify", "text": "已完成阶段一", "level": "warn"},
        )
        self.assertEqual(
            host.requests[1][1],
            {"op": "notify", "text": "已完成阶段一", "level": "info"},
        )

        cases = [
            ("bad level", lambda: praxis.notify("hi", level="debug")),
            ("empty text", lambda: praxis.notify("")),
        ]
        for message, call in cases:
            body = {"error": {"code": "invalid", "message": message}}
            with self.subTest(message=message):
                async with FakeHost(body):
                    with self.assertRaises(ValueError) as caught:
                        await call()
                self.assertNotIsInstance(caught.exception, praxis.PraxisError)
                self.assertEqual(str(caught.exception), message)

    async def test_artifacts_add_reads_path_and_bytes(self):
        row = {
            "id": "art-1",
            "session_id": "s1",
            "turn_id": "t1",
            "name": "report.bin",
            "mime": "application/octet-stream",
            "size": 11,
            "sha256": "abc",
            "created_at": 1700000000000,
        }
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "report.bin"
            raw = b"hello\x00world"
            path.write_bytes(raw)
            async with FakeHost({"result": row}) as host:
                from_path = await praxis.artifacts.add(path)
                from_bytes = await praxis.artifacts.add(
                    b"hi", name="note.txt", mime="text/plain"
                )

        self.assertIsInstance(from_path, praxis.Artifact)
        self.assertIsInstance(from_bytes, praxis.Artifact)
        self.assertEqual(
            (from_path.id, from_path.session_id, from_path.name, from_path.size),
            ("art-1", "s1", "report.bin", 11),
        )
        self.assertEqual(
            host.requests[0][1],
            {
                "op": "artifacts.add",
                "data": base64.b64encode(raw).decode("ascii"),
                "name": "report.bin",
            },
        )
        self.assertEqual(
            host.requests[1][1],
            {
                "op": "artifacts.add",
                "data": base64.b64encode(b"hi").decode("ascii"),
                "name": "note.txt",
                "mime": "text/plain",
            },
        )

    async def test_artifacts_list_get_and_read(self):
        row = {
            "id": "art-1",
            "session_id": "s1",
            "turn_id": "t1",
            "name": "note.txt",
            "mime": "text/plain",
            "size": 12,
            "sha256": "abc",
            "created_at": 1700000000000,
        }
        raw = "你好".encode("utf-8")
        chunk_row = {
            "id": "art-1",
            "session_id": "s1",
            "name": "note.txt",
            "mime": "text/plain",
            "sha256": "abc",
            "data": base64.b64encode(raw).decode("ascii"),
            "nextOffset": 6,
            "eof": False,
            "size": 12,
            "capped": True,
        }

        def reply(request):
            op = request[1]["op"]
            if op == "artifacts.list":
                return {"result": [row]}
            if op == "artifacts.get":
                return {"result": row}
            if op == "artifacts.read":
                return {"result": chunk_row}
            raise AssertionError(op)

        async with FakeHost(reply) as host:
            listed = await praxis.artifacts.list(session="s1", turn_id="t1")
            fetched = await praxis.artifacts.get("art-1", session="s1")
            chunk = await fetched.read(offset=2, limit=6)

        self.assertEqual(
            host.requests[0][1],
            {"op": "artifacts.list", "session": "s1", "turn_id": "t1"},
        )
        self.assertEqual(
            host.requests[1][1],
            {"op": "artifacts.get", "ref": "art-1", "session": "s1"},
        )
        self.assertEqual(
            host.requests[2][1],
            {
                "op": "artifacts.read",
                "ref": "art-1",
                "session": "s1",
                "offset": 2,
                "limit": 6,
            },
        )
        self.assertEqual(len(listed), 1)
        self.assertIsInstance(listed[0], praxis.Artifact)
        self.assertIsInstance(fetched, praxis.Artifact)
        self.assertEqual((listed[0].id, fetched.id), ("art-1", "art-1"))
        self.assertIsInstance(chunk, praxis.ArtifactChunk)
        self.assertIsInstance(chunk.data, bytes)
        self.assertEqual(chunk.data, raw)
        self.assertEqual(chunk.text(), "你好")
        self.assertEqual(
            (chunk.nextOffset, chunk.eof, chunk.capped, chunk.size),
            (6, False, True, 12),
        )

    async def test_publish_builds_entries_and_returns_published_result(self):
        art_row = {
            "id": "art-1",
            "session_id": "s1",
            "turn_id": "t1",
            "name": "existing.txt",
            "mime": "text/plain",
            "size": 5,
            "sha256": "abc",
            "created_at": 1700000000000,
        }
        published_row = {
            "id": "pub-1",
            "session_id": "s1",
            "turn_id": "t1",
            "title": "汇总",
            "text": "已完成",
            "artifacts": [art_row],
            "created_at": 1700000000001,
        }
        existing = praxis.Artifact(
            id="art-1", session_id="s1", size=5, name="existing.txt"
        )
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "data.bin"
            path.write_bytes(b"\x01\x02")
            async with FakeHost({"result": published_row}) as host:
                result = await praxis.publish(
                    "汇总",
                    text="已完成",
                    files=[existing, path, (b"# hi", "a.md")],
                )

        self.assertEqual(
            host.requests[0][1],
            {
                "op": "publish",
                "title": "汇总",
                "text": "已完成",
                "files": [
                    {"ref": "art-1"},
                    {
                        "data": base64.b64encode(b"\x01\x02").decode("ascii"),
                        "name": "data.bin",
                    },
                    {
                        "data": base64.b64encode(b"# hi").decode("ascii"),
                        "name": "a.md",
                    },
                ],
            },
        )
        self.assertIsInstance(result, praxis.PublishedResult)
        self.assertEqual(
            (
                result.id,
                result.session_id,
                result.turn_id,
                result.title,
                result.text,
                result.created_at,
            ),
            ("pub-1", "s1", "t1", "汇总", "已完成", 1700000000001),
        )
        self.assertEqual(len(result.artifacts), 1)
        self.assertIsInstance(result.artifacts[0], praxis.Artifact)
        self.assertEqual(result.artifacts[0].id, "art-1")

    async def test_ui_select_maps_labels_to_values(self):
        options = [{"value": "b", "label": "方案 B"}, "a"]
        expected_options = [
            {"label": "方案 B", "value": "b"},
            {"label": "a", "value": "a"},
        ]
        replies = [
            {"result": [{"choices": ["方案 B"], "text": None}]},
            {"result": [{"choices": ["方案 B", "a"], "text": None}]},
        ]

        def reply(_request):
            return replies.pop(0)

        async with FakeHost(reply) as host:
            picked = await praxis.ui.select("选方案", options, header="方案")
            picked_many = await praxis.ui.select("选方案", options, multi=True)

        self.assertEqual(picked, "b")
        self.assertEqual(picked_many, ["b", "a"])
        self.assertEqual(
            host.requests[0][1],
            {
                "op": "user.ask",
                "questions": [
                    {
                        "type": "select",
                        "question": "选方案",
                        "header": "方案",
                        "options": expected_options,
                        "multi": False,
                    }
                ],
            },
        )
        self.assertEqual(
            host.requests[1][1],
            {
                "op": "user.ask",
                "questions": [
                    {
                        "type": "select",
                        "question": "选方案",
                        "options": expected_options,
                        "multi": True,
                    }
                ],
            },
        )

    async def test_ui_form_and_empty_fields_error(self):
        fields = [
            {"name": "env", "label": "环境", "type": "select", "options": ["dev", "prod"]},
            {"name": "replicas", "label": "副本数", "type": "number"},
        ]
        answer = [{"values": {"env": "prod", "replicas": 3}}]
        async with FakeHost({"result": answer}) as host:
            values = await praxis.ui.form("部署配置", fields, header="配置")

        self.assertEqual(values, {"env": "prod", "replicas": 3})
        self.assertEqual(
            host.requests[0][1],
            {
                "op": "user.ask",
                "questions": [
                    {
                        "type": "form",
                        "question": "部署配置",
                        "header": "配置",
                        "fields": fields,
                    }
                ],
            },
        )

        with self.assertRaises(ValueError) as caught:
            await praxis.ui.form("空表单", [])
        self.assertEqual(str(caught.exception), "form requires at least one field")

    async def test_ui_table_preserves_title_columns_and_rows(self):
        columns = ["模块", "状态"]
        rows = [["core", "ok"], ["ui", "pending"]]
        async with FakeHost({"result": {"id": "tbl-1"}}) as host:
            result = await praxis.ui.table(columns, rows, title="检查结果")

        self.assertEqual(result, {"id": "tbl-1"})
        self.assertEqual(
            host.requests[0][1],
            {
                "op": "ui.table",
                "title": "检查结果",
                "columns": columns,
                "rows": rows,
            },
        )

    async def test_ui_panel_create_and_update(self):
        created_row = {
            "id": "panel-1",
            "session_id": "s1",
            "turn_id": "t1",
            "title": "部署面板",
            "body": "准备中",
            "actions": [{"label": "开始", "value": "start"}],
            "revision": 1,
            "updated_at": 1700000000000,
            "key": "deploy",
        }
        updated_row = {
            **created_row,
            "body": "运行中",
            "revision": 2,
            "updated_at": 1700000000001,
        }

        def reply(request):
            payload = request[1]
            if payload["op"] == "ui.panel":
                return {"result": updated_row if "id" in payload else created_row}
            raise AssertionError(payload["op"])

        async with FakeHost(reply) as host:
            panel = await praxis.ui.panel(
                "部署面板",
                body="准备中",
                actions=[{"label": "开始", "value": "start"}],
                key="deploy",
            )
            updated = await panel.update(body="运行中")

        self.assertIsInstance(panel, praxis.Panel)
        self.assertIsInstance(updated, praxis.Panel)
        self.assertEqual(
            (panel.id, panel.revision, panel.body, panel.key),
            ("panel-1", 1, "准备中", "deploy"),
        )
        self.assertEqual(
            (updated.id, updated.revision, updated.title, updated.body),
            ("panel-1", 2, "部署面板", "运行中"),
        )
        self.assertEqual(
            host.requests[0][1],
            {
                "op": "ui.panel",
                "title": "部署面板",
                "body": "准备中",
                "actions": [{"label": "开始", "value": "start"}],
                "key": "deploy",
            },
        )
        self.assertEqual(
            host.requests[1][1],
            {"op": "ui.panel", "id": "panel-1", "body": "运行中"},
        )

    async def test_watch_watches_and_unwatch(self):
        watch_rows = [{"watch_id": "w-1", "on": ["job_exited"], "source_id": "job-1"}]

        def reply(request):
            op = request[1]["op"]
            if op == "session.watch":
                return {"result": {"watch_id": "w-1"}}
            if op == "session.watches":
                return {"result": {"watches": watch_rows}}
            if op == "session.unwatch":
                return {"result": {}}
            raise AssertionError(op)

        session = praxis.Session("s1", wire_id="target-wire")
        async with FakeHost(reply) as host:
            watch_id = await session.watch(
                on=["job_exited", "agent_report"],
                wake=True,
                once=True,
                source_id="job-1",
                prompt="check result",
            )
            legacy_id = await session.watch(on=["turn_finished"], wake=False)
            listed = await praxis.watches()
            await session.unwatch(watch_id="w-1")
            await session.unwatch()

        self.assertEqual((watch_id, legacy_id), ("w-1", "w-1"))
        self.assertEqual(listed, watch_rows)
        self.assertEqual(
            host.requests[0][1],
            {
                "op": "session.watch",
                "session": "target-wire",
                "on": ["job_exited", "agent_report"],
                "wake": True,
                "once": True,
                "source_id": "job-1",
                "prompt": "check result",
            },
        )
        self.assertEqual(
            host.requests[1][1],
            {
                "op": "session.watch",
                "session": "target-wire",
                "on": ["turn_finished"],
                "wake": False,
                "once": False,
            },
        )
        self.assertEqual(host.requests[2][1], {"op": "session.watches"})
        self.assertEqual(host.requests[3][1], {"op": "session.unwatch", "watch": "w-1"})
        self.assertEqual(
            host.requests[4][1],
            {"op": "session.unwatch", "session": "target-wire"},
        )


if __name__ == "__main__":
    unittest.main()
