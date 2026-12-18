"""Run in the parent Praxis Python interpreter, with the daemon connected."""
import json
import uuid
from dataclasses import asdict
from pathlib import Path

import praxis


def save(path, value):
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(value, ensure_ascii=False, indent=2), encoding="utf-8")
    tmp.replace(path)


async def evidence(peer, turn):
    report = await peer.report(turn_id=turn)
    calls = await peer.calls(turn_id=turn, limit=5)
    logs = []
    for call in calls:
        output = str(call.output)
        if not report.validation and call.outputId:
            output = (await call.output.tail(20)).lines
        logs.append(dict(seq=call.seq, command=call.command, exit_code=call.exit_code,
                         output_id=call.outputId, output=output, failed=call.failed))
    return dict(session_id=peer.id, report=asdict(report), calls=logs)


async def review(folder, *, task=None, roles=None, goal=None, check=None,
                 comparison=None, questions=()):
    root = Path(folder)
    record = root / "progress.json"
    if record.exists():
        state = json.loads(record.read_text(encoding="utf-8"))
        if state["owner"] != praxis.self.id:
            raise ValueError(f"Resume in session {state['owner']}")
        if task and task != state["task"]:
            raise ValueError("Use a new folder for a different task")
    else:
        if not task or not goal or not roles or len(roles) != 2:
            raise ValueError("Supply the task, two roles and delivery goal")
        root.mkdir(parents=True, exist_ok=True)
        state = dict(owner=praxis.self.id, group="review-" + uuid.uuid4().hex[:12],
                     task=task, goal=goal, workers=[dict(role=r) for r in roles])
        save(record, state)

    print("Resume:", record)
    if "result" in state:
        if not state["result"]:
            raise RuntimeError("Publication uncertain. Check the parent session results first.")
        return state["result"]

    group = await praxis.group(state["group"])
    workers = state["workers"]
    # spawn returns immediately. Save each ID before dispatching the next role.
    for worker in workers:
        if "session" not in worker:
            worker["session"] = None
            save(record, state)
            peer = await praxis.spawn(
                f"{state['task']}\nYour part: {worker['role']}\nGoal: {state['goal']}\n"
                "Read only. Run relevant safe checks and call praxis.submit_report "
                "with findings, actual validation and blockers.",
                group=group.name, detach=True, notify=False,
            )
            worker["session"] = peer.id
            save(record, state)
        if not worker["session"]:
            raise RuntimeError(f"Confirm {worker['role']} before retry: {await group.members()}")

    while True:
        pending = False
        for index, worker in enumerate(workers):
            peer = praxis.session(worker["session"])
            status = await peer.status()
            if status.status == "running" and not status.turn_id:
                pending = True
                continue
            if not status.turn_id or status.turn_id != worker.get("turn", status.turn_id):
                raise RuntimeError(f"Confirm original turn for {peer.id}: {status}")
            if "turn" not in worker:
                worker["turn"] = status.turn_id
                save(record, state)
            if status.status == "running":
                pending = True
                continue
            if status.status != "idle":
                raise RuntimeError(f"Review {peer.id} before retry: {status.status}")
            if "file" not in worker:
                data = await evidence(peer, worker["turn"])
                if not data["report"]["summary"]:
                    raise RuntimeError(f"Missing report: {peer.id}")
                worker["file"] = f"report-{index + 1}.json"
                save(root / worker["file"], data)
                save(record, state)
        if not pending:
            break
        await group.wait(any=True)

    files = [root / w["file"] for w in workers]
    reports = [json.loads(f.read_text(encoding="utf-8")) for f in files]
    if "job" not in state:
        if not check:
            return reports
        state["job"] = None
        save(record, state)
        job = await praxis.jobs.start(check, name=group.name)
        state["job"] = job.id
        save(record, state)
    if not state["job"]:
        raise RuntimeError(f"Confirm job named {group.name} with praxis.jobs.list()")
    job = await praxis.jobs.get(state["job"])
    if job.running:
        job = await job.wait()
    log = await job.read(tail_bytes=4096)
    verification = dict(job=job.id, state=job.state, exit_code=job.exit_code,
                        output_id=job.output_id, command=job.command, tail=log.text)
    if not comparison:
        return reports, verification

    files.append(root / "verification.json")
    save(files[-1], verification)
    text = "\n".join([state["task"], comparison, f"Check {job.id}: {job.state}",
                      *(f"{w['role']}: {w['session']}/{w['turn']} ({w['file']})" for w in workers),
                      *(f"Open: {q}" for q in questions), f"Resume: {record}"])
    state["result"] = None
    save(record, state)
    result = await praxis.publish(state["goal"], text=text, files=files)
    state["result"] = dict(id=result.id, session=result.session_id, turn=result.turn_id,
                           artifacts=[a.id for a in result.artifacts])
    save(record, state)
    return state["result"]
