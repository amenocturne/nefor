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
WELCOME = 'Welcome to the example config!'


def wait(text, present=True):
    return {'kind': 'wait_text' if present else 'wait_not_text', 'text': text, 'timeout_ms': 10000}


def key(name):
    return {'kind': 'key', 'key': name}


def submit(text):
    return [{'kind': 'paste', 'text': text}, key('Enter')]


def events(data):
    for line in data.splitlines():
        row = json.loads(line)
        if 'payload' in row:
            yield json.loads(row['payload'])['body']


def fresh_events(journal, before):
    data = journal.read_bytes()
    assert data.startswith(before), journal
    return list(events(data[len(before):]))


def completed(journal, before, prompt, answer):
    appended = fresh_events(journal, before)
    (done,) = [row for row in appended if row['kind'] == 'agentic_loop.request_completed']
    assert done['status'] == 'success' and done['answer'] == answer, done
    request = done['request_id']
    assert request and all(row.get('request_id') != request for row in events(before)), done
    assert done.get('session_id', journal.stem) == journal.stem, done
    facts = [row['event'] for row in appended if row['kind'] == 'conversation.fact.recorded'
             and row.get('duplicate') is False and row.get('session_id') == journal.stem]
    (authored,) = [fact for fact in facts if fact['kind'] == 'message_started'
                   and fact.get('authored_prompt') == prompt and fact.get('submission_ids') == [request]]
    (terminal,) = [fact for fact in facts if fact['kind'] == 'turn_completed'
                   and fact['turn_id'] == authored['turn_id']
                   and fact['conversation_id'] == authored['conversation_id']]
    assert terminal['detail']['result']['text'] == answer, terminal
    print(f'Durable completion: {journal.stem} / {request} / {prompt}', flush=True)
    return request


def matched_flush(records, session_id):
    (opened,) = [row for row in records if row['kind'] == 'sessions.session_start']
    (requested,) = [row for row in records if row['kind'] == 'sessions.flush_request']
    (done,) = [row for row in records if row['kind'] == 'sessions.flush_done']
    assert opened['session_id'] == session_id, opened
    assert opened['producer_id'] == requested['producer_id'] == done['producer_id']
    assert requested['session_id'] == done['session_id'] == session_id
    assert requested['request_id'] and done['request_id'] == requested['request_id'] and not done.get('error')
    assert records.index(opened) < records.index(requested) < records.index(done)
    print(f"Matched writer flush: {session_id} / {done['producer_id']} / {done['request_id']}", flush=True)


def main(launcher, driver, root):
    home = Path(os.environ['HOME']).resolve()
    assert root.is_relative_to(REPO / 'tmp'), 'use a disposable checkout-local fixture'
    assert home.is_relative_to(REPO / 'tmp'), 'do not use a personal installation'
    assert launcher.is_symlink() and launcher.resolve() == home / '.local/share/nefor/bin/nefor'
    root.mkdir()
    workspace = root / 'workspace'
    workspace.mkdir()
    (workspace / 's').mkdir()  # short relative TMPDIR for Darwin Unix sockets
    sessions = root / 'sessions'
    sessions.mkdir()
    base_env = {name: os.environ[name] for name in ('HOME', 'PATH', 'GIT_CONFIG_GLOBAL',
                'GIT_CONFIG_NOSYSTEM', 'GIT_CEILING_DIRECTORIES', 'GIT_TERMINAL_PROMPT')
                if name in os.environ}
    env = {**base_env, 'TMPDIR': 's', 'TERM': 'xterm-256color',
           'NEFOR_TEST_FAST_MOCK': '1', 'NEFOR_LOG_STDERR': '',
           'NEFOR_DEFAULT_PROVIDER': 'mock-plugin', 'NEFOR_DEFAULT_MODEL': 'mock-model',
           'NEFOR_PRIVATE_SESSION_REQUEST_ID': 'ambient-not-authority',
           'NEFOR_ENABLE_CHATGPT': '0', 'NEFOR_ENABLE_OLLAMA': '0', 'NEFOR_ENABLE_OPENROUTER': '0',
           'NEFOR_MOCK_PROVIDER_SCRIPT': str(REPO / 'tests/flows/F-startup/provider.lua')}

    def scenario(name, args, steps, *, handoffs=0):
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
                       env={**env, 'NEFOR_SESSIONS_DIR': str(sessions), 'NEFOR_LOG_FILE': str(log)}, check=True, timeout=55)
        transcript = log.read_text()
        assert transcript.count('reason=Session handoff') == handoffs, name
        assert ('plugin spawned plugin=nefor-tui' in transcript) is False, name
        assert 'plugin spawned plugin=mock-plugin' in transcript, name
        assert all(f'plugin spawned plugin={p}' not in transcript
                   for p in ('chatgpt', 'ollama', 'openrouter', 'openai-provider')), name
        (pty,) = artifacts.glob('*/pty.raw')
        assert pty.read_bytes().count(b'\x1b[?1049h') == 1, name
        assert not list((workspace / 's').iterdir()), name
        return transcript

    scenario('default', [], [wait('SAFE │ mock-model')])
    log = scenario('explicit-tui-prompt', [START, '--permission-mode', 'auto'],
                   [wait('AUTO │ mock-model'), wait(ANSWER), *submit('/new'), wait(WELCOME),
                    wait(ANSWER, False), wait('AUTO │ mock-model')], handoffs=1)
    assert log.count('lead turn completed') == 1
    (journal,) = sessions.glob('*.jsonl')
    prefix = journal.read_bytes()
    seed_name = journal.name
    completed(journal, b'', START, ANSWER)
    matched_flush(list(events(prefix)), journal.stem)
    assert sum(ANSWER in line and 'conversation.fact.recorded' in line for line in prefix.decode().splitlines()) == 1

    suffix = 'private'
    sessions = root / f'sessions-{suffix}'
    sessions.mkdir()
    journal = sessions / seed_name
    journal.write_bytes(prefix)
    log = scenario(f'cold-session-{suffix}', ['resume', journal.stem],
                   [wait(ANSWER)])
    assert 'lead turn completed' not in log
    replay = fresh_events(journal, prefix)
    (opened,) = [row for row in replay if row['kind'] == 'sessions.session_start']
    (resumed,) = [row for row in replay if row['kind'] == 'sessions.resume_done']
    assert resumed['replayed'] > 0 and not [row for row in replay if row['kind'] == 'agentic_loop.request_completed']
    for field in ('request_id', 'resume_id', 'producer_id'):
        assert opened[field] and opened[field] == resumed[field], (opened, resumed)
    assert opened['session_id'] == resumed['session_id'] == journal.stem
    before = journal.read_bytes()
    assert RECALLED.encode() not in before, suffix
    log = scenario(f'cold-resume-prompt-{suffix}', ['resume', journal.stem],
                   [wait(ANSWER), *submit(RESUME), wait(RECALLED)])
    completed(journal, before, RESUME, RECALLED)
    assert log.count('lead turn completed') == 1

    malformed = sessions / 'malformed.jsonl'
    corrupt = prefix.replace(journal.stem.encode(), b'malformed', 1) + b'not a JSON row\n'
    malformed.write_bytes(corrupt)
    bad_stamp = sessions / 'bad-stamp.jsonl'
    rows = [json.loads(line) for line in prefix.replace(journal.stem.encode(), bad_stamp.stem.encode()).splitlines()]
    for row in rows[1:]:
        recorded = json.loads(row['payload'])
        if recorded.get('from') == 'conversation-manager' and recorded['body']['kind'] == 'conversation.fact.recorded':
            recorded['ts'] = 'not-a-timestamp'
            row['payload'] = json.dumps(recorded)
            break
    else:
        raise AssertionError('missing recorded fact in stock journal')
    bad_stamp.write_text(''.join(json.dumps(row) + '\n' for row in rows))
    unusable = sessions / 'unusable.jsonl'
    unusable.mkdir()  # a directory at the exact journal path cannot be read as a journal
    def snapshot():
        return {p.name: p.read_bytes() if p.is_file() else None for p in sessions.glob('*.jsonl')}

    old = snapshot()
    for name, reason in [('missing', 'does not exist'), ('unusable', 'cannot read session JSONL line'),
                         ('malformed', 'invalid JSON at session line'), ('bad-stamp', 'not a valid ISO-8601 UTC timestamp')]:
        log = scenario(f'{name}-{suffix}', ['resume', name],
                       [wait(POPUP), wait(reason), key('Escape'), wait(POPUP, False)])
        assert 'lead turn completed' not in log
        assert snapshot() == old and list(unusable.iterdir()) == []

    recovery_args = ['resume', 'malformed', '--permission-mode', 'auto']
    before = journal.read_bytes()
    log = scenario(f'recover-resume-{suffix}', recovery_args,
                   [wait(POPUP), key('Escape'), wait(POPUP, False), *submit('/resume missing'),
                    wait('Session switch failed'), *submit(f'/resume {journal.stem}'), wait(ANSWER),
                    wait('AUTO │ mock-model'), *submit('Which model is running?'),
                    wait('Requested model: mock-model')], handoffs=1)
    assert log.count('lead turn completed') == 1
    completed(journal, before, 'Which model is running?', 'Requested model: mock-model')
    assert malformed.read_bytes() == corrupt

    new_steps = [{'kind': 'paste', 'text': '/new'}, wait('/new'), key('Enter'),
                 wait('/new', False), wait(WELCOME)]
    old_paths = set(sessions.glob('*.jsonl'))
    log = scenario(f'recover-new-{suffix}', recovery_args,
                   [wait(POPUP), key('Escape'), wait(POPUP, False), *new_steps,
                    wait('AUTO │ mock-model'), *submit('Which model is running?'),
                    wait('Requested model: mock-model')], handoffs=1)
    assert log.count('lead turn completed') == 1
    assert malformed.read_bytes() == corrupt
    (new_journal,) = set(sessions.glob('*.jsonl')) - old_paths
    completed(new_journal, b'', 'Which model is running?', 'Requested model: mock-model')

    sessions = root / 'sessions-cli'
    sessions.mkdir()

    result = subprocess.run([launcher, 'exec', '--one-shot', '--json', START],
                            env={**env, 'NEFOR_SESSIONS_DIR': str(sessions), 'NEFOR_LOG_FILE': str(root / 'direct-cli.log')}, cwd=workspace,
                            stdin=subprocess.DEVNULL, capture_output=True, check=True, timeout=20)
    frames = list(map(json.loads, result.stdout.splitlines()))
    ready, = [frame for frame in frames if frame.get('type') == 'ready']
    outcome, = [frame for frame in frames if frame.get('type') == 'turn_finished']
    assert any(frame.get('type') == 'flushed' for frame in frames)
    assert outcome['status'] == 'success' and outcome['answer'] == ANSWER
    persisted = sessions / (ready['session_id'] + '.jsonl')
    assert outcome['request_id'] == completed(persisted, b'', START, ANSWER)
    assert 'plugin spawned plugin=nefor-tui' not in result.stderr.decode()
    print('PASS: stock cold selectors, private recovery, and exec')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('launcher', type=lambda s: Path(s).absolute())
    for path in ('driver', 'output'):
        parser.add_argument(path, type=lambda s: Path(s).resolve())
    args = parser.parse_args()
    main(args.launcher, args.driver, args.output)
