"""Detached supervisor: every ending after executor loss parks the open terminal.

Fake engine and terminal children, no provider. Each case ends a generation in a
way that used to exit the wrapper under the terminal; the terminal must instead
receive one executor-loss report carrying the wrapper's own observation.
"""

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


REPORT_ENV = 'NEFOR_PRIVATE_EXECUTOR_REPORT'
RECOVERABLE = {
    'selected_status': None, 'host_finished': False, 'wait': {'exit': 29},
    'drain': 'completed', 'settlement': 'no_outstanding', 'persistence': 'not_requested',
}
UNCONFIRMED = dict(RECOVERABLE, wait={'exit': 0}, host_finished=True, selected_status=0,
                   settlement='unresolved')
REQUEST = {'resume': 'saved', 'permission_mode': 'safe', 'request_id': 'explicit'}


def write_report(status):
    with open(os.environ[REPORT_ENV], 'w') as out:
        out.write(json.dumps(status) + '\n')


def engine():
    case = os.environ['CASE']
    argv = sys.argv[2:]
    channel = argv[argv.index('--channel') + 1]
    replacement = '--resume' in argv
    with Path('engine.starts').open('a') as out:
        print(json.dumps(argv[argv.index('--channel') + 2:]), file=out)
    if replacement:
        # A replacement that fails before any connector connects.
        assert case == 'failed-replacement', case
        sys.exit(1)
    conn = socket.socket(socket.AF_UNIX)
    conn.connect(channel)
    if case == 'unconfirmed-handoff':
        conn.sendall(json.dumps({'next_session': {'permission_mode': 'auto'}}).encode() + b'\n')
        with conn.makefile() as incoming:
            assert json.loads(incoming.readline()) == {'accepted': True}
        write_report(UNCONFIRMED)
        sys.exit(0)
    write_report(RECOVERABLE)
    if case == 'held-channel':
        # A surviving peer keeps the channel open past the broker's forced teardown.
        holder = os.fork()
        if holder == 0:
            Path('holder.pid').write_text(str(os.getpid()))
            time.sleep(30)
            os._exit(0)
    sys.exit(19)


def terminal():
    case = os.environ['CASE']
    losses = []
    for line in sys.stdin:
        frame = json.loads(line)
        if 'executor_lost' not in frame:
            continue
        loss = frame['executor_lost']
        losses.append(loss)
        with Path('losses.jsonl').open('a') as out:
            print(json.dumps(loss), file=out)
        if case == 'failed-replacement' and len(losses) == 1:
            assert loss['can_recover'] is True, loss
            print(json.dumps({'generation': loss['generation'], 'recover_session': REQUEST}),
                  flush=True)
            continue
        return  # the person quits from the parked report


class LossParking(unittest.TestCase):
    def run_case(self, case):
        (REPO / 'tmp').mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(prefix='parking-', dir=REPO / 'tmp') as tmp:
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
            args = [DEBUG / 'nefor-wrapper', '--detached', 'data', 'config', 'script.lua']
            env = dict(os.environ, CASE=case, TMPDIR='s', PYTHONDONTWRITEBYTECODE='1')
            with (root / 'log').open('w+') as log:
                process = subprocess.Popen(args, cwd=root, env=env, stdin=subprocess.DEVNULL,
                                           stdout=log, stderr=log, start_new_session=True)
                try:
                    code = process.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait(timeout=3)
                    log.seek(0)
                    self.fail(f'{case} did not finish: {log.read()}')
                finally:
                    holder = root / 'holder.pid'
                    if holder.exists():
                        try:
                            os.kill(int(holder.read_text()), signal.SIGKILL)
                        except ProcessLookupError:
                            pass
                log.seek(0)
                transcript = log.read()
            self.assertEqual(code, 0, transcript)
            losses = [json.loads(line) for line in (root / 'losses.jsonl').read_text().splitlines()]
            starts = [json.loads(line) for line in (root / 'engine.starts').read_text().splitlines()]
            return losses, starts, transcript

    def test_channel_held_past_forced_teardown_parks_with_report(self):
        losses, starts, _ = self.run_case('held-channel')
        self.assertEqual(len(losses), 1)
        self.assertIn('timed out draining private engine generation', losses[0]['wrapper_error'])
        self.assertEqual(losses[0]['status'], RECOVERABLE)
        self.assertEqual(len(starts), 1)

    def test_replacement_failing_before_connect_parks_again(self):
        losses, starts, _ = self.run_case('failed-replacement')
        self.assertEqual(len(losses), 2, losses)
        self.assertIsNone(losses[0]['wrapper_error'])
        self.assertIn('private engine exited with', losses[1]['wrapper_error'])
        self.assertFalse(losses[1]['can_recover'])
        self.assertEqual(starts, [[], ['--resume', 'saved', '--mode', 'safe']])

    def test_unconfirmed_handoff_parks_instead_of_exiting(self):
        losses, starts, _ = self.run_case('unconfirmed-handoff')
        self.assertEqual(len(losses), 1)
        self.assertIn('did not confirm the requested handoff shutdown', losses[0]['wrapper_error'])
        self.assertEqual(losses[0]['status'], UNCONFIRMED)
        self.assertEqual(len(starts), 1, 'no replacement for an unconfirmed handoff')


if __name__ == '__main__':
    if len(sys.argv) > 1 and sys.argv[1] == 'engine':
        engine()
    elif len(sys.argv) > 1 and sys.argv[1] == 'tui':
        terminal()
    else:
        unittest.main()
