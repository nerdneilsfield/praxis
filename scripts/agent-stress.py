"""Run isolated 12-way ACP waves on macOS. No provider or web listener required."""
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
from collections import Counter
from contextlib import closing

ROOT = Path(__file__).resolve().parents[1]
EXE = ROOT / 'target/debug/praxis'
WIDTH = 12


def wait_for(check):
    deadline = time.monotonic() + 30
    while not check():
        if time.monotonic() >= deadline:
            raise TimeoutError(check.__name__)
        time.sleep(.05)


def configure(root):
    # Gate each fixture's first prompt in a wave, including compact-only prompts.
    source = (ROOT / 'tests/fixtures/acp_echo.py').read_text()
    marker = '        text = prompt_text(params)'
    if source.count(marker) != 1:
        raise ValueError('ACP fixture prompt entry changed')
    fixture = root / 'echo.py'
    fixture.write_text(source.replace(marker, marker + '''
        from pathlib import Path
        base = Path(__file__).parent
        gate = base / 'gate'
        with (base / 'requests').open('a') as log:
            print(json.dumps([os.getpid(), text]), file=log)
        while gate.exists():
            time.sleep(.01)
''').replace('if text in ("CHECK_SESSION", "child follow up"):',
             'if not text.startswith("/compact"):'))
    config = root / 'config.toml'
    config.write_text(f'''[model]
name="local"
base_url="http://127.0.0.1:1/v1"
api_key_env=""
[agents]
max_running=12
[agents.profiles.echo]
name="Echo ACP"
command={json.dumps(sys.executable)}
args=[{json.dumps(str(fixture))}]
''')
    return config


def exercise(root, config, pid, stream, db, rounds):
    def rpc(method, **params):
        msg = dict(jsonrpc='2.0', id=1, method=method, params=params)
        stream.write(json.dumps(msg).encode() + b'\n')
        stream.flush()
        reply = json.loads(stream.readline())
        if 'error' in reply:
            raise RuntimeError(method, reply['error'])
        return reply['result']

    def busy(status):
        return {s['session_id']: s['turn_id'] for s in status['sessions'] if s['busy']}

    def sample(phase):
        status = rpc('daemon/status')
        if status['pid'] != pid:
            raise RuntimeError('wrong daemon')
        proc = status['process']
        threads = subprocess.check_output(['ps', '-M', '-p', str(pid)], text=True)
        print(json.dumps(dict(phase=phase, active=len(busy(status)),
                              fds=status['runtime']['open_fds'], threads=len(threads.splitlines())-1,
                              rss=proc['resident_bytes'], children=proc['children']['count'],
                              child_rss=proc['children']['resident_bytes'])), flush=True)
        return busy(status)

    rpc('initialize', client=dict(name='stress', version='1'))
    print(json.dumps(dict(build=rpc('daemon/status')['build'], rounds=rounds)), flush=True)
    sample('baseline')
    parent = rpc('session/create', workspace=str(root), config=str(config))['session_id']
    workers = set()
    children = []
    log = root / 'requests'
    log.touch()
    for wave in range(rounds + 1):
        gate = root / 'gate'
        gate.touch()
        log.write_text('')
        cases = {}
        prompts = []
        for i in range(WIDTH):
            case = ('ok', 'cancel', 'fail', 'compact', 'reject', 'ok')[(i+wave) % 6] if wave else 'ok'
            prompt = {'cancel': 'SLOW_CANCEL', 'fail': 'STOP refusal'}.get(case, f'task-{wave}-{i}')
            params = dict(session_id=parent, prompt=prompt, notify=False)
            if not wave:
                child = rpc('agent/spawn', **params, turn_id='stress', profile='echo', detach=True)['session_id']
                children.append(child)
            else:
                child = children[i]
                if case in ('compact', 'reject'):
                    notes = 'fail' if case == 'reject' else 'preserve ID'
                    params.update(compact='always', instructions=notes)
                    prompts.append('/compact ' + notes)
                rpc('agent/reuse', **params, target=child)
            cases[child] = (case, prompt)
            if case != 'reject':
                prompts.append(prompt)

        def all_arrived():
            return len(log.read_text().splitlines()) == WIDTH

        wait_for(all_arrived)
        active = sample(f'active-{wave}')
        if set(active) != set(children):
            raise RuntimeError(active)
        for child, (case, _) in cases.items():
            if case == 'cancel':
                rpc('agent/cancel', session_id=parent, target=child, turn_id=active[child])
        gate.unlink()
        wait_for(lambda: not busy(rpc('daemon/status')))
        sample(f'idle-{wave}')
        requests = [json.loads(line) for line in log.read_text().splitlines()]
        workers.update(pid for pid, _ in requests)
        actual = Counter(text for _, text in requests)
        if actual != Counter(prompts):
            raise RuntimeError(actual, prompts)
        outcomes = Counter()
        for child, (case, prompt) in cases.items():
            rows = db.execute('SELECT turn_id,kind,payload FROM events WHERE session_id=? AND turn_id=? ORDER BY seq',
                              (child, active[child]))
            events = [(t,k,json.loads(p)) for t,k,p in rows]
            end = [(t,k,p) for t,k,p in events if k in ('turn_finished','turn_failed','turn_cancelled')]
            expected = {'cancel':'turn_cancelled','fail':'turn_failed','reject':'turn_failed'}.get(case,'turn_finished')
            if len(end) != 1 or end[0][:2] != (active[child], expected):
                raise RuntimeError(case, end)
            if expected == 'turn_finished' and not end[0][2]['text'].endswith(prompt):
                raise RuntimeError(prompt, end)
            if case in ('compact','reject'):
                statuses = [p['status'] for _,k,p in events if k == 'acp_compaction']
                if statuses != ['in_progress', 'failed' if case == 'reject' else 'completed']:
                    raise RuntimeError(case, statuses)
            outcomes[case] += 1
        print(json.dumps(dict(wave=wave, verified=outcomes)), flush=True)
    time.sleep(2)
    sample('settled')
    return workers


def gone(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return True
    return False


def main(rounds):
    with tempfile.TemporaryDirectory(dir='/tmp', prefix='px-stress-') as tmp:
        root = Path(tmp).resolve()
        config = configure(root)
        env = dict(HOME=str(root), TMPDIR=str(root), PATH=os.environ['PATH'])
        cmd = [EXE, '--state-dir', root, '--config', config, 'daemon', 'run']
        daemon = subprocess.Popen(cmd, cwd=root, env=env, start_new_session=True)
        try:
            path = root / 'daemon.sock'
            wait_for(path.exists)
            with socket.socket(socket.AF_UNIX) as sock:
                sock.settimeout(30)
                sock.connect(str(path))
                with sock.makefile('rwb') as stream, closing(sqlite3.connect(root / 'history.db')) as db:
                    workers = exercise(root, config, daemon.pid, stream, db, rounds)
        finally:
            (root / 'gate').unlink(missing_ok=True)
            daemon.terminate()
            daemon.wait(timeout=10)
        wait_for(lambda: all(gone(pid) for pid in workers))
        print(json.dumps(dict(phase='shutdown', workers_exited=len(workers))))


if __name__ == '__main__':
    main(int(sys.argv[1]) if len(sys.argv) > 1 else 6)
