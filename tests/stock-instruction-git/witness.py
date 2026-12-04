# Exercise the stock composition on the split private broker/executor.
import concurrent.futures
import json
import os
import platform
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


assert (platform.system(), platform.machine()) == ('Darwin', 'arm64')
bins, classifier, lua_deps = map(lambda path: Path(path).resolve(), sys.argv[1:])
root = Path(__file__).resolve().parents[2]
fixture = Path(__file__).resolve().parent
area = Path(tempfile.mkdtemp(prefix='nefor-stock-git-', dir='/private/tmp')).resolve()
print(area, flush=True)
assert subprocess.run(['/usr/bin/git', '-C', area, 'rev-parse', '--git-dir'],
                      capture_output=True).returncode != 0
version = subprocess.check_output([bins / 'nefor', '--version'], text=True).strip()
revision = re.search(r'-g([0-9a-f]{40})$', version)[1]
assert revision == subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=root, text=True).strip()
assert subprocess.check_output([classifier, '--version'], text=True).strip() == 'da 0.3.0'

prefix = area / 'prefix'
bin_dir = prefix / 'bin'
bin_dir.mkdir(parents=True)
for name in ('nefor', 'nefor-private-broker', 'nefor-private-executor'):
    shutil.copy2(bins / name, bin_dir)
example = prefix / 'share/nefor/examples/nefor-agent'
shutil.copytree(root / 'examples/nefor-agent', example)
subprocess.run([root / 'tools/stamp-example-packages.sh', example / 'config/packages.lua', revision], check=True)
plugins = prefix / 'share/nefor/plugins'
plugins.mkdir()
for name in ('mock-plugin', 'mag-plugin', 'basic-tools', 'tool-gate'):
    shutil.copy2(bins / name, plugins)
shutil.copy2(bins / 'git-worktree', plugins / 'git-worktree-real')
shutil.copy2(fixture / 'tap.py', plugins / 'tap.py')
tap = plugins / 'git-worktree'
tap.write_text('#!/bin/sh\nexec ' + shlex.join([sys.executable, str(plugins / 'tap.py')]) + '\n')
tap.chmod(0o755)
sandbox = area / 'no-ip.sb'
sandbox.write_text('(version 1)\n(allow default)\n(deny network*)\n'
                   '(allow network* (local unix-socket))\n(allow network* (remote unix-socket))\n')
run_local = ['/usr/bin/sandbox-exec', '-f', sandbox]

# Prepare from actual local artifacts; neither the staged stock init nor its
# prepared-package verifier is replaced by the fixture.
packages = area / 'material/packages'
runtime = packages / f'nefor/commit-{revision}'
for folder in ('lua', 'mag'):
    shutil.copytree(root / folder, runtime / folder)
for folder in (root / 'plugins').glob('*/lua'):
    shutil.copytree(folder, runtime / 'plugins' / folder.parent.name / 'lua')
da = packages / 'da/tag-v0%2e3%2e0/bin/da'
da.parent.mkdir(parents=True)
shutil.copy2(classifier, da)
preparer = area / 'preparer'
preparer.mkdir()
(preparer / 'init.lua').write_text('''local root = os.getenv("FIXTURE_EXAMPLE") .. "/config/"
local prepared = dofile(root .. "prepared_packages.lua")
local specs = dofile(root .. "packages.lua")
assert(prepared.publish(prepared.select(nefor.fs.data_root(), specs), specs))
os.exit(0)
''')
home = area / 'home'
home.mkdir()
env = dict(HOME=str(home), PATH='/usr/bin:/bin', TMPDIR=str(area), LANG='C',
           LC_ALL='C', GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL='/dev/null',
           NEFOR_DEFAULT_PROVIDER='mock-plugin', NEFOR_DEFAULT_MODEL='mock-model',
           NEFOR_LUA_DEPENDENCIES_ROOT=str(lua_deps), FIXTURE_EXAMPLE=str(example))
subprocess.run([*run_local, bin_dir / 'nefor', '--config', preparer, '--data-dir', area / 'material'],
               cwd=area, env=env, check=True, timeout=15)


def git(*args):
    subprocess.run(['/usr/bin/git', *args], env=env, check=True, capture_output=True)


repo = area / 'ordinary'
repo.mkdir()
git('-C', repo, 'init', '-b', 'main')
git('-C', repo, '-c', 'user.email=fixture@example.invalid', '-c', 'user.name=Fixture',
    'commit', '--allow-empty', '-m', 'fixture')
linked = area / 'linked'
git('-C', repo, 'worktree', 'add', '--detach', linked)
for path in (repo, linked):
    (path / 'sub').mkdir()
(linked / 'sub/AGENTS.md').write_text('Linked instruction witness text\n')
(linked / 'sub/payload.txt').write_text('linked file payload\n')
non_git = area / 'no-repo/sub'
non_git.mkdir(parents=True)
custom = area / 'custom'
custom.mkdir()


def bodies(path):
    return [json.loads(row).get('body', {}) for row in path.read_text().splitlines()]


def run(case, cwd, expected_root=None, extra=None, failure=None, live=False):
    folder = area / ('run-' + case)
    folder.mkdir()
    data = folder / 'data'
    shutil.copytree(packages, data / 'packages')
    trace = folder / 'wire'
    environment = dict(env, FIXTURE_TRACE=str(trace), NEFOR_LOG_FILE=str(folder / 'nefor.log'))
    if live:
        environment.update(NEFOR_MOCK_PROVIDER_SCRIPT=str(fixture / 'provider.lua'),
                           FIXTURE_LINKED_FILE=str(linked / 'sub/payload.txt'), FIXTURE_LINKED_DIR=str(linked / 'sub'))
    environment.update(extra or {})
    with (folder / 'report').open('wb') as report, (folder / 'stderr').open('wb') as err, (folder / 'stdout').open('wb') as out:
        proc = subprocess.run([*run_local, bin_dir / 'nefor-private-broker', bin_dir / 'nefor-private-executor',
                               '--private-executor-child-v1', revision, bin_dir / 'nefor', example, data,
                               '--', '--frontend', 'cli', '--format', 'json', '--prompt', 'translate hello to japanese'],
                              stdin=report, stdout=out, stderr=err, cwd=cwd, env=environment, timeout=35)
    raw_out = (folder / 'stdout').read_text()
    stderr = (folder / 'stderr').read_text()
    assert proc.returncode == (1 if failure else 0), (case, raw_out, stderr)
    result = json.loads(raw_out)
    assert json.loads((folder / 'report').read_text())['host_finished'], (case, stderr)
    inbound = bodies(trace.with_suffix('.in'))
    outbound = bodies(trace.with_suffix('.out'))
    roots = [body for body in inbound if body.get('capability') == 'git_worktree_root']
    results = [body for body in outbound if body.get('kind') == 'capability.result']
    assert any(body.get('kind') == 'ready_ok' for body in inbound), (case, inbound)
    assert len(roots) == (0 if case == 'no-hello' else 4 if live else 1), (case, roots)
    if roots:
        assert roots[0]['args']['directory'] == str(cwd), (case, roots)
        assert results[0]['id'] == roots[0]['id'], (case, roots, results)
        if expected_root is not None:
            assert results[0]['output'] == dict(ok=True, root=str(expected_root)), (case, results)
    if case == 'invalid-git-dir':
        assert results[0]['output']['error']['kind'] == 'git-failed', results
    if failure:
        assert result['status'] == 'error' and failure in result['error']['message'] and failure in stderr, (case, result)
        assert not list((data / 'sessions').glob('*.jsonl')), (case, stderr)
    else:
        assert result['status'] == 'success', (case, result)
        if live:
            assert result['answer'] == 'Stock managed instruction scope settled', result
            journal = data / 'sessions' / (result['session_id'] + '.jsonl')
            rows = [json.loads(line).get('payload') for line in journal.read_text().splitlines()]
            events = [json.loads(payload) for payload in rows if isinstance(payload, str)]
            reminder = next(i for i, ev in enumerate(events) if ev['body']['kind'] == 'chat.instruction.notice'
                            and 'sub/AGENTS.md' in ev['body']['text'])
            forwarded = next(i for i, ev in enumerate(events) if ev['from'] == 'tool-gate'
                             and ev['body']['kind'] == 'basic-tools.tool.prepare' and ev['body']['name'] == 'read_file')
            queries = [ev for ev in events if ev['body']['kind'] == 'action.request'
                       and ev['body']['operation'] == 'git_worktree_root']
            assert reminder < forwarded, (reminder, forwarded)
            # The gate may do its own scope work for a call, but subfolders
            # discovery itself does not query Git from the read-only source.
            assert queries and all(ev['from'] == 'tool-gate' for ev in queries), queries
        if case == 'nongit':
            assert results[0]['output']['error']['kind'] == 'no-worktree', results
    print(f'{case}: passed ({len(roots)} managed Git queries)', flush=True)


with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
    jobs = [pool.submit(run, 'ordinary-live', repo / 'sub', repo, live=True),
            pool.submit(run, 'linked', linked / 'sub', linked),
            pool.submit(run, 'nongit', non_git),
            pool.submit(run, 'custom', custom, custom, dict(GIT_DIR=str(repo / '.git'), GIT_WORK_TREE=str(custom))),
            pool.submit(run, 'invalid-git-dir', custom, extra=dict(GIT_DIR=str(custom / 'missing')),
                        failure='not a git repository:'),
            pool.submit(run, 'no-hello', non_git, extra=dict(FIXTURE_WITHHOLD='git-worktree.hello', NEFOR_STARTUP_TIMEOUT_MS='4500'),
                        failure='startup deadline expired waiting for live git-worktree.hello'),
            pool.submit(run, 'no-reply', non_git, extra=dict(FIXTURE_WITHHOLD='capability.result', NEFOR_STARTUP_TIMEOUT_MS='4500'),
                        failure='startup deadline expired waiting for the Git worktree root reply')]
    for job in jobs:
        job.result()
