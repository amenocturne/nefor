'''Concrete stock children in a prepared, disposable, offline install (see README).'''

import argparse
import json
import os
from pathlib import Path
import subprocess

REPO = Path(__file__).resolve().parents[2]
START = 'Start the example'
ANSWER = 'Startup turn answered.'
RESUME = 'Resume the example'
RECALLED = 'Startup follow-up recalled the prior answer.'
POPUP = 'Startup resume failed'
WELCOME = 'Welcome to the starter config!'


def wait(text, present=True):
    return {'kind': 'wait_text' if present else 'wait_not_text', 'text': text, 'timeout_ms': 10000}


def key(name):
    return {'kind': 'key', 'key': name}


def submit(text):
    return [{'kind': 'paste', 'text': text}, key('Enter')]


def main(launcher, driver, root):
    home = Path(os.environ['HOME']).resolve()
    assert root.is_relative_to(REPO / 'tmp'), 'use a disposable checkout-local fixture'
    assert home.is_relative_to(REPO / 'tmp'), 'do not use a personal installation'
    assert launcher.parent == home / '.local/share/nefor/bin'
    root.mkdir()
    workspace = root / 'workspace'
    workspace.mkdir()
    (workspace / 's').mkdir()  # short relative TMPDIR for Darwin Unix sockets
    sessions = root / 'sessions'
    sessions.mkdir()
    env = {**os.environ, 'TMPDIR': 's', 'NEFOR_SESSIONS_DIR': str(sessions),
           'NEFOR_TEST_FAST_MOCK': '1', 'NEFOR_LOG_STDERR': '',
           'NEFOR_DEFAULT_PROVIDER': 'mock-plugin', 'NEFOR_DEFAULT_MODEL': 'mock-model',
           'NEFOR_ENABLE_CHATGPT': '0', 'NEFOR_ENABLE_OLLAMA': '0', 'NEFOR_ENABLE_OPENROUTER': '0',
           'NEFOR_MOCK_PROVIDER_SCRIPT': str(REPO / 'tests/flows/F-startup/provider.lua')}

    def scenario(name, args, steps, *, handoffs=0, raw=False):
        log = root / f'{name}.log'
        spec = root / f'{name}.json'
        spec.write_text(json.dumps({
            'name': name,
            'command': {'argv': [str(launcher), *args], 'cwd': str(workspace), 'cols': 130, 'rows': 30},
            'steps': [*steps, *submit('/quit'), {'kind': 'wait_exit', 'timeout_ms': 10000},
                      {'kind': 'assert_exit_code', 'expected': 0}],
        }))
        artifacts = root / name
        subprocess.run([driver, 'run-script', spec, '--artifacts-dir', artifacts],
                       env={**env, 'NEFOR_LOG_FILE': str(log)}, check=True, timeout=55)
        transcript = log.read_text()
        assert transcript.count('reason=Session handoff') == handoffs, name
        assert ('plugin spawned plugin=nefor-tui' in transcript) == raw, name
        (pty,) = artifacts.glob('*/pty.raw')
        assert pty.read_bytes().count(b'\x1b[?1049h') == 1, name
        assert not list((workspace / 's').iterdir()), name
        return transcript

    scenario('explicit-run', ['run'], [wait('SAFE │ mock-model')])
    log = scenario('explicit-tui-prompt', ['run', '--frontend', 'tui', '--prompt', START, '--mode', 'auto'],
                   [wait('AUTO │ mock-model'), wait(ANSWER), *submit('/new'), wait(WELCOME),
                    wait(ANSWER, False), wait('AUTO │ mock-model')], handoffs=1)
    assert log.count('lead turn completed') == 1
    (journal,) = sessions.glob('*.jsonl')
    prefix = journal.read_bytes()
    assert sum(ANSWER in line and 'conversation.fact.recorded' in line for line in prefix.decode().splitlines()) == 1

    log = scenario('cold-session-raw', ['run', '--session', journal.stem, '--frontend', 'tui'],
                   [wait(ANSWER)], raw=True)
    assert 'lead turn completed' not in log
    assert journal.read_bytes().startswith(prefix)
    log = scenario('cold-resume-prompt-raw', ['run', '--prompt', RESUME, '--resume', journal.stem],
                   [wait(RECALLED)], raw=True)
    assert log.count('lead turn completed') == 1
    assert journal.read_bytes().startswith(prefix)

    old = {p.name: p.read_bytes() for p in sessions.glob('*.jsonl')}
    for name in ('missing', 'unusable'):
        if name == 'unusable':
            # Reader/writer acquisition cannot use a directory as JSONL.
            (sessions / 'unusable.jsonl').mkdir()
        log = scenario(f'{name}-raw', ['run', '--resume', name, '--prompt', START],
                       [wait(POPUP), key('Escape'), wait(POPUP, False)], raw=True)
        assert 'lead turn completed' not in log and 'text_preview=' + START not in log
        assert {p.name: p.read_bytes() for p in sessions.glob('*.jsonl') if p.is_file()} == old
        if name == 'unusable':
            (sessions / 'unusable.jsonl').rmdir()

    log = scenario('missing-then-recover-raw', ['run', '--resume', 'missing', '--prompt', 'Must stay held'],
                   [wait(POPUP), key('Escape'), wait(POPUP, False), *submit(f'/resume {journal.stem}'),
                    wait(ANSWER), *submit('Which model is running?'), wait('Requested model: mock-model')],
                   raw=True)
    assert log.count('lead turn completed') == 1 and 'text_preview=Must stay held' not in log

    # Malformed JSONL is not an acquisition failure on the legacy raw path.
    # Keep this observation separate from tests of an unavailable reader/writer.
    (sessions / 'malformed.jsonl').write_text('not a JSON record\n')
    log = scenario('malformed-jsonl-raw', ['run', '--session', 'malformed', '--prompt', START],
                   [wait(ANSWER), wait(POPUP, False)], raw=True)
    assert log.count('lead turn completed') == 1

    result = subprocess.run([launcher, 'run', '--frontend', 'cli', '--prompt', START, '--format', 'json'],
                            env={**env, 'NEFOR_LOG_FILE': str(root / 'direct-cli.log')}, cwd=workspace,
                            stdin=subprocess.DEVNULL, capture_output=True, check=True, timeout=20)
    outcome = json.loads(result.stdout)
    assert outcome['status'] == 'success' and outcome['answer'] == ANSWER
    persisted = sessions / (outcome['session_id'] + '.jsonl')
    assert outcome['request_id'] in persisted.read_text()
    assert 'plugin spawned plugin=nefor-tui' not in (root / 'direct-cli.log').read_text()
    print('PASS: stock private fresh/replace; cold raw resume, raw failures/recovery, direct CLI')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for path in ('launcher', 'driver', 'output'):
        parser.add_argument(path, type=lambda s: Path(s).resolve())
    args = parser.parse_args()
    main(args.launcher, args.driver, args.output)
