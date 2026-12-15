'''Installed stock startup options: active picker resume, then /clear.'''

import argparse
import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import re
import select
import signal
import struct
import subprocess
import termios
import time

from process_helpers import descendants
from test_stock_startup import (
    ANSWER, RECALLED, REPO, RESUME, START, WELCOME, completed, events,
    fresh_events, matched_flush,
)

DEPARTURE = 'Which model is running?'
DEPARTURE_ANSWER = 'Requested model: mock-model'


def assert_gone(pids):
    for pid in pids:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            continue
        raise AssertionError(f'PID {pid} survived retirement')


def committed_prefix(journal):
    data = journal.read_bytes()
    return data[:data.rfind(b'\n') + 1]


def has_completion(journal, before):
    data = committed_prefix(journal)
    assert data.startswith(before), journal
    return any(row['kind'] == 'agentic_loop.request_completed' for row in events(data[len(before):]))

def check(launcher, root, profile):
    home = Path(os.environ['HOME']).resolve()
    assert home.is_relative_to(REPO / 'tmp'), 'use a disposable stock installation'
    assert launcher.is_symlink() and launcher.resolve() == home / '.local/share/nefor/bin/nefor'
    root.mkdir()
    work = root / 'workspace'
    work.mkdir()
    sockets = work / 's'
    sockets.mkdir()
    sessions = root / 'sessions'
    sessions.mkdir()
    env = {k: os.environ[k] for k in ('HOME', 'PATH', 'GIT_CONFIG_GLOBAL', 'GIT_CONFIG_NOSYSTEM',
                                     'GIT_CEILING_DIRECTORIES') if k in os.environ}
    env.update(TERM='xterm-256color', TMPDIR='s', NEFOR_SESSIONS_DIR=str(sessions),
               NEFOR_TEST_FAST_MOCK='1', NEFOR_DEFAULT_PROVIDER='mock-plugin',
               NEFOR_DEFAULT_MODEL='mock-model', NEFOR_ENABLE_CHATGPT='0', NEFOR_ENABLE_OLLAMA='0',
               NEFOR_ENABLE_OPENROUTER='0',
               NEFOR_MOCK_PROVIDER_SCRIPT=str(REPO / 'tests/flows/F-startup/provider.lua'))
    argv = ['/usr/bin/sandbox-exec', '-f', str(profile), str(launcher)]
    seed = subprocess.run([*argv, 'exec', '--one-shot', '--json', START],
                          env={**env, 'NEFOR_LOG_FILE': str(root / 'seed.log')}, cwd=work,
                          stdin=subprocess.DEVNULL, capture_output=True, check=True, timeout=20)
    target = sessions / (next(row['session_id'] for row in map(json.loads, seed.stdout.splitlines()) if row.get('type') == 'ready') + '.jsonl')
    completed(target, b'', START, ANSWER)
    target_prefix = target.read_bytes()
    log = root / 'switch.log'
    pid, master = pty.fork()
    if pid == 0:
        try:
            fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack('HHHH', 36, 150, 0, 0))
            os.chdir(work)
            os.execve(argv[0], [*argv, DEPARTURE, '--permission-mode', 'auto'],
                      {**env, 'NEFOR_LOG_FILE': str(log)})
        finally:
            os._exit(127)

    output = bytearray()
    census = []
    reaped = False

    def pump():
        if select.select([master], [], [], 0.05)[0]:
            try:
                output.extend(os.read(master, 65536))
            except OSError as exc:
                if exc.errno != errno.EIO:
                    raise

    def until(predicate, label):
        deadline = time.monotonic() + 15
        while not predicate():
            assert time.monotonic() < deadline, label
            pump()

    def text(token, since=0):
        until(lambda: token.encode() in re.sub(rb"\x1b\[[0-?]*[ -/]*[@-~]", b"", output[since:]), token)

    def submit(line):
        start = len(output)
        os.write(master, b'\x1b[200~' + line.encode() + b'\x1b[201~\r')
        return start

    def observe():
        children = descendants(pid)
        (engine,) = [p for p, cmd in children.items() if 'nefor-engine' in cmd and '--private-executor-child-v1' in cmd]
        assert not any(cmd.split(maxsplit=1)[0].endswith('/nefor-tui') for cmd in children.values())
        tui = pid
        assert any('mock-plugin --script' in cmd for cmd in children.values()), children
        (channel,) = sockets.glob('nefor-*/channel')
        assert channel.is_socket(), channel
        census.append((engine, tui, str(channel), children))
        if len(census) > 1:
            prev_engine, prev_tui, prev_channel, prev_children = census[-2]
            assert engine != prev_engine and tui == prev_tui
            assert_gone(set(prev_children) - {tui})
            assert not Path(prev_channel).parent.exists()

    def one_file_except(excluded):
        (journal,) = set(sessions.glob('*.jsonl')) - {excluded}
        return journal

    try:
        text('AUTO')
        text(DEPARTURE_ANSWER)
        departed = one_file_except(target)
        until(lambda: has_completion(departed, b''), 'startup completion not recorded')
        observe()
        assert departed.stat().st_mtime_ns > target.stat().st_mtime_ns, 'active session must sort first'
        departed_prefix = committed_prefix(departed)

        start = submit('/resume')
        text('resume a session', start)
        text(START, start)
        os.write(master, b'\x1b[B\r')  # Select the older of the two real picker rows.
        text(ANSWER, start)
        observe()
        departed_final = departed.read_bytes()
        assert departed_final.startswith(departed_prefix) and departed_final.endswith(b'\n')
        completed(departed, b'', DEPARTURE, DEPARTURE_ANSWER)
        matched_flush(list(events(departed_final)), departed.stem)
        assert not any(row['kind'] == 'sessions.resume_done' for row in events(departed_final))

        adopted = committed_prefix(target)
        assert adopted.startswith(target_prefix)
        restored = list(events(adopted[len(target_prefix):]))
        (opened,) = [row for row in restored if row['kind'] == 'sessions.session_start']
        (resumed,) = [row for row in restored if row['kind'] == 'sessions.resume_done']
        for field in ('session_id', 'producer_id', 'request_id', 'resume_id'):
            assert opened[field] and opened[field] == resumed[field], (opened, resumed)
        assert resumed['session_id'] == target.stem and resumed['replayed'] > 0
        assert not any(row['kind'] in ('conversation.provider.invoke', 'agentic_loop.request_completed')
                       for row in restored), restored
        text(RECALLED, submit(RESUME))
        until(lambda: has_completion(target, adopted), 'resumed completion not recorded')
        start = submit('/clear')
        text(WELCOME, start)
        text('AUTO', start)
        observe()
        completed(target, target_prefix, RESUME, RECALLED)
        suffix = fresh_events(target, target_prefix)
        matched_flush(suffix, target.stem)
        assert [row['mode'] for row in suffix if row['kind'] == 'tool-gate.mode_changed'][-1] == 'auto'
        assert sum(row['kind'] == 'conversation.provider.invoke' for row in suffix) == 1
        for rows in (list(events(departed_final)), suffix):
            assert not {'sessions.new_request', 'sessions.resume_request'} & {row['kind'] for row in rows}
        assert DEPARTURE.encode() not in target.read_bytes()
        assert departed.read_bytes() == departed_final
        final = target.read_bytes()

        submit('/quit')
        status = None

        def exited():
            nonlocal status, reaped
            waited, candidate = os.waitpid(pid, os.WNOHANG)
            if waited:
                status, reaped = candidate, True
            return reaped

        until(exited, 'wrapper did not quit')
        pump()
        assert os.waitstatus_to_exitcode(status) == 0
        for _, _, _, children in census:
            assert_gone(children)
        assert not list(sockets.iterdir())
        assert set(sessions.glob('*.jsonl')) == {departed, target}
        assert target.read_bytes() == final and departed.read_bytes() == departed_final
        assert DEPARTURE in census[0][3][census[0][0]]
        assert f'--resume {target.stem}' in census[1][3][census[1][0]]
        for engine, _, _, children in census[1:]:
            assert '--prompt' not in children[engine] and '--mode auto' in children[engine]
        transcript = log.read_text()
        assert transcript.count(' nefor starting config_dir=') == 3
        assert transcript.count('reason=Session handoff') == 2
        assert transcript.count('broker stopped stop_reason=Shutdown') == 3
        assert transcript.count('lead turn completed') == 2
        assert output.count(b'\x1b[?1049h') == output.count(b'\x1b[?1049l') == 1
        print('PASS: installed picker resume and /clear; one TUI, three reaped engines, two matched flushes')
    finally:
        owned = {child: cmd for _, _, _, children in census for child, cmd in children.items()}
        if not reaped:
            owned.update(descendants(pid))
            try:
                os.kill(pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                pump()
                if os.waitpid(pid, os.WNOHANG)[0]:
                    break
            else:
                os.kill(pid, signal.SIGKILL)
                os.waitpid(pid, 0)
        # After cooperative teardown (or forced launcher reap), only touch
        # observed processes whose full command still identifies this fixture.
        for child, cmd in owned.items():
            current = subprocess.run(['/bin/ps', '-ww', '-p', str(child), '-o', 'command='],
                                     capture_output=True, text=True, check=False)
            if current.returncode == 0 and current.stdout.strip() == cmd:
                try:
                    os.kill(child, signal.SIGKILL)
                except ProcessLookupError:
                    pass
        os.close(master)
        (root / 'terminal.log').write_bytes(output)
        (root / 'census.json').write_text(json.dumps(census, indent=2))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('launcher', type=lambda path: Path(path).absolute())
    for arg in ('artifacts', 'sandbox_profile'):
        parser.add_argument(arg, type=lambda path: Path(path).resolve())
    args = parser.parse_args()
    check(args.launcher, args.artifacts, args.sandbox_profile)
