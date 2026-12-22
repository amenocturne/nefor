from process_helpers import link_binary, terminal
import json
import termios
import errno
import os
import select
import shlex
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path


WAIT = 5
DIAGNOSTIC = b'engine diagnostic: \xff\n'
HANDOFF = b'{"next_session":{"resume":"saved","request_id":"switch"}}\n'


STUBS = {
    'nefor-engine': shlex.join(['exec', sys.executable, __file__, 'nefor-engine']) + ' "$@"',
    # The wrapper passes the resolved executable name down the private argv.
    'nefor-lua-executor': 'exit 0',
}


def wait_file(path):
    until = time.monotonic() + WAIT
    while not path.exists():
        assert time.monotonic() < until, f'missing {path}'
        time.sleep(0.01)


def mock_engine(argv):
    executor, role, config, data, sep, channel_flag, channel, *args = argv
    data = Path(data)
    assert executor == str(data.with_name('nefor-lua-executor'))
    assert role == '--private-executor-child-v1'
    assert config == str(data.parent / 'config') and (sep, channel_flag) == ('--', '--channel')
    assert os.getpgrp() == os.getpid() != os.getpgid(os.getppid())
    fd = int(os.environ['FIXTURE_FD'])
    try:
        os.fstat(fd)
    except OSError as error:
        assert error.errno == errno.EBADF
    else:
        raise AssertionError(f'engine inherited non-stdio fd {fd}')
    assert list(Path(channel).parent.iterdir()) == [Path(channel)]
    request = os.environ.get('NEFOR_PRIVATE_SESSION_REQUEST_ID')
    if request:
        assert request == 'switch' and args == ['--resume', 'saved', '--mode', 'safe']
        try:
            os.kill(int((data / 'engine.pid').read_text()), 0)
        except ProcessLookupError:
            pass
        else:
            raise AssertionError('replacement started before engine was reaped')
        (data / 'replaced').touch()
    else:
        pid_file = data / 'pid.tmp'
        pid_file.write_text(str(os.getpid()))
        pid_file.rename(data / 'engine.pid')
    case = (data / 'case').read_text()
    if case in ('pending', 'failed'):
        os.write(2, DIAGNOSTIC)
    if case in ('pending', 'int', 'term'):
        # A first-launch install: the engine has not opened the channel yet.
        (data / 'socket-closed').touch()
        signal.pause()
        raise AssertionError('mock engine woke without a hard stop')
    with socket.socket(socket.AF_UNIX) as peer:
        peer.settimeout(WAIT)
        peer.connect(channel)
        if case == 'early':
            (data / 'connected').touch()
            wait_file(data / 'attach')
        if case in ('early', 'attached', 'missing-flush'):
            assert args == ['--exec', '--mode', 'auto']
            assert sys.stdin.read() == ''
            peer.sendall(b'{"type":"ready","session_id":"test"}\n')
            with peer.makefile('rb') as lines:
                if case != 'early':
                    prompt = json.loads(lines.readline())
                    assert prompt['control'] == {'type': 'prompt', 'text': 'line one\nline two'}
                    (data / 'attached').touch()
                assert json.loads(lines.readline()) == {'type': 'shutdown'}
                if case == 'missing-flush':
                    return 0
                (data / 'interrupt').touch()
                wait_file(data / 'check-one')
                peer.sendall(b'{"type":"flushed"}\n')
                assert json.loads(lines.readline()) == {'type': 'flush_received'}
            return 0
        if not request:
            with peer.makefile('rb') as lines:
                # Consume the initial screen size before closing either peer.
                assert json.loads(lines.readline()) == {
                    'input': {'kind': 'resize', 'width': 80, 'height': 24}}
                if case != 'eof':
                    peer.sendall(HANDOFF)
                    assert lines.readline() == b'{"accepted":true}\n'
    if request:
        return 0
    (data / 'socket-closed').touch()
    if case == 'eof':
        signal.pause()
        raise AssertionError('mock engine woke without a hard stop')
    wait_file(data / 'allow-exit')
    if case == 'signal':
        os.kill(os.getpid(), signal.SIGKILL)
    return 17 if case == 'failed' else 0


def run_case(binary, root, case):
    root.mkdir()
    config, data = root / 'config', root / 'data'
    config.mkdir()
    data.mkdir()
    log = data / 'logs/nefor.log'
    log.parent.mkdir()
    log.write_bytes(b'old diagnostic\n')
    (config / 'init.lua').touch()
    (data / 'case').write_text(case)
    link_binary(binary, root / 'nefor')
    for name in STUBS:
        link_binary(root.parent / name, root / name)
    env = {key: os.environ[key] for key in ('PATH', 'TMPDIR') if key in os.environ}
    fd = os.open(config / 'init.lua', os.O_RDONLY)
    high_fd = os.dup2(fd, 63, inheritable=True)
    os.close(fd)
    env['FIXTURE_FD'] = str(high_fd)
    cli = case in ('early', 'attached', 'missing-flush', 'int', 'term')
    argv = [root / 'nefor', '--config', config, '--data-dir', data]
    if cli:
        argv += ['exec', 'line one\nline two']
    master, slave, claim = terminal()
    initial = termios.tcgetattr(master)
    try:
        proc = subprocess.Popen(argv, env=env, stdin=subprocess.PIPE if cli else slave, preexec_fn=None if cli else claim, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, pass_fds=(high_fd,))
    finally:
        os.close(high_fd)
    try:
        if cli:
            proc.stdin.close()
            proc.stdin = None
        wait_file(data / 'engine.pid')
        if case in ('int', 'term'):
            wait_file(data / 'socket-closed')
            proc.send_signal(signal.SIGINT if case == 'int' else signal.SIGTERM)
            expected = 130 if case == 'int' else 143
        elif case == 'missing-flush':
            wait_file(data / 'attached')
            proc.send_signal(signal.SIGINT)
            expected = 1
        elif cli:
            wait_file(data / ('connected' if case == 'early' else 'attached'))
            proc.send_signal(signal.SIGINT)
            (data / 'attach').touch()
            wait_file(data / 'interrupt')
            proc.send_signal(signal.SIGINT)
            (data / 'check-one').touch()
            expected = 130
        elif case == 'pending':
            # Ctrl-C before the TUI is up reaches the wrapper, not a TUI in
            # raw mode; it stops the engine instead of being swallowed.
            wait_file(data / 'socket-closed')
            proc.send_signal(signal.SIGINT)
            expected = 143
        else:
            wait_file(data / 'socket-closed')
            assert proc.poll() is None
            if case != 'pending':
                until = time.monotonic() + WAIT
                while termios.tcgetattr(master)[3] & termios.ICANON:
                    assert time.monotonic() < until, 'screen never entered raw mode'
                    time.sleep(0.01)
            assert not (data / 'replaced').exists()
            if case == 'eof':
                proc.terminate()
            (data / 'allow-exit').touch()
            expected = {'eof': 143, 'switch': 0, 'failed': 17, 'signal': 137}[case]
        until = time.monotonic() + WAIT
        while not cli and proc.poll() is None:
            assert time.monotonic() < until, (case, log.read_bytes())
            if select.select([master], [], [], 0.05)[0]:
                os.read(master.fileno(), 65536)
        out, err = proc.communicate(timeout=WAIT)
        assert proc.returncode == expected, (case, proc.returncode, out, err)
        assert (data / 'replaced').exists() == (case == 'switch')
        assert termios.tcgetattr(master) == initial
        if not cli and expected in (17, 137, 143):
            assert b'engine exited with' in err and b'nefor.log' in err, err
        if case == 'pending':
            assert err.partition(b'for details\n')[2] == DIAGNOSTIC, err
        else:
            assert DIAGNOSTIC not in err, err
    finally:
        master.close()
        slave.close()
        if proc.poll() is None:
            pid_path = data / 'engine.pid'
            if pid_path.exists():
                try:
                    os.kill(int(pid_path.read_text()), signal.SIGKILL)
                except ProcessLookupError:
                    pass
            proc.kill()
            proc.wait(timeout=WAIT)
    print(case, 'passed')


if __name__ == '__main__':
    if sys.argv[1] == 'nefor-engine':
        sys.exit(mock_engine(sys.argv[2:]))
    else:
        binary = Path(sys.argv[1]).resolve()
        Path('tmp').mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir='tmp') as tmp:
            root = Path(tmp).resolve()
            for name, script in STUBS.items():
                (root / name).write_text(f'#!/bin/sh\n[ "$1" = --warm ] && exit\n{script}\n')
                (root / name).chmod(0o755)
                # macOS checks a new executable on its first start, for seconds on a busy
                # machine. Take that out of the cases' own waits.
                subprocess.run([root / name, '--warm'], check=True)
            subprocess.run([binary, '--version'], check=True, stdout=subprocess.DEVNULL)
            for case in ('int', 'term', 'missing-flush', 'early', 'attached', 'switch', 'failed', 'signal', 'eof', 'pending'):
                run_case(binary, root / case, case)
