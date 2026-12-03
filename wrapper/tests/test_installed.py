'''Offline native entry point: actual engine Clap and controlled PTY children.'''

import errno
import hashlib
import json
import os
from pathlib import Path
import pty
import select
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time

from test_next_session import DEBUG, REPO

MARKER = '.nefor-private-tui'
ABI = 'nefor-private-tui/v1\n'
OBSOLETE_CHANNEL = 'NEFOR_PRIVATE_FRONTEND_CHANNEL'
REQUEST = 'NEFOR_PRIVATE_SESSION_REQUEST_ID'
BINARIES = ('nefor-engine', 'nefor-connector', 'nefor-tui', 'tool-gate', 'basic-tools',
            'git-worktree', 'mag-plugin', 'mock-plugin', 'openai-provider', 'chatgpt-provider')


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def fixture(role):
    if role == 'tui':
        assert sys.argv[2:] == ['--private-channel', '--script', 'config/nefor/chat/init.lua',
                                '--lua-root', os.environ['EXPECTED_RUNTIME'] + '/lua']
        assert os.environ['NEFOR_RUNTIME_ROOT'] == os.environ['EXPECTED_RUNTIME']
        assert os.environ['NEFOR_DATA_DIR'] == 'redirected data'
        assert os.environ['NEFOR_CONFIG_DIR'] == 'config/nefor'
        assert REQUEST not in os.environ
        with Path('frontend-started').open('x'):
            pass
        assert json.loads(sys.stdin.readline())['event']['text'] == 'initial'
        assert json.loads(sys.stdin.readline())['event']['text'] == 'replacement'
        print('{"frontend_quit":true}', flush=True)
        assert sys.stdin.read() == ''
        return 0
    args = sys.argv[2:]
    if args[:2] != ['run', '--channel'] or args[2:] == ['ambient']:
        assert 'EXPECT_PRIVATE' not in os.environ, (args, os.environ.get(OBSOLETE_CHANNEL))
        print(json.dumps([os.getpid(), os.getcwd(), list(map(os.fsencode, args)),
                          os.environ.get(OBSOLETE_CHANNEL)],
                         default=lambda b: b.hex()), flush=True)
        if 'SIGNAL' in os.environ:
            os.kill(os.getpid(), signal.SIGTERM)
        if 'PIPE' in os.environ:
            assert os.environ[REQUEST] == 'caller'
            sys.stderr.buffer.write(sys.stdin.buffer.read())
        return 37
    assert 'EXPECT_PRIVATE' in os.environ, args
    assert OBSOLETE_CHANNEL not in os.environ
    path = args[2]
    replacing = REQUEST in os.environ
    if replacing:
        assert args[3:] == ['--resume', 'saved', '--mode', 'auto'], args
        assert os.environ[REQUEST] == 'resume-4'
        assert path != Path('initial-channel').read_text()
    else:
        assert args[3:] == json.loads(os.environ.get("INITIAL", "[]")), args
        assert not Path('frontend-started').exists()
    assert os.environ['NEFOR_DATA_DIR'] == 'redirected data'
    if 'REJECT' in os.environ:
        print('fixture: pin rejected', file=sys.stderr)
        return 2
    with socket.socket(socket.AF_UNIX) as conn, conn.makefile() as incoming:
        conn.connect(path)
        if replacing:
            conn.sendall(b'{"event":{"text":"replacement"}}\n')
            assert json.loads(incoming.readline())['frontend_quit'] is True
        else:
            Path('initial-channel').write_text(path)
            conn.sendall(b'{"event":{"text":"initial"}}\n')
            conn.sendall(b'{"next_session":{"resume":"saved","permission_mode":"auto","request_id":"resume-4"}}\n')
            assert json.loads(incoming.readline())['accepted'] is True
    return 0


def pty_run(command, root, env, redirected=False):
    sys.stdout.flush()
    sys.stderr.flush()
    pid, fd = pty.fork()
    if not pid:
        os.chdir(root)
        if redirected:
            out = os.open('redirected.out', os.O_WRONLY | os.O_CREAT, 0o600)
            os.dup2(out, 1)
            os.close(out)
        os.execve(command[0], command, env)
    transcript = bytearray()
    deadline = time.monotonic() + 10
    reaped = False
    try:
        while time.monotonic() < deadline:
            if select.select([fd], [], [], 0.1)[0]:
                try:
                    transcript.extend(os.read(fd, 65536))
                except OSError as err:
                    if err.errno != errno.EIO:
                        raise
            done, status = os.waitpid(pid, os.WNOHANG)
            if done:
                reaped = True
                return os.waitstatus_to_exitcode(status), bytes(transcript)
        raise AssertionError(f'PTY timed out: {transcript!r}')
    finally:
        if not reaped:
            os.killpg(pid, signal.SIGKILL)
            os.waitpid(pid, 0)
        os.close(fd)


def main(root):
    home = root / 'home A'
    install = home / '.local/share/nefor'
    bin_dir = install / 'bin'
    bin_dir.mkdir(parents=True)
    runtime = install / 'runtime'
    stock = runtime / 'examples/nefor-agent'
    (stock / 'chat').mkdir(parents=True)
    (stock / 'chat/init.lua').touch()
    (runtime / 'lua/core').mkdir(parents=True)
    (runtime / 'lua/core/ncp.lua').touch()
    (stock / MARKER).write_text(ABI)
    config = root / 'config/nefor'
    shutil.copytree(stock, config)
    (root / 's').mkdir()
    launcher = bin_dir / 'nefor'
    shutil.copy2(DEBUG / 'nefor-launcher', launcher)
    public = root / 'public nefor'
    public.symlink_to(launcher)
    engine = bin_dir / 'nefor-engine'
    shutil.copy2(DEBUG / 'nefor', engine)
    env = {'PATH': '/usr/bin:/bin', 'HOME': str(home), 'XDG_CONFIG_HOME': 'config',
           'TMPDIR': 's', 'NEFOR_DATA_DIR': 'redirected data', REQUEST: 'caller',
           'NEFOR_LOG_FILE': 'engine.log', 'NEFOR_CONFIG_DIR': 'poisoned by fixture',
           'PYTHONDONTWRITEBYTECODE': '1'}
    custom = root / 'lua cfg'
    custom.mkdir()
    (custom / 'init.lua').write_text('''
for i, arg in ipairs(nefor.runtime.argv) do print(i .. ':' .. arg) end
if #nefor.runtime.argv == 1 and nefor.runtime.argv[1] == '--prepare-packages' then os.exit(0) end
os.exit(37)
''')

    def run(program, args):
        result = subprocess.run([public, *args], executable=program, env=env, cwd=root, capture_output=True, timeout=10)
        return result.returncode, result.stdout, result.stderr

    prefix = ['--config', 'lua cfg']
    clap_cases = [(['--help'], 0), (['help', 'run'], 0), (['--version'], 0), (['run', '--help'], 0),
                  (['--config='], 2), (['run', b'\xff'], 2), (['run', '--not-an-engine-flag'], 1),
                  ([*prefix, 'run', '--prepare-packages'], 0),
                  ([*prefix, 'run', '--', '--help', '--', ''], 37),
                  (['run', '--config=lua cfg', '--prepare-packages'], 0),
                  ([*prefix, 'run', '--data-dir=opaque root', '--prompt', 'x y', '--data-dir=opaque'], 37),
                  ([*prefix, 'plugin', 'name', '--flag'], 37)]
    for args, status in clap_cases:
        raw = run(engine, args)
        assert run(public, args) == raw and raw[0] == status, (args, raw)
    assert run(public, clap_cases[-2][0])[1] == b'1:--prompt\n2:x y\n3:--data-dir=opaque\n'
    assert run(public, clap_cases[-4][0])[1] == b'1:--help\n2:--\n3:\n'
    print('PASS: real Clap, redirects, prep argv, help/version and opaque tail parity')

    # Use the actual example agent's early pin check. No bootstrap can run with
    # this deliberately wrong pin, and a frontend must not spawn before it.
    shutil.rmtree(stock)
    shutil.copytree(REPO / 'examples/nefor-agent', stock)
    (stock / MARKER).write_text(ABI)
    packages = stock / 'config/packages.lua'
    packages.write_text(packages.read_text().replace(
        'local nefor_commit = nil', 'local nefor_commit = "' + '0' * 40 + '"'))
    shutil.rmtree(config)
    shutil.copytree(stock, config)
    tui = bin_dir / 'nefor-tui'
    tui.write_text('#!/bin/sh\ntouch frontend-started; exit 1\n')
    tui.chmod(0o755)
    del env['NEFOR_CONFIG_DIR']
    code, transcript = pty_run([public], root, env)
    assert code == 2 and b'engine_and_package_differ' in transcript, (code, transcript)
    assert not (root / 'frontend-started').exists()
    print('PASS: real example agent pin rejection before any frontend or bootstrap')

    # Keep the actual M6 init and package host bytes. Stamp only packages.lua,
    # as the source installer does, and seed both caches without Git/network.
    commit = subprocess.check_output([engine, '--version'], text=True).strip().split()[-1].removeprefix('commit-g')
    shutil.copy2(REPO / 'examples/nefor-agent/config/packages.lua', packages)
    stamper = REPO / 'tools/stamp-example-packages.sh'
    for args in ([packages, commit], ['--check', packages, engine], ['--user-install', packages]):
        subprocess.run([stamper, *args], env=env, cwd=root, check=True, timeout=10)
    shutil.rmtree(config)
    shutil.copytree(stock, config)
    data = root / 'redirected data'
    rel_runtime = f'redirected data/packages/nefor/commit-{commit}'
    selected = root / rel_runtime
    for asset in ('lua', 'plugins', 'mag'):
        shutil.copytree(REPO / asset, selected / asset)
        shutil.copytree(REPO / asset, runtime / asset, dirs_exist_ok=True)
    loader = data / f'package-loader/commit-{commit}/package-loader/load.lua'
    loader.parent.mkdir(parents=True)
    shutil.copy2(REPO / 'package-loader/load.lua', loader)
    (data / 'packages/da/tag-v0%2e3%2e0/bin').mkdir(parents=True)
    # Missing first plugin is an intentional pre-spawn diagnostic. This
    # observes the actual example agent resolver, not a reconstruction in Python.
    home_b = root / 'home B'
    (home_b / '.local/share/nefor/bin').mkdir(parents=True)
    wrong_home = {**env, 'HOME': str(home_b)}
    for chosen in (env, wrong_home):
        code, transcript = pty_run([public, "run"], root, chosen)
        assert code == 2 and f'{chosen["HOME"]}/.local/share/nefor/bin/tool-gate'.encode() in transcript, (code, transcript)
    print('PASS: real M6 example agent reads the stamped, preseeded package shape and resolves both HOME plugin roots')

    for binary, role in [(engine, 'engine'), (bin_dir / 'nefor-tui', 'tui')]:
        binary.unlink(missing_ok=True)
        binary.write_text('#!/bin/sh\nexec ' + shlex.join([sys.executable, __file__, role]) + ' "$@"\n')
        binary.chmod(0o755)
    argv = [b'run', b'--', b' $;\xff', b'']
    raw_env = {**env, OBSOLETE_CHANNEL: 's/not-the-launcher-channel'}
    with subprocess.Popen([public, *argv], env={**raw_env, 'PIPE': '1'}, cwd=root,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
        out, err = child.communicate(b'stdin\x00\xff', timeout=10)
        assert json.loads(out) == [child.pid, str(root), [a.hex() for a in argv], raw_env[OBSOLETE_CHANNEL]]
        assert err == b'stdin\x00\xff' and child.returncode == 37
    assert subprocess.run([public, 'run'], env={**env, 'SIGNAL': '1'}, cwd=root,
                          capture_output=True, timeout=10).returncode == -signal.SIGTERM
    print('PASS: exec PID, cwd, environment, byte argv/stdio, exit')

    for name in set(BINARIES) - {'nefor-engine', 'nefor-tui'}:
        path = bin_dir / name
        path.write_text('#!/bin/sh\nexit 99\n')
        path.chmod(0o755)
    descriptor = install / '.nefor-private-install.json'
    identity = {
        'schema': 'nefor-private-source/argv-v1', 'commit': commit,
        'binaries': {name: digest(bin_dir / name) for name in BINARIES},
        'init_sha256': digest(stock / 'init.lua'),
        'packages_sha256': digest(packages),
        'package_host_sha256': digest(stock / 'config/package_host.lua'),
        'loader_sha256': digest(loader),
    }
    descriptor.write_text(json.dumps(identity))
    descriptor.chmod(0o444)
    code, transcript = pty_run([public], root, wrong_home)
    assert code == 37 and json.loads(transcript)[2:] == [[], None], (code, transcript)

    # An incidental distribution-shaped directory used to take precedence
    # over source even though the example agent still resolved the HOME A install.
    decoy = install / 'share/nefor/runtime'
    (decoy / 'examples').mkdir(parents=True)
    shutil.copytree(stock, decoy / 'examples/nefor-agent')
    shutil.copytree(runtime / 'lua', decoy / 'lua')
    (decoy.parent / 'plugins').mkdir()
    trap = decoy.parent / 'plugins/nefor-tui'
    trap.write_text('#!/bin/sh\necho decoy-tui >&2; exit 99\n')
    trap.chmod(0o755)
    private_env = {**env, 'EXPECT_PRIVATE': '1', 'EXPECTED_RUNTIME': rel_runtime}
    code, transcript = pty_run([public], root, private_env)
    assert (code, transcript) == (0, b''), (code, transcript)
    (root / 'frontend-started').unlink()

    for args in (['run'], ['run', '--frontend', 'tui'],
                 ['run', '--prompt', 'one opaque prompt: $; café\nnext line'],
                 ['run', '--frontend', 'tui', '--prompt', 'exact text'],
                 ['run', '--prompt', 'exact text', '--frontend', 'tui'],
                 ['run', '--prompt', '\u00a0'], ['run', '--prompt', '-h'],
                 ['run', '--mode', 'safe'], ['run', '--mode', 'yolo'], ['run', '--yolo'],
                 ['run', '--mode', 'auto', '--prompt', 'exact text', '--frontend', 'tui'],
                 ['run', '--prompt', 'exact text', '--frontend', 'tui', '--yolo'],
                 ['run', '--resume', 'saved'], ['run', '--session', 'saved'],
                 ['run', '--yolo', '--resume', 'saved'],
                 ['run', '--frontend', 'tui', '--prompt', 'held', '--session', 'saved'],
                 ['run', '--resume', 'opaque café', '--session', 'opaque café']):
        code, transcript = pty_run([public, *args], root,
                                   {**private_env, 'INITIAL': json.dumps(args[1:])})
        assert (code, transcript) == (0, b''), (args, code, transcript)
        (root / 'frontend-started').unlink()

    removed = descriptor.with_suffix('.disabled')
    descriptor.rename(removed)
    assert pty_run([public], root, env)[0] == 37
    removed.rename(descriptor)
    descriptor.chmod(0o644)
    assert pty_run([public], root, env)[0] == 37
    descriptor.chmod(0o444)
    pristine_tui = tui.read_bytes()
    tui.write_bytes(pristine_tui + b'\n# drift\n')
    assert pty_run([public], root, env)[0] == 37
    tui.write_bytes(pristine_tui)
    asset = selected / 'plugins/nefor-tui/lua/init.lua'
    pristine_asset = asset.read_bytes()
    asset.write_bytes(pristine_asset + b'\n-- drift\n')
    assert pty_run([public], root, env)[0] == 37
    asset.write_bytes(pristine_asset)
    with loader.open('ab') as file:
        file.write(b'\n-- unexpected loader\n')
    assert pty_run([public], root, env)[0] == 37
    shutil.copy2(REPO / 'package-loader/load.lua', loader)
    assert subprocess.run([public], env=env, cwd=root, capture_output=True, timeout=10).returncode == 37
    code, transcript = pty_run([public], root, {**private_env, 'REJECT': '1'})
    assert (code, transcript) == (2, b'fixture: pin rejected\r\n'), (code, transcript)
    assert not (root / 'frontend-started').exists()
    code, transcript = pty_run([public], root, private_env)
    assert (code, transcript) == (0, b''), (code, transcript)
    (root / 'frontend-started').unlink()
    for args in ([], ['run']):
        code, transcript = pty_run([public, *args], root, raw_env)
        assert code == 37, (args, code, transcript)
        assert json.loads(transcript)[2:] == [[a.encode().hex() for a in args], raw_env[OBSOLETE_CHANNEL]]
    for args in ([''], ['--data-dir', 'other'], ['plugin'], ['run', '--help'], ['run', '--'],
                 ['run', '--config', 'lua cfg'], ['run', '--data-dir=other', '--prompt', 'x'],
                 ['run', '--frontend', 'cli', '--prompt', 'headless'],
                 ['run', '--frontend', 'tui', '--frontend', 'cli'],
                 ['run', '--frontend', 'tui', '--format', 'json'],
                 ['run', '--prompt'], ['run', '--prompt', ' \t'], ['run', '--prompt', '--help'],
                 ['run', '--prompt', b'\xff'], ['run', '--channel', 'ambient'],
                 ['run', '--mode'], ['run', '--mode', 'AUTO'], ['run', '--mode=auto'],
                 ['run', '--mode', 'safe', '--yolo'],
                 ['run', '--resume'], ['run', '--resume', '..'], ['run', '--session', 'a/b'],
                 ['run', '--session', 'a\\b'], ['run', '--resume', '--bogus'],
                 ['run', '--resume', 'one', '--session', 'two'], ['run', '--resume', b'\xff'],
                 ['run', '--frontend', 'cli', '--resume', 'saved', '--prompt', 'headless']):
        code, transcript = pty_run([public, *args], root, env)
        assert code == 37, (args, code, transcript)
        assert json.loads(transcript)[2] == [os.fsencode(arg).hex() for arg in args]
    for args in (['run'], ['run', '--frontend', 'tui', '--prompt', 'x'], ['run', '--resume', 'saved']):
        assert pty_run([public, *args], root, env, redirected=True)[0] == 37
        assert pty_run([public, *args], root, {**env, 'NEFOR_CONFIG_DIR': 'lua cfg'})[0] == 37
    assert pty_run([public], root, env, redirected=True)[0] == 37
    assert pty_run([public], root, {**env, 'NEFOR_CONFIG_DIR': 'lua cfg'})[0] == 37
    marker = config / MARKER
    marker.unlink()
    assert pty_run([public], root, env)[0] == 37
    marker.write_text('nefor-private-tui/v2\n')
    assert pty_run([public], root, env)[0] == 37
    marker.write_text(ABI)
    (config / 'config.lua').write_text('-- a custom file alongside a copied marker\n')
    assert pty_run([public], root, env)[0] == 37
    (config / 'config.lua').unlink()
    with (config / 'chat/init.lua').open('a') as chat:
        chat.write('\n-- a locally edited stock file\n')
    assert pty_run([public], root, env)[0] == 37
    assert not (root / 'frontend-started').exists()
    assert not list((root / 's').iterdir())
    print('PASS: private argv on initial/replacement, one deferred frontend, pin failure and raw fallback')


if __name__ == '__main__':
    if len(sys.argv) > 1:
        sys.exit(fixture(sys.argv[1]))
    (REPO / 'tmp').mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='installed-launcher.', dir=REPO / 'tmp') as tmp:
        main(Path(tmp).resolve())
