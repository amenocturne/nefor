"""Apple Silicon split-process prepared-write witness; not an installation test."""

import json
import os
import platform
import re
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
LIVE_ACK = 'mag.private.prepared_write_accepted'
LIVE_CASES = {'live', 'live-cutoff', 'live-timeout', 'live-disconnect'}
NATIVE = 'basic-tools.write.result'
EXECUTE = 'basic-tools.write.execute'
GRACE_MS = 3000


def proxy(binary, args):
    peer = Path(binary).name.removesuffix('-real')
    with sp.Popen([binary, *args], stdin=sp.PIPE, stdout=sp.PIPE, bufsize=-1) as child:
        Path(f'{peer}.pid').write_text(f'{os.getpid()} {child.pid}\n')

        write_lock = threading.Lock()

        def forward(dest, line):
            with write_lock:
                dest.write(line)
                dest.flush()

        def hold(dest, line, *, live_ack=False):
            Path('held.tmp').write_bytes(line)
            Path('held.tmp').rename('held')
            until = time.monotonic() + 8
            while not Path('release').exists():
                if live_ack and Path('disconnect').exists():
                    child.terminate()
                    return
                if time.monotonic() >= until:
                    if live_ack:  # The broker can close without the receipt.
                        return
                    raise RuntimeError('broker did not close the held peer')
                time.sleep(0.005)
            # Match Rust's CLOCK_MONOTONIC, not mach_absolute_time.
            Path('released-ns').write_text(str(time.clock_gettime_ns(time.CLOCK_MONOTONIC)))
            forward(dest, line)

        def observe(src, dest, direction):
            with open(f'{peer}.{direction}.jsonl', 'wb') as wire:
                for line in src:
                    body = json.loads(line).get('body', {})
                    wire.write(line)
                    wire.flush()
                    if direction == 'out' and peer == 'basic-tools' and body.get('kind') == NATIVE and os.environ['FIXTURE_LIVE'] != '1':
                        hold(dest, line)
                    elif direction == 'out' and peer == 'mag-plugin' and body.get('kind') == LIVE_ACK:
                        # Delay just the ACK, not MAG's following ordinary emissions.
                        threading.Thread(target=hold, args=(dest, line), kwargs={'live_ack': True}, daemon=True).start()
                    else:
                        forward(dest, line)
            # Preserve the delayed owner's output side across the broker's
            # stdin EOF so the controller chooses ACK delivery or disconnect.
            delayed_owner = peer == 'mag-plugin' and os.environ['FIXTURE_CASE'] in LIVE_CASES - {'live'}
            if direction == 'in' and not delayed_owner:
                dest.close()

        ingress = threading.Thread(target=observe, args=(sys.stdin.buffer, child.stdin, 'in'), daemon=True)
        ingress.start()
        observe(child.stdout, sys.stdout.buffer, 'out')
        status = child.wait()
        if peer == 'mag-plugin' and Path('disconnect').exists():
            Path('mag-disconnected').write_text(str(status))
        return status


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


def run(case, broker, input_bins, classifier, lua_deps):
    assert platform.system() == 'Darwin' and platform.machine() == 'arm64'
    live = case in LIVE_CASES
    area = Path(tempfile.mkdtemp(prefix=f'nefor-write-{case}-')).resolve()
    print(area, flush=True)
    revision = sp.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
    version = sp.check_output([input_bins / 'nefor', '--version'], text=True).strip()
    stamp = re.search(r'-g([0-9a-f]{40})$', version)
    assert stamp and stamp[1] == revision, (version, revision)
    assert sp.check_output([classifier, '--version'], text=True).strip() == 'da 0.3.0'
    assert sp.run(['/usr/bin/git', 'rev-parse', '--is-inside-work-tree'], cwd=area,
                  capture_output=True).returncode != 0
    prefix = area / 'prefix'
    bin_dir = prefix / 'bin'
    bin_dir.mkdir(parents=True)
    for binary in [broker, input_bins / 'nefor', input_bins / 'nefor-private-executor']:
        shutil.copy2(binary, bin_dir / binary.name)
    broker, binaries = bin_dir / broker.name, bin_dir
    config = prefix / 'share/nefor/examples/nefor-agent'
    shutil.copytree(ROOT / 'examples/nefor-agent', config)
    sp.run([ROOT / 'tools/stamp-example-packages.sh', config / 'config/packages.lua', revision], check=True)
    plugins = prefix / 'share/nefor/plugins'
    plugins.mkdir()
    for name in ['basic-tools', 'mag-plugin', 'mock-plugin', 'tool-gate', 'git-worktree']:
        shutil.copy2(input_bins / name, plugins / (name + '-real'))
    runtime = area / 'data/packages/nefor' / f'commit-{revision}'
    for name in ['lua', 'mag']:
        shutil.copytree(ROOT / name, runtime / name)
    for tree in (ROOT / 'plugins').glob('*/lua'):
        shutil.copytree(tree, runtime / 'plugins' / tree.parent.name / 'lua')
    da = area / 'data/packages/da/tag-v0%2e3%2e0/bin/da'
    da.parent.mkdir(parents=True)
    shutil.copy2(classifier, da)
    stock = HERE.parent / 'file_approval_order'
    for name in ['program.mag', 'example_provider.lua']:
        shutil.copyfile(stock / name, area / name)
    (area / 'edited.txt').write_text('seed')
    for name in ['home', 'cache']:
        (area / name).mkdir()
    init = config / 'init.lua'
    replace(init, 'require("libs.cli").start {', '(function() return "fixture-frontend" end) {')
    fixture = config / 'prepared-write-fixture.lua'
    fixture.write_text(chr(10).join([
    "return function(phase, value)",
    "  if phase == 'file-write-policy' then",
    "    value.prepared_writes.decide = function() return 'unsure', 'fixture approval' end",
    "  end",
    "  return value",
    "end",
    "",
]))
    replace(init, 'record_prepared_write_drain = scoped_shutdown,',
            'record_prepared_write_drain = true,')
    with init.open('a') as f:
        f.write('\n' + (HERE / 'drive.lua').read_text())
    for peer in ['basic-tools', 'mag-plugin', 'mock-plugin', 'tool-gate', 'git-worktree']:
        launcher = plugins / peer
        bin = plugins / (peer + '-real')
        assert bin.is_file(), bin
        launcher.write_text('#!/bin/sh\nexec ' + shlex.join([
            sys.executable, str(Path(__file__).resolve()), '--proxy', str(bin)]) + ' "$@"\n')
        launcher.chmod(0o755)

    sandbox = area / 'no-ip.sb'
    sandbox.write_text('(version 1)\n(allow default)\n(deny network*)\n'
                       '(allow network* (local unix-socket))\n(allow network* (remote unix-socket))\n')
    env = dict(PATH='/usr/bin:/bin', HOME=str(area / 'home'), TMPDIR=str(area.parent),
               XDG_CACHE_HOME=str(area / 'cache'), FIXTURE_RUNTIME=str(runtime),
               NEFOR_TEST_EXAMPLE_FIXTURE=str(fixture),
               NEFOR_DEFAULT_PROVIDER='mock-plugin', NEFOR_DEFAULT_MODEL='mock-model',
               NEFOR_MOCK_PROVIDER_SCRIPT=str(area / 'example_provider.lua'),
               NEFOR_LUA_DEPENDENCIES_ROOT=str(lua_deps), GIT_ALLOW_PROTOCOL='file',
               NEFOR_LOG_STDERR='1', RUST_LOG='info,nefor::ncp::broker=debug,nefor::lua::executor=debug',
               FIXTURE_CASE=case, FIXTURE_LIVE=str(int(live)), FIXTURE_GRACE_MS=str(GRACE_MS), FIXTURE_COMMIT=str(int(case != 'no-writer')))
    # Publish local material outside the standalone executor. Its normal boot
    # still verifies the lock and refuses synchronous launches.
    preparer = area / 'preparer'
    preparer.mkdir()
    shutil.copyfile(HERE / 'prepare.lua', preparer / 'init.lua')
    with (area / 'prepare.stderr').open('wb') as err:
        sp.run(['/usr/bin/sandbox-exec', '-f', sandbox, binaries / 'nefor',
                '--config', preparer, '--data-dir', area / 'data'],
               cwd=area, env=dict(env, FIXTURE_CONFIG=str(config)), stderr=err, check=True, timeout=15)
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
                if live:
                    if case == 'live':
                        (area / 'release').touch()
                        wait_for(lambda: 'MAG acknowledged live prepared write acceptance' in stderr.read_text(), process, 5)
                    (area / 'shutdown').touch()
                wait_for(lambda: 'owned Lua shutdown accepted' in stderr.read_text(), process, 5)
                if live:
                    if case == 'live-cutoff':
                        (area / 'release').touch()
                        wait_for(lambda: (area / 'released-ns').exists(), process, 2)
                    elif case == 'live-disconnect':
                        (area / 'disconnect').touch()
                    rc = process.wait(timeout=12)
                    verify_live(case, area, rc)
                    return
                assert not (area / 'released-ns').exists()
                journal = list((area / 'data/sessions').glob('*.jsonl'))
                if case == 'no-writer':
                    assert not journal
                    prefix = b''
                else:
                    [journal] = journal
                    prefix = journal.read_bytes()
                    assert b'commit-writer' in prefix and prefix.endswith(b'\n')
                if case == 'replaced-writer':
                    orphan = area / 'displaced.jsonl'
                    journal.rename(orphan)
                    journal.write_bytes(prefix)
                if case != 'deadline':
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
    if case != 'deadline':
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
        assert log.count('MAG acknowledged prepared write recording') == 1
        if case == 'release':
            assert log.count('MAG diagnostic journal sync confirmed') == 1
            saved = journal.read_bytes()
            assert saved.startswith(prefix)
            appended = [json.loads(line) for line in saved[len(prefix):].splitlines()]
            [row] = [row for row in appended if row['origin'] == 'step']
            envelope = json.loads(row['payload'])
            assert envelope['from'] == 'mag' and envelope['body'] == diagnostic
            assert row.get('target') is None
            assert json.loads(prefix.splitlines()[0])['session_id'] == terminal['invocation']['session_id']
            assert not kind([json.loads(r['payload']) for r in appended if r['origin'] == 'step'],
                            'sessions.session_end')
        elif case == 'replaced-writer':
            assert 'drain journal identity unconfirmed' in log, log
            assert 'MAG diagnostic journal sync confirmed' not in log
            assert journal.read_bytes() == orphan.read_bytes() == prefix
            assert rc != 0, log
            observed = json.loads((area / 'report').read_text())
            assert observed['selected_status'] == 0 and not observed['host_finished'], observed
            assert observed['persistence'] == 'not_requested', observed
            print('replaced writer: original and replacement bytes unchanged; no confirmed finish')
            return
        else:
            assert log.count('MAG diagnostic append declined: no eligible writer') == 1
            assert not list((area / 'data/sessions').glob('*.jsonl'))
        assert rc == 0, log
        observed = json.loads((area / 'report').read_text())
        assert observed == dict(
            selected_status=0, host_finished=True, wait={'exit': 0}, drain='completed',
            settlement='no_outstanding', persistence='not_requested'), observed
    else:
        assert not terminals and not acks and not artifacts
        assert journal.read_bytes() == prefix
        assert not (area / 'released-ns').exists()
        assert rc != 0 and 'private generation teardown unconfirmed' in log, log
        assert 'forced: true' in log and 'host_finished: false' in log, log
        observed = json.loads((area / 'report').read_text())
        assert observed['selected_status'] == 0 and not observed['host_finished'], observed
        assert observed['drain'] == 'forced' and observed['persistence'] == 'not_requested', observed
    if case == 'release':
        reopen(area, sandbox, broker, binaries, revision, env, journal, saved, row)
    print(f'{case}: one authentic native write; {len(acks)} MAG owner ACK(s); no graph continuation')


def verify_live(case, area, rc):
    log = (area / 'stderr').read_text()
    native_in, native_out = rows(area, 'basic-tools', 'in'), rows(area, 'basic-tools', 'out')
    [execute], [native] = kind(native_in, EXECUTE), kind(native_out, NATIVE)
    assert execute['id'] == native['id']
    assert not [b for b in kind(native_in, 'basic-tools.capability.invoke') if b.get('capability') == 'write_file']
    mag_in, mag_out = rows(area, 'mag-plugin', 'in'), rows(area, 'mag-plugin', 'out')
    [result] = [b for b in kind(mag_in, 'tool.result') if b.get('name') == 'write_file']
    [ack] = kind(mag_out, LIVE_ACK)
    assert ack['assessment'] == native['id'] and ack['capability_id'] == result['id']
    assert ack['output'] == native['output'] == result['output'] and not result.get('error')
    assert not kind(mag_in, TERMINAL) and not kind(mag_out, ACK)
    assert not list((area / 'data').glob('**/tool-results/*')), 'unexpected private slot artifact'
    feedback = json.loads((area / 'file-loss-feedback.json').read_text())
    [tool] = [message for message in feedback if message.get('role') == 'tool']
    assert tool['name'] == 'write_file' and tool['content'] == result['output']
    [record] = [row['value']['results'] for path in (area / 'data').glob('**/@arrival-*.output')
                if (row := json.loads(path.read_text()))['semantic_type'].get('name') == 'nefor.wire.ToolHandle']
    assert record == [dict(id=tool['tool_call_id'], name='write_file', output=result['output'])]
    assert len(kind(rows(area, 'mock-plugin', 'in'), 'mock-plugin.completion.request')) == 2
    assert len(kind(mag_out, 'mag.run_complete')) == 1
    assert 'MAG diagnostic journal sync confirmed' not in log
    report = json.loads((area / 'report').read_text())
    confirmed = case == 'live'
    assert log.count('MAG acknowledged live prepared write acceptance') == int(confirmed), log
    assert (rc == 0) == confirmed and report['host_finished'] == confirmed, (rc, report)
    assert report['drain'] == ('completed' if confirmed else 'forced'), report
    if case == 'live-disconnect':
        assert (area / 'mag-disconnected').read_text() == str(-signal.SIGTERM)
    print(f'{case}: one ordinary run-tool result, artifact and continuation; drain {report["drain"]}')


def reopen(area, sandbox, broker, binaries, revision, env, journal, saved, row):
    fresh = area / 'journal-only'
    (fresh / 'config').mkdir(parents=True)
    (fresh / 'data/sessions').mkdir(parents=True)
    copied = fresh / 'data/sessions' / journal.name
    copied.write_bytes(saved)
    shutil.copyfile(HERE / 'reopen.lua', fresh / 'config/init.lua')
    (fresh / 'expected').write_text(row['payload'])
    id = journal.stem
    with (fresh / 'report').open('wb') as report:
        result = sp.run(['/usr/bin/sandbox-exec', '-f', sandbox, broker,
                         binaries / 'nefor-private-executor', '--private-executor-child-v1',
                         revision, binaries / 'nefor', fresh / 'config', fresh / 'data', '--', id],
                        env=dict(env, FIXTURE_REOPEN_ID=id), cwd=fresh, stdin=report, capture_output=True, timeout=12)
    (fresh / 'stderr').write_bytes(result.stderr)
    assert result.returncode == 0, result.stderr.decode()
    assert (fresh / 'reopened').read_text() == id
    assert copied.read_bytes().startswith(saved)
    assert not list(fresh.glob('**/tool-results/*')) and not (fresh / 'edited.txt').exists()
    assert (area / 'edited.txt').read_text() == 'seed+edited'


if __name__ == '__main__':
    if sys.argv[1] == '--proxy':
        sys.exit(proxy(sys.argv[2], sys.argv[3:]))
    case, *paths = sys.argv[1:]
    assert case in LIVE_CASES | {'release', 'deadline', 'no-writer', 'replaced-writer'}
    run(case, *(Path(path).resolve(strict=True) for path in paths))
