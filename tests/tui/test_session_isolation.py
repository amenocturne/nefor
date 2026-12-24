"""Synthetic Unix process tests; never start Cargo, Bun, or the product."""

import errno
import fcntl
import json
import os
from pathlib import Path
import runpy
import select
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import termios
import time
from types import SimpleNamespace
from unittest.mock import patch


REPO = Path(__file__).resolve().parents[2]
PYTHON = [sys.executable, '-I', '-S']
LAUNCHER = REPO / 'tools/run-test-detached.py'
BOUND = 10
CHECK = """
import errno, os, sys
assert not any(os.isatty(fd) for fd in (0, 1, 2))
assert os.read(0, 1) == b''
try:
    os.close(os.open('/dev/tty', os.O_RDWR | os.O_NOCTTY))
except OSError as error:
    assert error.errno in (errno.ENXIO, errno.ENODEV), error
else:
    raise AssertionError('controlling tty is accessible')
"""
TOPOLOGY = "print(os.getpid(), os.getppid(), os.getsid(0), os.getpgrp(), flush=True)"


def launch(mode, *args):
    return [*PYTHON, str(LAUNCHER), mode, *args]


def code(source, *args):
    return [*PYTHON, '-c', source, *map(str, args)]


def command(argv, **kwargs):
    return subprocess.run(argv, stdin=subprocess.DEVNULL, capture_output=True,
                          timeout=BOUND, **kwargs)


def assert_ok(result):
    assert result.returncode == 0, result


def tty_parent():
    master, slave = os.openpty()
    signal.signal(signal.SIGHUP, signal.SIG_IGN)
    try:
        fcntl.ioctl(slave, termios.TIOCSCTTY, 0)
        foreground = os.tcgetpgrp(slave)
        # Positive control: redirecting all stdio alone doesn't hide /dev/tty.
        assert_ok(command(code("import os; f=os.open('/dev/tty', os.O_RDWR); "
                               "assert os.tcgetpgrp(f)==os.getpgrp()")))
        refused = command(launch('require-isolated', '--', '/usr/bin/true'))
        assert refused.returncode != 0 and b'controlling terminal' in refused.stderr, refused
        with os.fdopen(fcntl.fcntl(slave, fcntl.F_DUPFD, 64), 'rb') as inherited:
            probe = CHECK + """
assert os.getsid(0) == os.getpgrp() == os.getpid() != int(sys.argv[1])
try:
    os.fstat(int(sys.argv[2]))
except OSError as error:
    assert error.errno == errno.EBADF
else:
    raise AssertionError('inherited terminal fd survived')
print('isolated stdout')
print('isolated stderr', file=sys.stderr)
sys.exit(37)
"""
            result = subprocess.run(
                launch('guard', '--', *code(probe, os.getsid(0), inherited.fileno())),
                stdin=slave, stdout=slave, stderr=slave,
                pass_fds=(inherited.fileno(),), timeout=BOUND,
            )
        assert os.tcgetpgrp(slave) == foreground == os.getpgrp()
        os.set_blocking(master, False)
        output = bytearray()
        while True:
            try:
                chunk = os.read(master, 4096)
            except BlockingIOError:
                break
            if not chunk:
                break
            output += chunk
        assert result.returncode == 37 and sorted(output.splitlines()) == [
            b'isolated stderr', b'isolated stdout'], (result.returncode, output)
    finally:
        os.close(master)
        os.close(slave)


def reuse():
    direct = command(launch('guard', '--', *code(CHECK + TOPOLOGY)))
    assert_ok(direct)
    _, parent, sid, group = map(int, direct.stdout.split())
    assert (parent, sid, group) == (os.getpid(), os.getsid(0), os.getpgrp()), direct
    nested = command(launch('own', '--', *code(
        'import os, sys\n' + TOPOLOGY + '\nos.execv(sys.argv[1], sys.argv[1:])',
        *launch('guard', '--', *launch('require-isolated', '--', *code(CHECK + TOPOLOGY))),
    )))
    assert_ok(nested)
    before, after = nested.stdout.splitlines()
    assert before == after, nested
    pid, _, sid, group = map(int, after.split())
    assert pid == sid == group != os.getsid(0), nested


def read_line(pipe):
    assert select.select([pipe], [], [], BOUND)[0], 'fixture did not become ready'
    line = pipe.readline()
    assert line, 'fixture exited before readiness'
    return line


def absent(pid):
    end = time.monotonic() + 2
    while True:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return
        assert time.monotonic() < end, f'fixture PID {pid} survived'
        time.sleep(0.02)


def cancel(ignore):
    fixture = CHECK + """
import signal
signal.alarm(8)  # Independent fixture cleanup even if its owner regresses.
reader, writer = os.pipe()
descendant = os.fork()
if descendant == 0:
    signal.alarm(8)
    os.close(reader)
    def descendant_term(*_):
        os.write(2, b'descendant TERM received\\n')
        os._exit(0)
    signal.signal(signal.SIGTERM, descendant_term)
    os.write(writer, b'y')
    while True:
        signal.pause()
os.close(writer)
assert os.read(reader, 1) == b'y'
def term(*_):
    os.waitpid(descendant, 0)
    os.write(2, b'TERM received\\n')
    if sys.argv[1] == 'exit':
        sys.exit(41)
signal.signal(signal.SIGTERM, term)
""" + TOPOLOGY + '\nwhile True: signal.pause()'
    argv = launch('own', '--kill-after', '0.2', '--', *code(fixture, 'ignore' if ignore else 'exit'))
    with subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE) as owner:
        try:
            pid, parent, sid, group = map(int, read_line(owner.stdout).split())
            assert pid == sid == group and owner.pid == parent
            owner.send_signal(signal.SIGTERM)
            out, err = owner.communicate(timeout=4)
            assert (out, err, owner.returncode) == (
                b'', b'descendant TERM received\nTERM received\n', 143,
            ), (out, err, owner.returncode)
            absent(pid)
        finally:
            if owner.poll() is None:
                owner.terminate()
                owner.wait(timeout=BOUND)


def delayed_membership():
    owner = runpy.run_path(str(LAUNCHER))['kill_and_sweep']
    pid = 123
    clock = SimpleNamespace(now=0)

    def sleep(seconds):
        clock.now += seconds

    # The first KILL's snapshot missed a late fork. Success needs a later
    # KILL and a new observation, not the direct leader exit or EOF alone.
    observations = iter([(pid, 456), (pid,)])
    signals = []
    with patch.dict(owner.__globals__,
                    time=SimpleNamespace(monotonic=lambda: clock.now, sleep=sleep),
                    darwin_group_members=lambda group: next(observations),
                    group_signal=lambda group, sig: signals.append((group, sig))):
        assert owner(pid, lambda: True, 1)
        assert signals == [(pid, signal.SIGKILL)] * 2, signals


def same_group_closed_sender(mode):
    fixture = CHECK + """
import signal
reader, writer = os.pipe()
child = os.fork()
if child == 0:
    signal.alarm(8)  # Independent bound; must not be used to pass this test.
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    os.close(reader)
    os.close(1)
    os.close(2)
    os.write(writer, b'y')
    os.close(writer)
    while True:
        signal.pause()
os.close(writer)
assert os.read(reader, 1) == b'y'
assert os.getpgid(child) == os.getpid() == os.getpgrp()
import runpy
members = runpy.run_path(sys.argv[1])['darwin_group_members'](os.getpgrp())
assert set(members) == {os.getpid(), child}, members
print(child, flush=True)
"""
    args = ['own', '--', *code(fixture, LAUNCHER)]
    if mode == 'success':
        argv = launch(*args)
    else:
        # Fail only the membership observation; all signal delivery, pipe EOF,
        # and reaping are real. Even successful command exit is not evidence.
        argv = code("""
import runpy, sys
mode, *sys.argv = sys.argv[1:]
main = runpy.run_path(sys.argv[0])['main']
if mode == 'unknown':
    main.__globals__['darwin_group_members'] = lambda pgid: None
else:
    # Fail supervision only after the real watched leader has exited (and
    # therefore the real nonleader has been created and announced).
    class BrokenWatch(main.__globals__['ChildExit']):
        def ready(self):
            if not self.exited and super().ready():
                raise RuntimeError('injected supervision failure')
            return self.exited
    main.__globals__['ChildExit'] = BrokenWatch
sys.exit(main())
""", mode, LAUNCHER, *args)
    result = command(argv)
    sender = int(result.stdout)
    absent(sender)
    if mode == 'success':
        assert_ok(result)
        assert result.stderr == b'', result
    elif mode == 'exception':
        assert result.returncode != 0, result
        assert b'injected supervision failure' in result.stderr, result
        assert b'group cleanup incomplete' not in result.stderr, result
    else:
        assert result.returncode == 125, result
        assert b'group cleanup incomplete' in result.stderr, result
        assert b'capture incomplete' not in result.stderr, result


def cutoff(root):
    fixture = CHECK + """
import signal, time
from pathlib import Path
release, done = map(Path, sys.argv[1:])
read_fd, write_fd = os.pipe()
if os.fork() == 0:
    os.close(read_fd)
    os.setsid()  # A pre-existing independent writer, not the owner's group.
    signal.alarm(8)
    os.write(write_fd, b'y')
    while not release.exists():
        time.sleep(0.02)
    os.close(1)
    os.close(2)
    done.touch()
    os._exit(0)
os.close(write_fd)
assert os.read(read_fd, 1) == b'y'
print('stdout before cutoff', flush=True)
print('stderr before cutoff', file=sys.stderr, flush=True)
sys.exit(37)
"""
    release, done = root / 'release', root / 'done'
    try:
        result = command(launch('own', '--', *code(fixture, release, done)))
        assert result.returncode == 37 and result.stdout == b'stdout before cutoff\n', result
        assert result.stderr == b'stderr before cutoff\ntest launcher: capture incomplete (stdout, stderr)\n', result
        assert not done.exists()
    finally:
        release.touch()
        end = time.monotonic() + 2
        while not done.exists() and time.monotonic() < end:
            time.sleep(0.02)
        assert done.exists(), 'independent writer did not close its own descriptors'


def just_graph(root, just):
    # Use the actual Just graph with only synthetic leaf programs on PATH.
    for directory in ('tools', 'tests/tui', 'bin', 'engine/src', 'engine/private'):
        (root / directory).mkdir(parents=True)
    shutil.copyfile(REPO / 'justfile', root / 'justfile')
    shutil.copytree(REPO / 'just', root / 'just')
    for script in (REPO / 'tools/check-engine-boundary.ts', REPO / 'tools/test-fast.ts'):
        shutil.copyfile(script, root / 'tools' / script.name)
    shutil.copyfile(LAUNCHER, root / 'tools/run-test-detached.py')
    probe = CHECK + """
import json
print(json.dumps([os.getsid(0), os.getpgrp(), os.path.basename(sys.argv[0]), sys.argv[1:]]))
"""
    for name in ('bin/cargo', 'bin/bun', 'tools/check-test-lanes.sh', 'tools/run-tui-scenarios.sh'):
        path = root / name
        path.write_text(f'#!/bin/sh\nexec {shlex.join(PYTHON)} -c '
                        f'{shlex.quote(probe.replace("sys.argv[0]", repr(name)))} "$@"\n')
        path.chmod(0o700)
    bun = root / 'bin/bun'
    dispatch = f'''#!/bin/sh
case "$2" in
    tools/check-engine-boundary.ts|tools/test-fast.ts) exec {shlex.quote(shutil.which('bun'))} "$@" ;;
esac
'''
    bun.write_text(dispatch + bun.read_text())
    (root / 'tests/tui/test_session_isolation.py').write_text(probe)
    env = dict(os.environ, PATH=f'{root / "bin"}:/usr/bin:/bin')
    # `just lint lua` runs ast-grep through it.
    uvx = root / 'bin/uvx'
    uvx.write_text('#!/bin/sh\n')
    uvx.chmod(0o700)
    # Keep the real launcher in every recipe, but reuse the interpreter uv
    # already selected instead of resolving Python again for every leaf.
    uv = root / 'bin/uv'
    uv.write_text('''#!/bin/sh
[ "$1 $2 $3 $4 $5" = "run --offline --no-project --no-python-downloads python" ] || exit 2
shift 5
exec "$UV_PYTHON" "$@"
''')
    uv.chmod(0o700)
    for mode in ('guard', 'require-isolated'):
        # Model enter.sh's scrubbed environment and nice, not a propagated owner marker.
        argv = launch('own', '--', *code(
            'import os, sys\n' + TOPOLOGY + '\nos.execv(sys.argv[1], sys.argv[1:])',
            '/usr/bin/env', '-i', *(f'{name}={env[name]}' for name in ('HOME', 'PATH')),
            f'UV_PYTHON={sys.executable}', '/usr/bin/nice', '-n', '15', just, '--no-dotenv',
            f'test_isolation={mode}', 'check::default', 'test::tui-scenarios', 'true',
            'check::flows', 'one', 'two',
        ))
        # Just exits after all recipes finish. Drain both pipes through EOF;
        # on a hang let the owner tear down its group rather than killing it first.
        with subprocess.Popen(argv, cwd=root, stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as owner:
            try:
                output, errors = owner.communicate(timeout=120)
            except subprocess.TimeoutExpired:
                owner.terminate()
                owner.communicate(timeout=BOUND)
                raise
            assert owner.returncode == 0, (mode, owner.returncode, output, errors)
        leader, *leaves = output.splitlines()
        pid, _, sid, group = map(int, leader.split())
        assert pid == sid == group
        rows = [json.loads(leaf) for leaf in leaves]
        assert all((s, g) == (sid, group) for s, g, _, _ in rows), rows
        calls = [(name, args) for _, _, name, args in rows]
        assert len(calls) == 9, calls
        assert calls.count(('cargo', ['build', '--workspace', '--locked', '--lib', '--bins', '--tests'])) == 1, calls
        assert calls.count(('cargo', ['fmt', '--all', '--check'])) == 1, calls
        assert calls.count(('cargo', ['clippy', '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings'])) == 1, calls
        assert calls.count(('check-test-lanes.sh', [])) == 1, calls
        assert calls.count(('bun', ['tools/check-markdown-links.ts'])) == 1, calls
        assert calls.count(('test_session_isolation.py', [just])) == 1, calls
        assert ('bun', ['--no-env-file', 'tests/flows/run.ts', 'one', 'two']) in calls, calls
        assert ('run-tui-scenarios.sh', [str(root), 'true']) in calls, calls


def main():
    # No PTY fixture is allowed to start under a real controlling terminal.
    exec(CHECK)
    if sys.argv[1] == '--tty-parent':
        tty_parent()
        return
    assert_ok(subprocess.run([*PYTHON, __file__, '--tty-parent'], stdin=subprocess.DEVNULL,
                             capture_output=True, start_new_session=True, timeout=BOUND + 3))
    # SIGTERM is ignored by the shell before the exec, so the child resists it from its first
    # instruction and the verdict does not depend on how fast the interpreter starts.
    # 137 alone proves escalation: the alarm would end an unkilled child with 142.
    # The timeout also covers the launcher's own interpreter start before the exec, which
    # took over 0.3 s on CI runners; it runs out beside the checks below.
    expired = subprocess.Popen(launch('own', '--timeout', '5', '--kill-after', '0.2', '--',
                                      '/bin/sh', '-c', 'trap "" TERM; exec "$@"', 'sh', *code(
        'import signal; signal.alarm(8); signal.pause()')), stdin=subprocess.DEVNULL)
    reuse()
    if sys.platform == 'darwin':
        delayed_membership()
        for mode in ('success', 'unknown', 'exception'):
            same_group_closed_sender(mode)
    cancel(False)
    cancel(True)
    scratch = REPO / 'tmp'
    scratch.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='test-isolation.', dir=scratch) as root:
        cutoff(Path(root))
        just_graph(Path(root), sys.argv[1])
    assert expired.wait(timeout=BOUND) == 137, expired.returncode
    print('PASS: controlling-terminal isolation, session reuse, cancellation, group sweep, capture cutoff, Just dedup')


if __name__ == '__main__':
    main()
