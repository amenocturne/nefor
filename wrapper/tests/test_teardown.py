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


HANDOFF = b'{"next_session":{"resume":"saved","permission_mode":"auto"}}\n'


def wait_for_marker(root, name, process):
    deadline = time.monotonic() + 4
    while not (root / name).exists():
        if process.poll() is not None or time.monotonic() >= deadline:
            raise AssertionError(f'missing {name}: {(root / "log").read_text()}')
        time.sleep(0.01)


def fixture(role):
    case = os.environ['CASE']
    interrupt_case = case.startswith('interrupt-')
    if interrupt_case and role == 'engine' and sys.argv[9:]:
        role = 'replacement'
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
    if interrupt_case:
        if role == 'replacement':
            assert sys.argv[9:] == ['--resume', 'saved', '--mode', 'auto']
        signal.signal(signal.SIGINT, lambda *_: Path(f'{role}.interrupted').touch())
    path = sys.argv[8]
    Path('channel').write_text(path)
    with socket.socket(socket.AF_UNIX) as conn:
        conn.connect(path)
        if case in ('handoff', 'headless-handoff') or (interrupt_case and role == 'engine'):
            conn.sendall(HANDOFF)
            with conn.makefile() as incoming:
                assert json.loads(incoming.readline()) == {'accepted': True}
            Path('handoff-acked').touch()
        if interrupt_case:
            if role == 'replacement':
                Path('replacement-ready').touch()
            # Keep the actual engine and socket alive until the driver allows exit.
            # In the stalled case only the supervisor should end this generation.
            while not Path(f'{role}.release').exists():
                time.sleep(0.01)
            Path(f'{role}.finished').touch()
        elif case in ('handoff', 'headless-handoff'):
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
        interrupt_case = case.startswith('interrupt-')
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
            if case != 'headless-handoff' and not interrupt_case:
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
                    if interrupt_case:
                        wait_for_marker(root, 'handoff-acked', process)
                        target = 'engine'
                        if case != 'interrupt-before':
                            (root / 'engine.release').touch()
                            wait_for_marker(root, 'replacement-ready', process)
                            self.assertTrue((root / 'engine.finished').exists())
                            target = 'replacement'
                        process.send_signal(signal.SIGINT if target == 'engine' else signal.SIGTERM)
                        # Only the wrapper was signaled. Its forwarded SIGINT
                        # witnesses observation, not just OS delivery.
                        wait_for_marker(root, f'{target}.interrupted', process)
                        self.assertFalse((root / f'{target}.finished').exists())
                        if case != 'interrupt-after-stalled':
                            (root / f'{target}.release').touch()
                    try:
                        code = process.wait(timeout=8 if interrupt_case else 13)
                        finished = True
                    except subprocess.TimeoutExpired:
                        log.seek(0)
                        self.fail(f'{case} did not finish: {log.read()}')
                    log.seek(0)
                    transcript = log.read()
                    self.assertEqual(code, status, transcript)
                    self.assertIn(diagnostic, transcript)
                    self.assertEqual(list((root / 's').iterdir()), [])
                    roles = ['engine']
                    if interrupt_case:
                        if target == 'replacement':
                            roles.append(target)
                        self.assertEqual((root / f'{target}.finished').exists(),
                                         case != 'interrupt-after-stalled', transcript)
                    elif case != 'headless-handoff':
                        roles.append('tui')
                    self.assertEqual({p.stem for p in root.glob('*.starts')}, set(roles), transcript)
                    for role in roles:
                        pid = int((root / f'{role}.pid').read_text())
                        attempts = (root / f'{role}.starts').read_text()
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
                        try:
                            os.killpg(process.pid, signal.SIGKILL)
                        except ProcessLookupError:
                            pass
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

    def test_signal_observed_during_handoff_vetoes_replacement(self):
        self.run_case('interrupt-before', 'interrupted')

    def test_signal_after_commit_reaches_replacement(self):
        self.run_case('interrupt-after', 'terminated')

    def test_signal_after_commit_cannot_leave_replacement_running(self):
        self.run_case('interrupt-after-stalled', 'terminated')

    def test_idle_generation_has_no_deadline_but_signal_tears_down(self):
        self.run_case('idle', 'terminated')


if __name__ == '__main__':
    if len(sys.argv) > 1 and sys.argv[1] in ('engine', 'tui'):
        fixture(sys.argv[1])
    else:
        unittest.main()
