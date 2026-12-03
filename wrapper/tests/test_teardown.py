"""Bounded private supervisor checks with owned Unix-socket children, no provider."""

import json
import os
from pathlib import Path
import shlex
import signal
import socket
import subprocess
import sys
import tempfile
import time
import unittest

from test_next_session import DEBUG, REPO


def fixture(role):
    case = os.environ['CASE']
    # Count before the exclusive PID marker so even rejected respawns count.
    with Path(f'{role}.starts').open('a') as out:
        print(os.getpid(), file=out)
    with Path(f'{role}.pid').open('x') as out:
        print(os.getpid(), file=out)
    if role == 'tui':
        if case.startswith('blocked-display'):
            # Witness a real pipe write, then keep the read end open without
            # consuming the rest of the frame. Never close stdin to wake it.
            assert os.read(0, 1) == b'{'
            Path('display-started').touch()
            if case == 'blocked-display-stdout-eof':
                os.close(1)
        elif case == 'stdout-eof':
            os.close(1)
        else:
            assert sys.stdin.read() == ''
            Path('stdin-eof').touch()
            if case == 'idle':
                return
        signal.pause()
        return

    assert sys.argv[2:4] == ['--config', str(Path('config').resolve())]
    assert sys.argv[6:8] == ['run', '--channel']
    path = sys.argv[8]
    Path('channel').write_text(path)
    with socket.socket(socket.AF_UNIX) as conn:
        conn.connect(path)
        if case in ('handoff', 'headless-handoff'):
            conn.sendall(b'{"next_session":{"resume":"saved","permission_mode":"auto"}}\n')
            with conn.makefile() as incoming:
                assert json.loads(incoming.readline()) == {'accepted': True}
            Path('handoff-acked').touch()
            # Keep both the connection and the old engine alive after ACK.
            signal.pause()
        elif case.startswith('blocked-display'):
            # Larger than the stdin pipe on Darwin/Linux, under the frame cap.
            frame = b'{"event":{"text":"' + b'x' * (2 * 1024 * 1024) + b'"}}\n'
            conn.sendall(frame)
            if case == 'blocked-display-socket-eof':
                conn.shutdown(socket.SHUT_WR)
            signal.pause()
        elif case == 'stdout-eof':
            # A frontend that closes stdout but never exits cannot send quit.
            signal.pause()
        elif case == 'idle':
            conn.recv(1)
    if case == 'socket-eof':
        signal.pause()
    if case == 'engine-status':
        # Allow the accept to start the TUI before delivering a primary status.
        deadline = time.monotonic() + 3
        while not Path('tui.pid').exists() and time.monotonic() < deadline:
            time.sleep(0.01)
        sys.exit(37)


class SupervisorTeardown(unittest.TestCase):
    def run_case(self, case, diagnostic, status=1):
        (REPO / 'tmp').mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(prefix='teardown-', dir=REPO / 'tmp') as tmp:
            root = Path(tmp)
            (root / 'data/bin').mkdir(parents=True)
            (root / 'config').mkdir()
            (root / 's').mkdir()
            (root / 'script.lua').touch()
            for role, name in [('engine', 'nefor-engine'), ('tui', 'nefor-tui')]:
                binary = root / 'data/bin' / name
                command = shlex.join([sys.executable, __file__, role])
                binary.write_text(f'#!/bin/sh\nexec {command} "$@"\n')
                binary.chmod(0o700)
            args = [DEBUG / 'nefor-wrapper', 'data', 'config']
            if case != 'headless-handoff':
                args.append('script.lua')
            env = dict(os.environ, CASE=case, TMPDIR='s', PYTHONDONTWRITEBYTECODE='1')
            with (root / 'log').open('w+') as log:
                process = subprocess.Popen(args, cwd=root, env=env, stdin=subprocess.DEVNULL,
                                           stdout=log, stderr=log, start_new_session=True)
                finished = False
                try:
                    if case == 'idle':
                        deadline = time.monotonic() + 3
                        while not (root / 'tui.pid').exists() and time.monotonic() < deadline:
                            time.sleep(0.01)
                        self.assertTrue((root / 'tui.pid').exists())
                        # Longer than the teardown grace: an interactive generation stays up.
                        with self.assertRaises(subprocess.TimeoutExpired):
                            process.wait(timeout=6)
                        process.terminate()
                    try:
                        code = process.wait(timeout=13)
                        finished = True
                    except subprocess.TimeoutExpired:
                        log.seek(0)
                        self.fail(f'{case} did not finish: {log.read()}')
                    log.seek(0)
                    transcript = log.read()
                    self.assertEqual(code, status, transcript)
                    self.assertIn(diagnostic, transcript)
                    self.assertEqual(list((root / 's').iterdir()), [])
                    role_files = ['engine.pid'] if case == 'headless-handoff' else ['engine.pid', 'tui.pid']
                    for role_file in role_files:
                        pid = int((root / role_file).read_text())
                        attempts = (root / Path(role_file).with_suffix('.starts')).read_text()
                        self.assertEqual(attempts.splitlines(), [str(pid)], transcript)
                        with self.assertRaises(ProcessLookupError):
                            os.kill(pid, 0)
                    if case in ('handoff', 'headless-handoff'):
                        self.assertTrue((root / 'handoff-acked').exists())
                    if case.startswith('blocked-display'):
                        self.assertTrue((root / 'display-started').exists())
                    if case in ('engine-status', 'idle'):
                        self.assertTrue((root / 'stdin-eof').exists())
                finally:
                    if not finished:
                        # Only this invocation's fresh private session, never the caller's group.
                        os.killpg(process.pid, signal.SIGKILL)
                        process.wait(timeout=3)

    def test_handoff_ack_does_not_wait_forever_or_spawn_replacement(self):
        self.run_case('handoff', 'timed out draining private engine generation')

    def test_headless_handoff_does_not_wait_forever(self):
        self.run_case('headless-handoff', 'timed out draining private engine generation')

    def test_socket_eof_does_not_wait_forever_for_engine_exit(self):
        self.run_case('socket-eof', 'timed out draining private engine generation')

    def test_frontend_stdout_eof_does_not_wait_forever_for_exit(self):
        self.run_case('stdout-eof', 'timed out draining private engine generation')

    def test_blocked_display_still_observes_engine_socket_eof(self):
        self.run_case('blocked-display-socket-eof', 'timed out draining private engine generation')

    def test_blocked_display_still_observes_frontend_stdout_eof(self):
        self.run_case('blocked-display-stdout-eof', 'timed out draining private engine generation')

    def test_blocked_display_with_open_streams_fails_explicitly(self):
        self.run_case('blocked-display-open', 'private channel write stalled')

    def test_stalled_frontend_cleanup_preserves_engine_exit_status(self):
        self.run_case('engine-status', 'timed out closing terminal frontend', 37)

    def test_idle_generation_has_no_deadline_but_signal_tears_down(self):
        self.run_case('idle', 'terminated')


if __name__ == '__main__':
    if len(sys.argv) > 1 and sys.argv[1] in ('engine', 'tui'):
        fixture(sys.argv[1])
    else:
        unittest.main()
