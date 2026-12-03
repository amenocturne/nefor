#!/usr/bin/env python3
# Run against a fresh source-opted-in stock installation, in an offline sandbox.
import argparse
import errno
import fcntl
import json
import os
from pathlib import Path
import select
import signal
import struct
import subprocess
import termios
import time

REPO = Path(__file__).resolve().parents[2]
PROMPT = b'Start the example'
ANSWER = b'Startup turn answered.'


def descendants(pid):
    rows = subprocess.check_output(['/bin/ps', '-ww', '-axo', 'pid=,ppid=,command='], text=True)
    family = {pid: ''}
    for _ in range(10):
        size = len(family)
        for row in rows.splitlines():
            child, parent, command = row.split(maxsplit=2)
            if int(parent) in family:
                family[int(child)] = command
        if len(family) == size:
            break
    return {p: cmd for p, cmd in family.items() if p != pid}


def check(launcher, root, sig, sandbox):
    root.mkdir()
    (root / 'workspace').mkdir()
    (root / 'sessions').mkdir()
    log = root / 'engine.log'
    # Whitelist the installation environment. No ambient credentials, user
    # config overrides, or provider selection reach the child.
    env = {k: os.environ[k] for k in (
        'HOME', 'PATH', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'TMPDIR',
        'GIT_CONFIG_GLOBAL', 'GIT_CONFIG_NOSYSTEM', 'GIT_TERMINAL_PROMPT',
    ) if k in os.environ}
    env.update(TERM='xterm-256color', NEFOR_LOG_FILE=str(log),
               NEFOR_SESSIONS_DIR=str(root / 'sessions'), NEFOR_DEFAULT_PROVIDER='mock-plugin',
               NEFOR_DEFAULT_MODEL='mock-model', NEFOR_ENABLE_CHATGPT='0',
               NEFOR_ENABLE_OLLAMA='0', NEFOR_ENABLE_OPENROUTER='0',
               NEFOR_MOCK_PROVIDER_SCRIPT=str(REPO / 'tests/flows/F-startup/provider.lua'))
    tmp = Path(env['TMPDIR'])
    before = set(tmp.glob('nefor-*'))
    master, slave = os.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 36, 150, 0, 0))
    pid = os.fork()
    if pid == 0:
        try:
            os.close(master)
            os.setsid()
            fcntl.ioctl(slave, termios.TIOCSCTTY, 0)
            os.tcsetpgrp(slave, os.getpgrp())
            for fd in (0, 1, 2):
                os.dup2(slave, fd)
            os.close(slave)
            os.chdir(root / 'workspace')
            argv = [*sandbox, launcher]
            os.execve(argv[0], argv, env)
        finally:
            os._exit(127)

    output = bytearray()
    children = {}
    reaped = False

    def pump():
        if select.select([master], [], [], 0.05)[0]:
            try:
                output.extend(os.read(master, 65536))
            except OSError as error:
                if error.errno != errno.EIO:
                    raise

    def wait_text(text):
        start = time.monotonic()
        while text not in output:
            assert time.monotonic() - start < 15, f'missing PTY text {text!r}'
            pump()

    try:
        wait_text(b'SAFE')
        os.write(master, b'\x1b[200~' + PROMPT + b'\x1b[201~\r')
        wait_text(ANSWER)
        children = descendants(pid)
        (root / 'children.json').write_text(json.dumps(children, indent=2))
        assert any('nefor-engine' in cmd and 'run --channel' in cmd for cmd in children.values()), children
        assert any('mock-plugin --script' in cmd for cmd in children.values()), children
        assert any('nefor-tui --private-channel' in cmd for cmd in children.values()), children
        sockets = set(tmp.glob('nefor-*/channel')) - {d / 'channel' for d in before}
        assert len(sockets) == 1, sockets

        os.kill(pid, sig)  # Deliberately target only the wrapper, not the foreground group.
        deadline = time.monotonic() + 13
        while time.monotonic() < deadline:
            pump()
            waited, status = os.waitpid(pid, os.WNOHANG)
            if waited:
                reaped = True
                break
        assert reaped, 'wrapper did not exit within its teardown bounds'
        pump()
        transcript = log.read_text()
        reason = b'interrupted' if sig == signal.SIGINT else b'terminated'
        assert os.waitstatus_to_exitcode(status) == 1 and reason in output
        assert transcript.count(' nefor starting config_dir=') == 1, 'unexpected replacement'
        assert transcript.count('ctrl_c received; reporting interrupt to composition') == 1, 'engine never observed cooperative interrupt'
        assert 'broker stopped stop_reason=Shutdown' in transcript, 'broker did not finish shutdown'
        rows = [p.read_bytes() for p in (root / 'sessions').glob('*.jsonl')]
        assert any(ANSWER in row and row.endswith(b'\n') for row in rows), 'no persisted mock answer'
        for child in children:
            try:
                os.kill(child, 0)
            except ProcessLookupError:
                continue
            raise AssertionError(f'owned descendant PID {child} still exists')
        assert set(tmp.glob('nefor-*')) == before, 'private channel left behind'
        # Darwin revokes the slave when its controlling session leader exits.
        # Observe the TUI's terminal restore writes on the master instead.
        for mode in (b'1049', b'2004'):
            assert b'\x1b[?' + mode + b'h' in output, f'terminal mode {mode!r} not entered'
            assert b'\x1b[?' + mode + b'l' in output, f'terminal mode {mode!r} not restored'
    finally:
        if not reaped:
            children.update(descendants(pid))
        # Clean observed fixture children even on the intentionally red run.
        current = descendants(pid) if not reaped else {}
        for child, cmd in children.items():
            seen = subprocess.run(['/bin/ps', '-ww', '-p', str(child), '-o', 'command='],
                                  capture_output=True, text=True, check=False).stdout.strip()
            if child in current or seen == cmd:
                try:
                    os.kill(child, signal.SIGKILL)
                except ProcessLookupError:
                    pass
        if not reaped:
            os.kill(pid, signal.SIGKILL)
            os.waitpid(pid, 0)
        os.close(slave)
        os.close(master)
        (root / 'terminal.log').write_bytes(output)
    print(f'{sig.name}: broker shutdown, persisted answer, no replacement, PIDs/socket/terminal clean')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description='Test wrapper-directed signals against an offline stock install.')
    parser.add_argument('launcher', type=lambda p: os.path.abspath(p))
    parser.add_argument('artifacts', type=lambda p: Path(p).absolute())
    parser.add_argument('--signal', choices=['SIGINT', 'SIGTERM'], action='append')
    parser.add_argument('--sandbox-profile', type=Path, required=True)
    parser.add_argument('--sandbox-root', type=Path, required=True)
    args = parser.parse_args()
    sandbox = ['/usr/bin/sandbox-exec', '-D', f'W={args.sandbox_root}', '-f', str(args.sandbox_profile)]
    assert Path(args.launcher).is_symlink(), 'expected an installed public entry symlink'
    for name in args.signal or ['SIGINT', 'SIGTERM']:
        check(args.launcher, args.artifacts / name, signal.Signals[name], sandbox)
