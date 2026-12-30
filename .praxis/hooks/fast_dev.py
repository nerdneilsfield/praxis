"""Block obvious bulk work without keeping per-turn state."""
import re
from itertools import groupby
import shlex
from os.path import basename


def commands(code, python=False):
    if python:
        import ast
        try:
            calls = ast.walk(ast.parse(code))
        except SyntaxError:
            return
        for call in calls:
            if not isinstance(call, ast.Call) or not call.args:
                continue
            name = ast.unparse(call.func)
            if name == 'asyncio.create_subprocess_exec':
                yield [str(a.value) for a in call.args if isinstance(a, ast.Constant)]
            elif name in ('os.system', 'os.popen', 'subprocess.run', 'subprocess.Popen',
                          'subprocess.call', 'subprocess.check_call', 'subprocess.check_output',
                          'praxis.jobs.start', 'praxis.process.start', 'asyncio.create_subprocess_shell'):
                arg = call.args[0]
                if isinstance(arg, ast.Constant) and isinstance(arg.value, str):
                    yield from commands(arg.value)
                elif isinstance(arg, (ast.List, ast.Tuple)) and all(isinstance(a, ast.Constant) for a in arg.elts):
                    yield [str(a.value) for a in arg.elts]
        return

    # Skip heredoc data and preserve quoted arguments.
    end = None
    for line in code.replace('\\\n', ' ').splitlines():
        if end:
            if line.strip() == end:
                end = None
            continue
        if match := re.search(r'''<<-?\s*['"]?(\w+)''', line):
            end = match[1]
        lex = shlex.shlex(line, posix=True, punctuation_chars=';&|()<>')
        lex.whitespace_split = True
        try:
            for sep, group in groupby(lex, lambda w: bool(re.fullmatch(r'[;&|()<>]+', w))):
                if not sep:
                    yield list(group)
        except ValueError:
            continue


def before_execution(event):
    if not re.search(r'cargo|bun|npm|yarn|pytest|unittest|package-|electron-builder', event['code']):
        return
    for words in commands(event['code'], event['python']):
        prefix = []
        while words and (re.match(r'\w+=', words[0]) or words[0] in
                         ('env', 'time', 'exec', 'command', 'if', 'then', 'do', '!')):
            prefix.append(words.pop(0))
        if not words or '--help' in words or '-h' in words:
            continue
        tool, args = basename(words[0]), words[1:]
        if tool in ('bash', 'sh', 'zsh') and args:
            if args[0] in ('-c', '-lc') and len(args) > 1:
                if verdict := before_execution({'code': args[1], 'python': False}):
                    return verdict
                continue
            tool = basename(args.pop(0))
        cargo = tool in ('cargo', 'cargo-slot.sh', 'cargo-slot-macos.sh')
        js = tool in ('bun', 'bunx', 'npm', 'npx', 'pnpm', 'yarn')
        if js and args and args[0] in ('--cwd', '--prefix'):
            args = args[2:]
        action = next((a for a in args if not a.startswith(('-', '+')) and not (js and a == 'run')), '')
        if (tool in ('package-release.sh', 'package-aot.sh', 'electron-builder') or
                js and action in ('package', 'pack', 'dist', 'electron-builder') or cargo and action == 'package'):
            return {'block': '日常开发不试打包。'}
        if cargo and any(w.split('=')[0] in ('CARGO_TARGET_DIR', '--target-dir') for w in prefix + args):
            return {'block': '复用现有 Cargo 构建目录。'}
        if cargo and action in ('build', 'b', 'check', 'c', 'clippy', 'zigbuild') and (
                '--workspace' in args or '--all' in args):
            return {'block': '只构建受影响的 crate。'}
        if 'PRAXIS_FINAL_CHECK=1' in prefix:
            continue
        if (cargo and action in ('test', 't', 'nextest')) or (js and action == 'test'):
            args = args[args.index(action) + 1:]
        elif tool.startswith('python') and '-m' in args and action in ('unittest', 'pytest'):
            args = args[args.index(action) + 1:]
        elif tool != 'pytest':
            continue
        if any(a.startswith(('--test-name-pattern=', '--package=', '--test=', '--filter-expr=')) for a in args):
            continue
        if action == 'nextest' and args[:1] == ['run']:
            args = args[1:]
        filters = [a for a in args if a and not a.startswith('-') and not a.isdigit()]
        if not filters or (action == 'unittest' and filters[0] == 'discover' and '-k' not in args):
            return {'block': '请选择相关用例。全量测试仅限发布前最后一次检查。'}
