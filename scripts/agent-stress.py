"""macOS: python3 scripts/agent-stress.py [rounds] [--mixed] (6 native + 6 ACP)."""
import argparse
import json
import re
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
from collections import Counter
from contextlib import closing, ExitStack

ROOT = Path(__file__).resolve().parents[1]
EXE = ROOT / 'target/debug/praxis'
WIDTH = 12


def wait_for(check):
    deadline = time.monotonic() + 30
    while not check():
        if time.monotonic() >= deadline:
            raise TimeoutError(check.__name__)
        time.sleep(.05)


def mock_model(stack):
    class Responses(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            items = json.loads(self.rfile.read(int(self.headers['Content-Length'])))['input']
            user = next(x for x in reversed(items) if x.get('role') == 'user')
            tag = re.search(r'native-[0-9]+-[0-9]+', user['content'])[0]
            result = next((x for x in items if x.get('type') == 'function_call_output'
                           and x.get('call_id') == tag), None)
            events = []
            if result:
                text = tag if 'ran-' + tag in result['output'] else 'bad tool output'
                events.append(dict(type='response.output_text.delta', output_index=0,
                                   content_index=0, delta=text))
                output = dict(type='message', role='assistant',
                              content=[dict(type='output_text', text=text)])
            else:
                # Hold the real tool until all six native and six ACP tasks are running.
                if int(tag.split('-')[-1]) % 2:
                    name = 'shell'
                    args = dict(command=f'echo $$ > {tag}.pid; while test -e gate; do sleep .05; done; echo ran-{tag}')
                else:
                    name = 'python'
                    args = dict(code=f"import os,time,pathlib\npathlib.Path('{tag}.pid').write_text(str(os.getpid()))\n"
                                     f"while os.path.exists('gate'): time.sleep(.05)\nprint('ran-{tag}')")
                output = dict(type='function_call', name=name, call_id=tag, arguments=json.dumps(args))
            events.append(dict(type='response.completed', response=dict(
                id='resp-' + tag, model='local', status='completed', output=[output])))
            body = ''.join(f"event: {e['type']}\r\ndata: {json.dumps(e)}\r\n\r\n" for e in events).encode()
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.send_header('Content-Length', str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    server = stack.enter_context(ThreadingHTTPServer(('127.0.0.1', 0), Responses))
    thread = Thread(target=server.serve_forever)
    thread.start()
    stack.callback(thread.join)
    stack.callback(server.shutdown)
    return server.server_port


def configure(root, port, rounds):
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
base_url="http://127.0.0.1:{port}/v1"
api_key_env=""
[agents]
max_running=12
max_unattended_wakes={rounds + 1}
[agents.profiles.echo]
name="Echo ACP"
command={json.dumps(sys.executable)}
args=[{json.dumps(str(fixture))}]
''')
    return config


def exercise(root, config, pid, stream, db, rounds, mixed, interval):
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
                              db_bytes=status['runtime']['db_bytes'], fds=status['runtime']['open_fds'], threads=len(threads.splitlines())-1,
                              rss=proc['resident_bytes'], children=proc['children']['count'],
                              child_rss=proc['children']['resident_bytes'])), flush=True)
        return busy(status)

    rpc('initialize', client=dict(name='stress', version='1'))
    print(json.dumps(dict(build=rpc('daemon/status')['build'], rounds=rounds, mixed=mixed)), flush=True)
    sample('baseline')
    parent = rpc('session/create', workspace=str(root), config=str(config))['session_id']
    workers = set()
    children = []
    log = root / 'requests'
    log.touch()
    for wave in range(rounds + 1):
        if wave:
            time.sleep(interval)
        gate = root / 'gate'
        gate.touch()
        log.write_text('')
        cases = {}
        prompts = []
        pid_files = []
        for i in range(WIDTH):
            case = ('ok', 'cancel', 'fail', 'compact', 'reject', 'ok')[(i+wave) % 6] if wave else 'ok'
            prompt = {'cancel': 'SLOW_CANCEL', 'fail': 'STOP refusal'}.get(case, f'task-{wave}-{i}')
            native = mixed and i < WIDTH // 2
            if native:
                case = 'native_cancel' if wave and i == wave % 6 else 'native_tool'
                prompt = f'native-{wave}-{i}'
                pid_files.append(root / (prompt + '.pid'))
            params = dict(session_id=parent, prompt=prompt, notify=False)
            if not wave:
                child = rpc('agent/spawn', **params, turn_id='stress', profile=None if native else 'echo', detach=True)['session_id']
                children.append(child)
            else:
                child = children[i]
                if case in ('compact', 'reject'):
                    notes = 'fail' if case == 'reject' else 'preserve ID'
                    params.update(compact='always', instructions=notes)
                    prompts.append('/compact ' + notes)
                rpc('agent/reuse', **params, target=child)
            cases[child] = (case, prompt)
            if not native and case != 'reject':
                prompts.append(prompt)

        def all_arrived():
            return (len(log.read_text().splitlines()) + len(pid_files) == WIDTH
                    and all(path.exists() and path.stat().st_size for path in pid_files))

        wait_for(all_arrived)
        tools = [int(path.read_text()) for path in pid_files]
        if len(set(tools)) != len(tools) or any(gone(tool) for tool in tools):
            raise RuntimeError('expected independent running tools', tools)
        active = sample(f'active-{wave}')
        if set(active) != set(children):
            raise RuntimeError(active)
        for child, (case, _) in cases.items():
            if case in ('cancel', 'native_cancel'):
                rpc('agent/cancel', session_id=parent, target=child, turn_id=active[child])
        gate.unlink()
        wait_for(lambda: not busy(rpc('daemon/status')))
        wait_for(lambda: all(gone(tool) for tool in tools))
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
            expected = {'native_cancel':'turn_cancelled','cancel':'turn_cancelled','fail':'turn_failed','reject':'turn_failed'}.get(case,'turn_finished')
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


def main(rounds, mixed, interval):
    with tempfile.TemporaryDirectory(dir='/tmp', prefix='px-stress-') as tmp, ExitStack() as stack:
        root = Path(tmp).resolve()
        config = configure(root, mock_model(stack) if mixed else 1, rounds)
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
                    workers = exercise(root, config, daemon.pid, stream, db, rounds, mixed, interval)
        finally:
            (root / 'gate').unlink(missing_ok=True)
            daemon.terminate()
            daemon.wait(timeout=10)
        wait_for(lambda: all(gone(pid) for pid in workers))
        print(json.dumps(dict(phase='shutdown', workers_exited=len(workers))))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('rounds', type=int, nargs='?', default=6)
    parser.add_argument('--mixed', action='store_true')
    parser.add_argument('--interval', type=float, default=0, help='idle seconds between waves')
    main(**vars(parser.parse_args()))
