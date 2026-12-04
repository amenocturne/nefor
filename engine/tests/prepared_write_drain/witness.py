"""Apple Silicon split-process prepared-write witness; not an installation test."""

import json
import os
import platform
import shlex
import shutil
import signal
import subprocess as sp
import sys
import tempfile
import threading
import time
from pathlib import Path


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
TERMINAL = 'engine.private.prepared_write_terminal'
ACK = 'mag.private.prepared_write_recorded'
NATIVE = 'basic-tools.write.result'
EXECUTE = 'basic-tools.write.execute'
GRACE_MS = 3000


def proxy(binary, args):
    peer = Path(binary).name
    with sp.Popen([binary, *args], stdin=sp.PIPE, stdout=sp.PIPE, bufsize=-1) as child:
        Path(f'{peer}.pid').write_text(f'{os.getpid()} {child.pid}\n')

        def observe(src, dest, direction):
            with open(f'{peer}.{direction}.jsonl', 'wb') as wire:
                for line in src:
                    body = json.loads(line).get('body', {})
                    wire.write(line)
                    wire.flush()
                    if peer == 'basic-tools' and direction == 'out' and body.get('kind') == NATIVE:
                        # Keep the byte-identical result on its original connection.
                        Path('held.tmp').write_bytes(line)
                        Path('held.tmp').rename('held')
                        until = time.monotonic() + 8
                        while not Path('release').exists():
                            if time.monotonic() >= until:
                                raise RuntimeError('broker did not close the held peer')
                            time.sleep(0.005)
                        # Match Rust's CLOCK_MONOTONIC; Python's monotonic_ns
                        # uses mach_absolute_time on macOS, with a different epoch.
                        Path('released-ns').write_text(str(time.clock_gettime_ns(time.CLOCK_MONOTONIC)))
                    dest.write(line)
                    dest.flush()
            if direction == 'in':
                dest.close()

        ingress = threading.Thread(target=observe, args=(sys.stdin.buffer, child.stdin, 'in'), daemon=True)
        ingress.start()
        observe(child.stdout, sys.stdout.buffer, 'out')
        return child.wait()


def replace(path, old, new):
    source = path.read_text()
    assert source.count(old) == 1, (path, old)
    path.write_text(source.replace(old, new))


def rows(area, peer, direction):
    return [json.loads(line) for line in (area / f'{peer}.{direction}.jsonl').read_text().splitlines()]


def kind(rows, label):
    return [row['body'] for row in rows if row.get('body', {}).get('kind') == label]


def wait_for(test, process, timeout):
    until = time.monotonic() + timeout
    while not test():
        assert process.poll() is None, f'broker exited early: {process.returncode}'
        assert time.monotonic() < until, 'fixture synchronization timed out'
        time.sleep(0.005)


def run(case, broker, binaries, classifier, lua_deps):
    assert platform.system() == 'Darwin' and platform.machine() == 'arm64'
    area = Path(tempfile.mkdtemp(prefix=f'nefor-write-{case}-')).resolve()
    print(area, flush=True)
    config = area / 'config'
    shutil.copytree(ROOT / 'examples/nefor-agent', config)
    stock = HERE.parent / 'file_approval_order'
    for name in ['program.mag', 'example_provider.lua']:
        shutil.copyfile(stock / name, area / name)
    (area / 'edited.txt').write_text('seed')
    for name in ['data', 'home', 'cache', 'stage/debug', 'da/bin', 'temp']:
        (area / name).mkdir(parents=True)
    shutil.copyfile(classifier, area / 'da/bin/da')
    (area / 'da/bin/da').chmod(0o755)
    replace(config / 'config/packages.lua', 'da = { name = "da",',
            f'da = {{ name = "da", dev = {json.dumps(str(area / "da"))},')
    init = config / 'init.lua'
    replace(init, 'require("libs.cli").start {', '(function() return "fixture-frontend" end) {')
    replace(init, "prepared_writes = require('config.write-folders').new(nefor.engine.cwd(), {}),",
            "prepared_writes = {cwd = nefor.engine.cwd(), decide = function() return 'unsure', 'fixture approval' end},")
    with init.open('a') as f:
        f.write('\n' + (HERE / 'drive.lua').read_text())
    for peer in ['basic-tools', 'mag-plugin', 'mock-plugin', 'tool-gate', 'git-worktree']:
        launcher = area / 'stage/debug' / peer
        bin = binaries / peer
        assert bin.is_file(), bin
        launcher.write_text('#!/bin/sh\nexec ' + shlex.join([
            sys.executable, str(Path(__file__).resolve()), '--proxy', str(bin)]) + ' "$@"\n')
        launcher.chmod(0o755)

    revision = sp.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
    assert sp.run(['/usr/bin/git', 'rev-parse', '--is-inside-work-tree'], cwd=area,
                  capture_output=True).returncode != 0
    sandbox = area / 'no-ip.sb'
    sandbox.write_text('(version 1)\n(allow default)\n(deny network*)\n'
                       '(allow network* (local unix-socket))\n(allow network* (remote unix-socket))\n')
    env = dict(PATH='/usr/bin:/bin', HOME=str(area / 'home'), TMPDIR=str(area / 'temp'),
               XDG_CACHE_HOME=str(area / 'cache'), NEFOR_DEV_DIR=str(ROOT),
               NEFOR_RUNTIME_ROOT=str(ROOT), CARGO_TARGET_DIR=str(area / 'stage'),
               NEFOR_MOCK_PROVIDER_SCRIPT=str(area / 'example_provider.lua'),
               NEFOR_LUA_DEPENDENCIES_ROOT=str(lua_deps), GIT_ALLOW_PROTOCOL='file',
               NEFOR_LOG_STDERR='1', RUST_LOG='info,nefor::ncp::broker=debug',
               FIXTURE_GRACE_MS=str(GRACE_MS))
    stderr = area / 'stderr'
    with (area / 'report').open('wb') as report, stderr.open('wb') as err, (area / 'stdout').open('wb') as out:
        with sp.Popen(['/usr/bin/sandbox-exec', '-f', sandbox, broker,
                       binaries / 'nefor-private-executor', '--private-executor-child-v1',
                       revision, binaries / 'nefor', config, area / 'data', '--',
                       '--frontend', 'cli', '--mode', 'safe', '--prompt', 'prepared write fixture'],
                      cwd=area, env=env, stdin=report, stdout=out, stderr=err,
                      start_new_session=True) as process:
            try:
                wait_for(lambda: (area / 'held').exists(), process, 15)
                assert (area / 'edited.txt').read_text() == 'seed+edited'
                wait_for(lambda: 'owned Lua shutdown accepted' in stderr.read_text(), process, 5)
                assert not (area / 'released-ns').exists()
                if case == 'release':
                    (area / 'release').touch()
                rc = process.wait(timeout=12)
            finally:
                if process.poll() is None:
                    os.killpg(process.pid, signal.SIGKILL)

    native_in, native_out = rows(area, 'basic-tools', 'in'), rows(area, 'basic-tools', 'out')
    [execute] = kind(native_in, EXECUTE)
    [native] = kind(native_out, NATIVE)
    assert execute['id'] == native['id'] and not native.get('error'), (execute, native)
    assert not [b for b in kind(native_in, 'basic-tools.capability.invoke') if b.get('capability') == 'write_file']
    assert (area / 'edited.txt').read_text() == 'seed+edited'
    mag_in, mag_out = rows(area, 'mag-plugin', 'in'), rows(area, 'mag-plugin', 'out')
    artifacts = list((area / 'data').glob('**/tool-results/*'))
    assert not any(kind(mag_out, k) for k in ['mag.run_complete', 'mag.run_result', 'mag.run_failed'])
    provider = rows(area, 'mock-plugin', 'in')
    assert len(kind(provider, 'mock-plugin.completion.request')) == 1
    assert not (area / 'file-loss-feedback.json').exists()
    log = stderr.read_text()
    terminals, acks = kind(mag_in, TERMINAL), kind(mag_out, ACK)
    assert all('prepared_write_cutoff' not in p.read_text() for p in (area / 'data').glob('**/*.jsonl'))
    if case == 'release':
        [terminal], [ack], [artifact] = terminals, acks, artifacts
        assert terminal['assessment'] == native['id'] == ack['assessment']
        assert terminal['sequence'] == ack['sequence']
        assert terminal['output'] == native['output'] == artifact.read_text()
        diagnostic = ack['diagnostic']
        assert diagnostic['run_id'] == terminal['invocation']['run_id']
        assert diagnostic['from'] == terminal['invocation']['actor_id']
        assert diagnostic['diagnostic']['reason'] == 'prepared_write_cutoff'
        [slot] = diagnostic['diagnostic']['slots']
        assert Path(slot['path']) == artifact and slot['name'] == 'write_file' and slot['status'] == 'ok'
        headroom = terminal['deadline'] - int((area / 'released-ns').read_text())
        assert 0 < headroom <= GRACE_MS * 1_000_000, headroom
        print(f'native release before unchanged deadline: {headroom} ns')
        assert log.count('MAG recorded prepared write; append not attempted') == 1
        assert rc == 0, log
        assert json.loads((area / 'report').read_text()) == dict(
            selected_status=0, host_finished=True, wait={'exit': 0}, drain='completed')
    else:
        assert not terminals and not acks and not artifacts
        assert not (area / 'released-ns').exists()
        assert rc != 0 and 'private generation teardown unconfirmed' in log, log
        assert 'forced: true' in log and 'host_finished: false' in log, log
        assert not (area / 'report').read_bytes()
    print(f'{case}: one authentic native write; {len(acks)} MAG owner ACK(s); no continuation or session settlement')


if __name__ == '__main__':
    if sys.argv[1] == '--proxy':
        sys.exit(proxy(sys.argv[2], sys.argv[3:]))
    case, *paths = sys.argv[1:]
    assert case in {'release', 'deadline'}
    run(case, *(Path(path).resolve(strict=True) for path in paths))
