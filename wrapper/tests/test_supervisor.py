# Installed wrapper against a mock engine/terminal; no Lua, PTY, or network.
import errno
import os
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path


WAIT = 5
DIAGNOSTIC = b'engine diagnostic: \xff\n'
HANDOFF = b'{"next_session":{"resume":"saved","permission_mode":"auto","request_id":"switch"}}\n'


def wait_file(path):
    until = time.monotonic() + WAIT
    while not path.exists():
        assert time.monotonic() < until, f'missing {path}'
        time.sleep(0.01)


def mock_engine(argv):
    executor, role, revision, identity, config, data, sep, channel_flag, channel, *args = argv
    data = Path(data)
    assert executor == str(Path(identity).with_name('nefor-lua-executor'))
    assert identity == str(Path(executor).with_name('nefor-engine'))
    assert role == '--private-executor-child-v1' and len(revision) in (40, 64)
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
        assert request == 'switch' and args == ['--resume', 'saved', '--mode', 'auto']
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
    if case == 'pending':
        # A first-launch install: the engine has not opened the channel yet.
        (data / 'socket-closed').touch()
        signal.pause()
        raise AssertionError('mock engine woke without a hard stop')
    if case == 'early':
        wait_file(data / 'attach')
    with socket.socket(socket.AF_UNIX) as peer:
        peer.settimeout(WAIT)
        peer.connect(channel)
        if case in ('early', 'attached'):
            assert args == ['--frontend', 'cli', '--prompt', 'line one\nline two']
            assert sys.stdin.read() == 'human stdin\n'
            (data / 'attached').touch()
            with peer.makefile('rb') as lines:
                assert lines.readline() == b'{"kind":"interrupt"}\n'
            (data / 'interrupt').touch()
            wait_file(data / 'check-one')
            peer.setblocking(False)
            try:
                assert not peer.recv(1), 'second interrupt reached the engine'
                raise AssertionError('wrapper closed the socket before engine exit')
            except BlockingIOError:
                pass
            return 130
        peer.sendall(b'{"event":{"text":"display"}}\n')
        wait_file(data / 'terminal-ready')
        if case != 'eof' and not request:
            peer.sendall(HANDOFF)
            with peer.makefile('rb') as lines:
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


def mock_terminal():
    data = Path(os.environ['NEFOR_DATA_DIR'])
    ready = data / 'terminal-ready'
    assert not ready.exists(), 'wrapper started a second terminal'
    assert sys.stdin.buffer.readline() == b'{"event":{"text":"display"}}\n'
    ready.touch()
    for _ in sys.stdin.buffer:
        pass
    (data / 'terminal-closed').touch()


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
    shutil.copy2(binary, root / 'nefor')
    for name in ('nefor-engine', 'nefor-tui'):
        stub = root / name
        stub.write_text('#!/bin/sh\nexec ' + shlex.join([sys.executable, __file__, name]) + ' "$@"\n')
        stub.chmod(0o755)
    # The wrapper passes the resolved executable name down the private argv.
    executor = root / 'nefor-lua-executor'
    executor.write_text('#!/bin/sh\nexit 0\n')
    executor.chmod(0o755)
    env = {key: os.environ[key] for key in ('PATH', 'TMPDIR') if key in os.environ}
    fd = os.open(config / 'init.lua', os.O_RDONLY)
    high_fd = os.dup2(fd, 63, inheritable=True)
    os.close(fd)
    env['FIXTURE_FD'] = str(high_fd)
    cli = case in ('early', 'attached')
    argv = [root / 'nefor', '--config', config, '--data-dir', data]
    if cli:
        argv += ['run', '--frontend', 'cli', '--prompt', 'line one\nline two']
    try:
        proc = subprocess.Popen(argv, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, pass_fds=(high_fd,))
    finally:
        os.close(high_fd)
    try:
        proc.stdin.write(b'human stdin\n')
        proc.stdin.close()
        proc.stdin = None
        wait_file(data / 'engine.pid')
        if cli:
            if case == 'attached':
                wait_file(data / 'attached')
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
            assert not (data / 'terminal-closed').exists()
            assert not (data / 'replaced').exists()
            if case == 'eof':
                proc.terminate()
            (data / 'allow-exit').touch()
            expected = {'eof': 143, 'switch': 0, 'failed': 17, 'signal': 137}[case]
        out, err = proc.communicate(timeout=WAIT)
        assert proc.returncode == expected, (case, proc.returncode, out, err)
        assert (data / 'replaced').exists() == (case == 'switch')
        assert (data / 'terminal-closed').exists() == (not cli and case != 'pending')
        if expected in (17, 137, 143):
            assert b'engine exited with' in err and b'nefor.log' in err, err
        if case == 'pending':
            assert err.partition(b'for details\n')[2] == DIAGNOSTIC, err
        else:
            assert DIAGNOSTIC not in err, err
    finally:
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
    if sys.argv[1] == 'nefor-tui':
        mock_terminal()
    else:
        binary = Path(sys.argv[1]).resolve()
        Path('tmp').mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir='tmp') as tmp:
            root = Path(tmp).resolve()
            for case in ('early', 'attached', 'switch', 'failed', 'signal', 'eof', 'pending'):
                run_case(binary, root / case, case)
