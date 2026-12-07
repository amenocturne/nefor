"""Composed Apple Silicon PTY witness; no installed launcher or live provider."""

import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import time

from test_stock_startup import REPO, START, ANSWER, completed, events, matched_flush

SANDBOX = ('/usr/bin/sandbox-exec', '-p',
           '(version 1) (allow default) (deny network*)'
           ' (allow network* (local unix-socket) (remote unix-socket))')


def processes():
    out = subprocess.check_output(['/bin/ps', '-axww', '-o', 'pid=,ppid=,command='], text=True, timeout=5)
    return {int(pid): (int(parent), command)
            for pid, parent, command in (line.split(None, 2) for line in out.splitlines())}


def descend(table, parent):
    direct = {pid for pid, (ppid, _) in table.items() if ppid == parent}
    return direct.union(*(descend(table, child) for child in direct))


def one_child(table, parent, exe):
    (pid,) = [pid for pid, (ppid, command) in table.items()
              if ppid == parent and command.startswith(str(exe) + ' ')]
    return pid


def trace(path):
    return [json.loads(line) for line in path.read_bytes().splitlines()]


def main(root, driver, classifier):
    assert (platform.system(), platform.machine()) == ('Darwin', 'arm64')
    assert root.is_relative_to(REPO / 'tmp')
    root.mkdir()
    home, work, sessions, data = (root / name for name in ('home', 'work', 'sessions', 'data'))
    for directory in (home, work, sessions, data / 'bin', work / 's'):
        directory.mkdir(parents=True)
    build = REPO / 'target/debug'
    for source, dest in [('nefor', 'nefor-engine'), ('nefor-tui', 'nefor-tui')]:
        (data / 'bin' / dest).symlink_to(build / source)
    wrapper = build / 'nefor-wrapper'
    config = root / 'config'
    env = {'HOME': str(home), 'PATH': os.environ['PATH'], 'TERM': 'xterm-256color',
           'XDG_CONFIG_HOME': str(home / 'config'), 'XDG_DATA_HOME': str(home / 'data'),
           'GIT_CONFIG_NOSYSTEM': '1', 'GIT_CONFIG_GLOBAL': '/dev/null', 'GIT_ALLOW_PROTOCOL': 'file',
           'NEFOR_DEV_DIR': str(REPO), 'NEFOR_RUNTIME_ROOT': str(REPO), 'NEFOR_CONFIG_DIR': str(config), 'NEFOR_DATA_DIR': str(data),
           'NEFOR_SESSIONS_DIR': str(sessions), 'NEFOR_LUA_DIR': str(REPO / 'lua'),
           'NEFOR_TEST_FAST_MOCK': '1', 'NEFOR_DEFAULT_PROVIDER': 'mock-plugin',
           'NEFOR_DEFAULT_MODEL': 'mock-model', 'NEFOR_ENABLE_OPENROUTER': '0',
           'NEFOR_ENABLE_CHATGPT': '0', 'NEFOR_ENABLE_OLLAMA': '0',
           'NEFOR_MOCK_PROVIDER_SCRIPT': str(REPO / 'tests/flows/F-startup/provider.lua')}
    subprocess.run([*SANDBOX, 'bun', '--no-env-file', REPO / 'tools/stage-tui-local-package.ts',
                    REPO, root, classifier], env=env, check=True, timeout=15)
    (config / 'init.lua').rename(config / 'example-original.lua')
    shutil.copyfile(Path(__file__).with_name('replacement_refusal_fixture.lua'), config / 'init.lua')
    # The PTY exercises Unix sockets. Check that the same policy rejects
    # IPv4 and IPv6 loopback binds (no connection attempt or fixed port).
    probe = '''
import errno, socket
for family, address in [(socket.AF_INET, '127.0.0.1'), (socket.AF_INET6, '::1')]:
    try:
        with socket.socket(family) as sock:
            sock.bind((address, 0))
    except OSError as err:
        assert err.errno in (errno.EACCES, errno.EPERM), err
    else:
        raise AssertionError('IP bind permitted by no-IP sandbox')
'''
    subprocess.run([*SANDBOX, sys.executable, '-c', probe], check=True, timeout=5, env=env)

    @contextmanager
    def terminal(name, *args, **extra):
        sock = Path('driver.sock')
        run_env = {**env, **extra, 'TMPDIR': 's', 'NEFOR_LOG_FILE': str(root / f'{name}.log'),
                   'NEFOR_LOG_STDERR': '', 'FIXTURE_TRACE': str(root / f'{name}.jsonl')}
        pty_artifacts = root / name
        pty_artifacts.mkdir()
        with (root / f'{name}.driver.log').open('w') as log:
            server = subprocess.Popen([*SANDBOX, driver, 'session', 'start', '--socket', sock,
                                       '--cols', '140', '--rows', '32', '--', wrapper, data, config,
                                       config / 'chat/init.lua', '--', *args], cwd=work,
                                      env=run_env, stdout=log, stderr=log)

            def call(command, *args):
                result = subprocess.run([driver, 'session', command, '--socket', sock, *args],
                                        cwd=work, env=run_env, text=True, capture_output=True, timeout=14)
                assert result.returncode == 0, (command, args, result.stdout, result.stderr)
                return result.stdout

            try:
                cutoff = time.monotonic() + 5
                while not (work / sock).is_socket():
                    assert time.monotonic() < cutoff and server.poll() is None, 'driver socket not ready'
                    time.sleep(.025)
                yield call, server.pid
            finally:
                try:
                    if (work / sock).is_socket():
                        try:
                            call('artifact', '--out', pty_artifacts)
                        finally:
                            call('stop')
                finally:
                    try:
                        assert server.wait(timeout=8) == 0
                    except subprocess.TimeoutExpired:
                        server.kill()
                        server.wait(timeout=5)
                        raise
        assert not (work / sock).exists()
        assert not list((work / 's').iterdir())
        (raw,) = pty_artifacts.rglob('pty.raw')
        transitions = re.findall(rb'\x1b\[\?1049[hl]', raw.read_bytes())
        assert transitions == [b'\x1b[?1049h', b'\x1b[?1049l'], transitions

    def wait(call, text):
        return call('wait', '--text', text, '--timeout', '10000')

    def submit(call, text):
        call('paste', text)
        call('key', 'Enter')

    def quit_app(call):
        submit(call, '/quit')
        result = call('wait', '--exit', '--timeout', '10000')
        assert json.loads(result)['exit_code'] == 0, result

    with terminal('seed', '--prompt', START) as (call, _):
        wait(call, ANSWER)
        quit_app(call)
    (target,) = sessions.glob('*.jsonl')
    original = target.read_bytes()
    completed(target, b'', START, ANSWER)
    moved = target.with_suffix('.jsonl.moved')
    active_prompt, active_answer = 'Which model is running?', 'Requested model: mock-model'
    observed = set()

    def children(server, phase):
        table = processes()
        sup = one_child(table, server, wrapper)
        engine = one_child(table, sup, data / 'bin/nefor-engine')
        tui = one_child(table, sup, data / 'bin/nefor-tui')
        owned = descend(table, sup)
        observed.update(owned | {sup})
        (root / f'{phase}.processes.json').write_text(json.dumps({pid: table[pid] for pid in owned | {sup}}, indent=2))
        return sup, engine, tui

    with terminal('switch', '--prompt', active_prompt, FIXTURE_RESUME_TARGET=target.stem) as (call, server):
        wait(call, active_answer)
        sup, old, tui = children(server, 'active')
        submit(call, '/resume ' + target.stem)
        wait(call, 'Session switch failed')
        wait(call, 'does not exist')
        (root / 'refused.screen').write_text(call('screen'))
        refused_sup, refused, refused_tui = children(server, 'refused')
        assert (refused_sup, refused_tui) == (sup, tui) and old not in processes()
        assert moved.read_bytes() == original and not target.exists()
        (old_journal,) = sessions.glob('*.jsonl')
        old_bytes = old_journal.read_bytes()
        completed(old_journal, b'', active_prompt, active_answer)
        matched_flush(list(events(old_bytes)), old_journal.stem)
        call('key', 'Escape')
        call('wait', '--not-text', 'Session switch failed', '--timeout', '10000')
        submit(call, '/new')
        wait(call, 'Welcome to the example config!')
        (root / 'recovered.screen').write_text(call('screen'))
        recovered_sup, fresh, fresh_tui = children(server, 'recovered')
        assert (recovered_sup, fresh_tui) == (sup, tui) and refused not in processes()
        assert len({old, refused, fresh}) == 3
        assert active_answer not in call('screen')
        submit(call, START)
        wait(call, ANSWER)
        quit_app(call)
    assert not observed.intersection(processes()), 'owned PID still live after quit'
    assert moved.read_bytes() == original and not target.exists()
    assert old_journal.read_bytes() == old_bytes
    (fresh_journal,) = set(sessions.glob('*.jsonl')) - {old_journal}
    completed(fresh_journal, b'', START, ANSWER)
    log = (root / 'switch.log').read_text()
    assert log.count('reason=Session handoff') == 2
    assert log.count('lead turn completed') == 2
    assert log.count('plugin spawned plugin=mock-plugin') == 3
    assert not any('plugin spawned plugin=' + name in log for name in
                   ('chatgpt', 'ollama', 'openrouter', 'openai-provider', 'nefor-tui'))
    rows = trace(root / 'switch.jsonl')
    boots = [i for i, row in enumerate(rows) if row['kind'] == 'boot']
    first, refusal, recovery = boots
    assert first == 0
    assert rows[refusal]['body'][2:4] == ['--resume', target.stem]
    assert rows[recovery]['body'][2:] == ['--mode', 'safe']
    assert rows[refusal]['request_id'] != rows[recovery]['request_id']
    assert all(rows[i]['request_id'] for i in (refusal, recovery))
    rejected = rows[refusal + 1:recovery]
    assert [row['kind'] for row in rejected if row['kind'] != 'bus'] == ['renamed']
    (failure,) = [row['body'] for row in rejected if row['kind'] == 'bus']
    assert failure['kind'] == 'sessions.transition_failed' and failure['from'] == 'sessions'
    assert failure['session_id'] == target.stem and failure['request_id'] == rows[refusal]['request_id']
    assert failure['producer_id']
    (opened,) = [row['body'] for row in rows[recovery:] if row['kind'] == 'bus'
                 and row['body']['kind'] == 'sessions.session_start']
    assert opened['request_id'] == rows[recovery]['request_id'] and opened['session_id'] == fresh_journal.stem
    assert opened['producer_id'] != failure['producer_id']
    assert [(row['body']['from'], row['body']['text']) for row in rows if row['kind'] == 'bus'
            and row['body']['kind'] == 'chat.input.submit'] == [('startup', active_prompt), ('nefor-tui', START)]
    print(f'PASS composed: wrapper {sup}; TUI {tui}; engines {old}, {refused}, {fresh}; clean quit')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for path in ('output', 'driver', 'classifier'):
        parser.add_argument(path, type=lambda s: Path(s).resolve())
    args = parser.parse_args()
    main(args.output, args.driver, args.classifier)
