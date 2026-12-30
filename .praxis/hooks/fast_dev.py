"""Keep routine Praxis commands incremental, without running checks of our own."""
import ast
import os
import re
import shlex


def shell_commands(code):
    # A patch or document passed to cat is data, not a series of commands.
    end = None
    for line in code.replace('\\\n', ' ').splitlines():
        if end:
            if line.strip() == end:
                end = None
            continue
        heredoc = re.search(r'''(?<!<)<<-?\s*['"]?(\w+)''', line)
        if heredoc:
            end = heredoc[1]
        lexer = shlex.shlex(line, posix=True, punctuation_chars=';&|()')
        lexer.whitespace_split = True
        words = []
        try:
            for word in lexer:
                if re.fullmatch(r'[;&|()]+', word):
                    if words:
                        yield words
                    words = []
                else:
                    words.append(word)
        except ValueError:  # Incomplete multiline quote
            continue
        if words:
            yield words


def python_commands(code):
    try:
        tree = ast.parse(code)
    except SyntaxError:
        return
    for call in ast.walk(tree):
        if not isinstance(call, ast.Call) or not call.args:
            continue
        name = ast.unparse(call.func)
        if name not in ('os.system', 'os.popen', 'subprocess.run', 'subprocess.Popen',
                        'subprocess.call', 'subprocess.check_call', 'subprocess.check_output',
                        'asyncio.create_subprocess_shell', 'asyncio.create_subprocess_exec',
                        'praxis.process.start', 'praxis.jobs.start'):
            continue
        try:
            cmd = ast.literal_eval(call.args[0])
        except (ValueError, TypeError):
            continue
        if name == 'asyncio.create_subprocess_exec':
            cmd = [a.value for a in call.args if isinstance(a, ast.Constant)]
        if isinstance(cmd, str):
            yield from shell_commands(cmd)
        elif isinstance(cmd, (list, tuple)):
            yield list(map(str, cmd))


def before_execution(event):
    commands = python_commands if event['python'] else shell_commands
    turn = (event['session_id'], event['turn_id'])
    used = getattr(praxis, '_fast_dev_test', None) == turn
    testing = False
    pending = list(commands(event['code']))
    while pending:
        words = pending.pop()
        custom_target = any(w.startswith('CARGO_TARGET_DIR=') for w in words)
        final = False
        while words and (re.match(r'\w+=', words[0]) or words[0] in
                         ('env', 'command', 'exec', 'time', 'if', 'then', 'do', '!')):
            final |= words.pop(0) == 'PRAXIS_FINAL_CHECK=1'
        if not words:
            continue
        tool = os.path.basename(words[0])
        args = words[1:]
        if tool in ('bash', 'sh', 'zsh') and len(args) >= 2 and args[0] in ('-c', '-lc'):
            pending.extend(shell_commands(args[1]))
            continue
        if tool in ('bash', 'sh', 'zsh') and args and args[0].endswith('.sh'):
            tool = os.path.basename(args.pop(0))
        if tool == 'gh' and args[:2] == ['run', 'watch']:
            return {'block': '不阻塞等待工作流。发布开始先推分支和标签，之后只查询发布结果。'}
        if tool in ('cargo-slot.sh', 'cargo-slot-macos.sh'):
            tool = 'cargo'
        if tool in ('bun', 'npm', 'pnpm', 'yarn', 'bunx', 'npx', 'cargo'):
            while args and args[0] in ('--cwd', '--prefix', '-C', '--manifest-path'):
                del args[:2]
            while args and (args[0] == 'run' or args[0].startswith(('+', '-'))):
                args.pop(0)
        action = args[0] if args else ''
        if tool in ('package-release.sh', 'package-aot.sh', 'electron-builder') or (tool == 'docker' and action == 'build'):
            return {'block': '禁止本地试打包，正式打包由标签工作流完成。'}
        if tool == 'cargo':
            packages = [value for flag, value in zip(args, args[1:]) if flag in ('-p', '--package')]
            packages += [a.split('=', 1)[1] for a in args if a.startswith('--package=')]
            scoped = len(packages) == 1 and not re.search(r'[*?\[]', packages[0])
            if any(a.startswith('--target-dir') for a in words) or custom_target:
                return {'block': '复用工作区的 Cargo 产物，不新建 target 目录。'}
            if action in ('clean', 'package', 'zigbuild', 'zig-linux', 'bench'):
                return {'block': '保留缓存，禁止清理或试打包。'}
            if action in ('build', 'check', 'clippy', 'b', 'c'):
                if not scoped or {'--all', '--workspace', '--all-targets', '--release'}.intersection(args):
                    return {'block': '仅按需使用 cargo-slot 脚本和 -p 指定受影响的 crate。'}
            if action not in ('test', 't', 'nextest'):
                continue
            targeted = (scoped and '--exact' in args and sum('::' in a for a in args) == 1
                        and not {'--all', '--workspace', '--release'}.intersection(args))
        elif tool in ('bun', 'npm', 'pnpm', 'yarn', 'bunx', 'npx', 'vite'):
            if action in ('build', 'package', 'pack', 'dist', 'electron-builder', 'typecheck', 'tsc') or args[:2] == ['vite', 'build']:
                return {'block': '日常开发不做整包构建、全量类型检查或试打包。'}
            if action != 'test':
                continue
            files = [a for a in args if a.endswith(('.ts', '.tsx', '.js', '.jsx', '.mjs'))]
            targeted = len(files) == 1 and any(
                flag in ('-t', '--test-name-pattern') and pattern.startswith('^')
                and pattern.endswith('$') and not re.search(r'\.[*+]|\|', pattern)
                for flag, pattern in zip(args, args[1:])
            )
        elif tool == 'pytest' or (tool.startswith('python') and '-m' in args and {'pytest', 'unittest'}.intersection(args)):
            targeted = sum('::test_' in a or '.test_' in a for a in args) == 1
        else:
            continue
        if used or testing or not (targeted or final):
            return {'block': '每轮最多一个定向用例。仅发布前最后一次检查可按项目指引跑一次全量测试。'}
        testing = True
    if testing:
        praxis._fast_dev_test = turn
