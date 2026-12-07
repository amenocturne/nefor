# Real wrapper, stock TUI and stock chat reducer; fixture generations on the
# connector socket. This does not claim installed or journal replay evidence.
import json
import os
import shlex
import socket
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
CHAT = REPO / 'examples/nefor-agent/chat/init.lua'


def generation():
    root = Path(sys.argv[5])
    assert sys.argv[6:8] == ['run', '--channel'], sys.argv
    tail = sys.argv[9:]
    with (root / 'starts').open('a') as log:
        print(json.dumps(tail), file=log)
    request_id = os.environ.get('NEFOR_PRIVATE_SESSION_REQUEST_ID')
    with socket.socket(socket.AF_UNIX) as conn:
        conn.connect(sys.argv[8])
        def send(body):
            env = dict(type='event', ts='2026-01-01T00:00:00Z', **{'from': 'sessions'}, body=body)
            conn.sendall(json.dumps(env).encode() + b'\n')

        opening = dict(kind='sessions.session_start', producer_id='replacement' if request_id else 'original',
                       session_id='fixture-new' if request_id else 'fixture-old')
        if request_id:
            assert request_id.startswith('executor-recovery-'), request_id
            assert tail == ['--resume', 'fixture-old', '--mode', 'safe'], tail
            opening.update(request_id=request_id, session_id=tail[1], from_resume=True,
                           resume_id='fixture-resume')
        send(opening)
        if request_id:
            send(dict(kind='sessions.resume_done', producer_id=opening['producer_id'],
                      session_id=opening['session_id'], request_id=request_id,
                      resume_id=opening['resume_id'], replayed=0))
        with conn.makefile() as lines:
            for line in lines:
                frame = json.loads(line)
                with (root / 'inputs').open('a') as log:
                    print(json.dumps(frame), file=log)
                if 'frontend_quit' in frame:
                    assert request_id, frame
                    break
                body = frame.get('input', {})
                if body.get('kind') == 'chat.input.submit':
                    assert not request_id and body.get('text') == 'lose fixture', frame
                    break
        if request_id or tail != ['unknown']:
            status = dict(wait={'exit': 0 if request_id else 29}, host_finished=bool(request_id),
                          selected_status=0 if request_id else None, drain='completed',
                          persistence='not_requested', settlement='no_outstanding' if request_id else 'unresolved')
            Path(os.environ['NEFOR_PRIVATE_EXECUTOR_REPORT']).write_text(json.dumps(status) + '\n')
    return 0 if request_id else 19


def main(wrapper, tui, driver, work):
    for variant in ('recover', 'unknown'):
        root = work / variant
        root.mkdir(parents=True)
        for name in ('bin', 's'):
            (root / name).mkdir()
        (root / 'bin/nefor-tui').symlink_to(tui)
        engine = root / 'bin/nefor-engine'
        engine.write_text('#!/bin/sh\nexec ' + shlex.join([sys.executable, __file__, 'engine']) + ' "$@"\n')
        engine.chmod(0o700)

        def wait(text):
            return dict(kind='wait_text', text=text, timeout_ms=10000)

        def submit(text, kind='type'):
            return [dict(kind=kind, text=text), dict(kind='key', key='Enter')]

        known = variant == 'recover'
        steps = [wait('Welcome to the example config!'), *submit('lose fixture', 'paste'),
                 wait('Lua executor lost (OS exit 29).' if known else 'Lua executor lost (OS wait unknown).'),
                 wait('Tracked settlement: unresolved.' if known else 'Tracked settlement: unknown.'),
                 wait('Peer teardown: completed.' if known else 'Peer teardown: unknown.'),
                 wait('outcomes are unknown.'), *submit('blocked prompt'), *submit('/resume fixture-old', 'paste')]
        if known:
            steps += [*submit('/resume fixture-old'), wait('Waiting for provider status…'), *submit('/quit', 'paste')]
        else:
            steps += [*submit('/new'), wait('Recovery unavailable'), *submit('/quit')]
        steps += [dict(kind='wait_exit', timeout_ms=10000), dict(kind='assert_exit_code', expected=0)]
        scenario = root / 'scenario.json'
        scenario.write_text(json.dumps(dict(name=variant, steps=steps, command=dict(
            argv=[str(wrapper), '--detached', str(root), str(root), str(CHAT), '--', variant],
            cwd=str(root), cols=120, rows=28))))
        artifacts = root / 'artifacts'
        env = dict(HOME=str(root), TERM='xterm-256color', TMPDIR='s', PATH='/usr/bin:/bin',
                   NEFOR_DEV_DIR=str(REPO), NEFOR_RUNTIME_ROOT=str(REPO))
        subprocess.run([driver, 'run-script', scenario, '--artifacts-dir', artifacts], env=env,
                       check=True, timeout=50)
        starts = [json.loads(row) for row in (root / 'starts').read_text().splitlines()]
        assert starts == ([[variant], ['--resume', 'fixture-old', '--mode', 'safe']] if known else [[variant]]), starts
        inputs = [json.loads(row) for row in (root / 'inputs').read_text().splitlines()]
        assert [x['input']['text'] for x in inputs if x.get('input', {}).get('kind') == 'chat.input.submit'] == ['lose fixture']
        assert not any('next_session' in row for row in inputs), inputs
        (raw,) = artifacts.glob('*/pty.raw')
        assert raw.read_bytes().count(b'\x1b[?1049h') == raw.read_bytes().count(b'\x1b[?1049l') == 1
        assert not list((root / 's').iterdir())


if __name__ == '__main__':
    if sys.argv[1] == 'engine':
        sys.exit(generation())
    main(*(Path(arg).resolve() for arg in sys.argv[1:]))
