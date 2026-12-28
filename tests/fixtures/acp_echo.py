import json
import os
import select
import sys
import time

FORK_RESUME = os.environ.get("ACP_FORK_RESUME") == "1"
NO_LOAD = os.environ.get("ACP_NO_LOAD") == "1"
SESSION_ID = os.environ.get("ACP_SESSION_ID", "fixture-acp-sess-1")
mode_value = "build"
turn_count = 0
req_seq = 0
cancelled_sessions = set()


def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


def notify(session_id, update):
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {"sessionId": session_id, "update": update},
    })


def config_options():
    return [
        {
            "id": "mode",
            "name": "Mode",
            "category": "mode",
            "type": "select",
            "currentValue": mode_value,
            "options": [
                {"value": "build", "name": "Build"},
                {"value": "plan", "name": "Plan"},
            ],
        }
    ]


def prompt_text(params):
    parts = []
    for block in params.get("prompt", []):
        if isinstance(block, dict) and block.get("type") == "text":
            parts.append(block.get("text", ""))
    return "\n".join(parts)


def client_request(method, session_id, *, denied=False, **params):
    global req_seq
    req_seq += 1
    request_id = f"service-{req_seq}"
    send({"jsonrpc": "2.0", "id": request_id, "method": method,
          "params": {"sessionId": session_id, **params}})
    response = json.loads(next(sys.stdin))
    assert response.get("id") == request_id, (method, response)
    if denied:
        # A missing method or malformed request must not pass as a policy rejection.
        error = response["error"]
        assert error["code"] == -32603, (method, response)
        if method.startswith("fs/"):
            assert "permission denied" in error["data"].lower(), error
        else:
            assert denied in error["data"], error
        return
    assert "result" in response, (method, response)
    return response["result"]


def check_services(sid, cwd, read_only):
    path = os.path.join(cwd, "acp-files", "sample.txt")
    if read_only:
        client_request("fs/write_text_file", sid, path=path, content="changed", denied=True)
        client_request("terminal/create", sid, command="/bin/true", denied="require full-access")
        return client_request("fs/read_text_file", sid, path=path)["content"]

    client_request("fs/write_text_file", sid, path=path, content="first\n第二行\nlast")
    client_request("fs/read_text_file", "foreign", path=path, denied=True)
    client_request("fs/write_text_file", "foreign", path=path, content="wrong", denied=True)
    line = client_request("fs/read_text_file", sid, path=path, line=2, limit=1)["content"]
    terminal = client_request("terminal/create", sid, command="/bin/sh",
                              args=["-c", "printf 'prefix中ok'; exit 7"], outputByteLimit=6)
    tid = terminal["terminalId"]
    client_request("terminal/output", "foreign", terminalId=tid, denied="current active session")
    status = client_request("terminal/wait_for_exit", sid, terminalId=tid)
    output = client_request("terminal/output", sid, terminalId=tid)
    assert output["truncated"] and output["exitStatus"]["exitCode"] == status["exitCode"], output
    client_request("terminal/release", sid, terminalId=tid)
    client_request("terminal/output", sid, terminalId=tid, denied="unknown ACP terminal")
    return f"{line} | {output['output']} | exit {status['exitCode']}"


def request_permission(session_id, tool_call_id, title, chooser=False):
    global req_seq
    req_seq += 1
    rid = f"perm-{req_seq}"
    send({
        "jsonrpc": "2.0",
        "id": rid,
        "method": "session/request_permission",
        "params": {
            "sessionId": session_id,
            "toolCall": {
                "toolCallId": tool_call_id,
                "title": title,
                "kind": "edit",
                "status": "pending",
                "locations": [{"path": "demo.txt"}],
            },
            "options": [
                {"optionId": "allow_once", "name": "Allow once", "kind": "allow_once"},
                *([{"optionId": "second", "name": "Other plan", "kind": "allow_once"}] if chooser else []),
                {"optionId": "reject_once", "name": "Reject once", "kind": "reject_once"},
            ],
        },
    })
    # Wait for JSON-RPC response matching `rid`, while also honoring cancel notifications.
    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        msg = json.loads(raw)
        if msg.get("id") == rid:
            return msg.get("result", {}).get("outcome", {"outcome": "cancelled"})
        if msg.get("method") == "session/cancel":
            sid = msg.get("params", {}).get("sessionId")
            if sid:
                cancelled_sessions.add(sid)
            return {"outcome": "cancelled"}
    return {"outcome": "cancelled"}


for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    try:
        msg = json.loads(raw)
    except Exception:
        continue
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}

    if method in ("session/new", "session/load"):
        workspace = params["cwd"]

    if method == "initialize":
        capabilities = params.get("clientCapabilities", {})
        send({
            "jsonrpc": "2.0",
            "id": rid,
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": (
                    {"sessionCapabilities": {"resume": {}, "fork": {}}}
                    if FORK_RESUME else {"loadSession": not NO_LOAD}
                ),
                "agentInfo": {"name": os.environ.get("ACP_AGENT_NAME", "fixture-acp"), "version": "1.0.0"},
            },
        })
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": rid,
            "result": {
                "sessionId": SESSION_ID,
                "configOptions": config_options(),
            },
        })
    elif method == "session/fork" and FORK_RESUME:
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": params["sessionId"] + "-fork"}})
    elif method == "session/resume" and FORK_RESUME:
        assert params["sessionId"] == SESSION_ID + "-fork"
        send({"jsonrpc": "2.0", "id": rid, "result": {"configOptions": config_options()}})
    elif method == "session/load":
        if NO_LOAD:
            send({
                "jsonrpc": "2.0",
                "id": rid,
                "error": {"code": -32601, "message": "loadSession not supported"},
            })
        else:
            sid = params.get("sessionId", SESSION_ID)
            send({
                "jsonrpc": "2.0",
                "id": rid,
                "result": {"configOptions": config_options()},
            })
    elif method == "session/set_config_option":
        if params.get("configId") == "mode" and params.get("value") in ("build", "plan"):
            mode_value = params["value"]
            send({
                "jsonrpc": "2.0",
                "id": rid,
                "result": {"configOptions": config_options()},
            })
        else:
            send({
                "jsonrpc": "2.0",
                "id": rid,
                "error": {"code": -32602, "message": "unsupported config option"},
            })
    elif method == "session/close":
        send({"jsonrpc": "2.0", "id": rid, "result": {}})
    elif method == "session/cancel":
        sid = params.get("sessionId")
        if sid:
            cancelled_sessions.add(sid)
    elif method == "session/prompt":
        sid = params.get("sessionId", SESSION_ID)
        cancelled_sessions.discard(sid)
        text = prompt_text(params)
        turn_count += 1

        if text.startswith("WAIT_STEER") or text.endswith(">WAIT_STEER</praxis-message>"):
            # The original request cannot finish until another prompt reaches this process.
            incoming = json.loads(sys.stdin.readline())
            assert incoming["method"] == "session/prompt"
            assert incoming["params"]["sessionId"] == sid and incoming["id"] != rid
            if prompt_text(incoming["params"]) == "REJECT_STEER":
                send({"jsonrpc": "2.0", "id": incoming["id"],
                      "error": {"code": -32602, "message": "steer declined"}})
                incoming = json.loads(sys.stdin.readline())
                assert incoming["method"] == "session/prompt" and incoming["params"]["sessionId"] == sid
            extra = prompt_text(incoming["params"])
            notify(sid, {"sessionUpdate": "agent_message_chunk",
                         "content": {"type": "text", "text": f"steered:{extra}"}})
            stop = "end_turn"
            if text == "WAIT_STEER_CANCEL":
                cancel = json.loads(sys.stdin.readline())
                assert cancel["method"] == "session/cancel" and cancel["params"]["sessionId"] == sid
                stop = "cancelled"
            ids = (rid, incoming["id"]) if text == "WAIT_STEER_LATE" else (incoming["id"], rid)
            for request_id in ids:
                send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": stop}})
                if request_id != rid and stop == "end_turn" and text != "WAIT_STEER_LATE":
                    notify(sid, {"sessionUpdate": "agent_message_chunk",
                                 "content": {"type": "text", "text": " done"}})
            continue

        if text in ("CHECK_SERVICES", "CHECK_READ_ONLY"):
            result = check_services(sid, workspace, text == "CHECK_READ_ONLY")
            notify(sid, {"sessionUpdate": "agent_message_chunk",
                         "content": {"type": "text", "text": result}})
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
            continue

        if text == "UNFINISHED_TOOL":
            assert capabilities["fs"]["readTextFile"] and capabilities["fs"]["writeTextFile"]
            assert capabilities["terminal"]
            notify(sid, {"sessionUpdate": "agent_message_chunk",
                         "content": {"type": "audio", "mimeType": "audio/wav", "data": "UklGRg=="}})
            notify(sid, {
                "sessionUpdate": "tool_call", "toolCallId": "unfinished",
                "title": "Test", "kind": "execute", "status": "in_progress",
                "content": [{"type": "content", "content": {"type": "text", "text": "last output"}}],
            })
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
            continue

        if text.startswith("STOP "):
            reason = text.removeprefix("STOP ")
            notify(sid, {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": f"partial {reason}"},
            })
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": reason}})
            continue

        if text == "/compact stalled":
            notify(sid, {"sessionUpdate": "compaction_update", "compactionId": "pending", "status": "in_progress"})
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
            continue
        if text.startswith("/compact"):
            for status in ("in_progress", "failed" if text == "/compact fail" else "completed"):
                if status != "in_progress" and text in ("/compact fail", "/compact preserve ID"):
                    send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
                    time.sleep(0.1)
                notify(sid, {
                    "sessionUpdate": "compaction_update",
                    "compactionId": f"compaction-{turn_count}",
                    "status": status,
                })
            if text in ("/compact fail", "/compact preserve ID"):
                continue
        if text in ("CHECK_SESSION", "child follow up"):
            notify(sid, {
                "sessionUpdate": "available_commands_update",
                "availableCommands": [{
                    "name": "compact",
                    "description": "Compact history",
                    "input": {"hint": "instructions"},
                }],
            })
        if text == "CHECK_SESSION":
            other = sid + "-other"
            notify(other, {"sessionUpdate": "available_commands_update", "availableCommands": []})
            notify(other, {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "foreign text"},
            })
            outcome = request_permission(other, "foreign-edit", "Foreign edit")
            text = f"foreign permission={outcome['outcome']}"

        if "CRASH_EXIT" in text:
            notify(sid, {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "about to crash"}})
            sys.exit(2)

        if text == "ACTIVE_BEYOND_IDLE" or text.endswith(">ACTIVE_BEYOND_IDLE</praxis-message>"):
            for _ in range(8):
                notify(sid, {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "progress"}})
                time.sleep(0.08)
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
            continue
        if "SLOW_CANCEL" in text:
            notify(sid, {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "working..."}})
            deadline = time.time() + 10.0
            got_cancel = False
            while time.time() < deadline:
                ready, _, _ = select.select([sys.stdin], [], [], 0.05)
                if ready:
                    line = sys.stdin.readline()
                    if not line:
                        break
                    try:
                        incoming = json.loads(line)
                    except Exception:
                        continue
                    if incoming.get("method") == "session/cancel":
                        got_cancel = True
                        break
            stop = "cancelled" if got_cancel else "end_turn"
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": stop}})
            continue

        if "ASK_PERM" in text:
            call_id = f"perm-call-{turn_count}"
            notify(sid, {
                "sessionUpdate": "tool_call",
                "toolCallId": call_id,
                "title": "Write demo.txt",
                "kind": "edit",
                "status": "pending",
            })
            outcome = request_permission(sid, call_id, "Write demo.txt", "CHOOSER" in text)
            chosen = outcome.get("optionId") if outcome.get("outcome") == "selected" else "cancelled"
            status = "completed" if chosen == "allow_once" else "failed"
            notify(sid, {
                "sessionUpdate": "tool_call_update",
                "toolCallId": call_id,
                "status": status,
                "content": [{"type": "content", "content": {"type": "text", "text": f"permission:{chosen}"}}],
            })
            notify(sid, {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": f"perm={chosen} turn={turn_count}"},
            })
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
            continue

        # Standard rich turn: thought + plan + tool call + tool update + text + usage.
        notify(sid, {
            "sessionUpdate": "agent_thought_chunk",
            "content": {"type": "text", "text": f"thinking turn {turn_count}"},
        })
        notify(sid, {
            "sessionUpdate": "plan",
            "entries": [
                {"content": "Inspect request", "priority": "high", "status": "completed"},
                {"content": "Reply to user", "priority": "medium", "status": "in_progress"},
            ],
        })
        call_id = f"tool-{turn_count}"
        notify(sid, {
            "sessionUpdate": "tool_call",
            "toolCallId": call_id,
            "title": "Run check",
            "kind": "execute",
            "status": "in_progress",
        })
        notify(sid, {
            "sessionUpdate": "tool_call_update",
            "toolCallId": call_id,
            "status": "completed",
            "content": [{"type": "content", "content": {"type": "text", "text": "check ok"}}],
        })
        notify(sid, {
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": f"echo[{turn_count}|{mode_value}]: {text}"},
        })
        notify(sid, {
            "sessionUpdate": "usage_update",
            "used": 100 * turn_count,
            "size": 128000,
        })
        send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
