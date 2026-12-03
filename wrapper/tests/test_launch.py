"""Check staged wrapper argv and request env at the Unix process boundary."""

import json
import os
from pathlib import Path
import shlex
import shutil
import socket
import sys
import tempfile

from test_next_session import DEBUG, REPO, print_diagnostics, run_wrapper


REQUEST_ENV = "NEFOR_PRIVATE_SESSION_REQUEST_ID"
STALE_REQUEST = "stale-request-123"
HANDOFF_REQUEST = "handoff-request-456"
COLD_ARGS = [b"--resume", b"cold-session", b"--mode", b"auto"]
# The fake engine checks byte-for-byte forwarding; it does not parse example agent flags.
COLD_WITH_PROMPT = [*COLD_ARGS, b"--prompt", b"line one\nline two \xff", b"--", b""]
CASES = {"cold": COLD_ARGS, "cold-with-prompt": COLD_WITH_PROMPT, "legacy": []}


def engine(case, argv):
    root = Path.cwd()
    assert argv[:5] == ["--config", str(root / "config"), "--data-dir", str(root / "data"), "run"], argv
    assert argv[5] == "--channel", argv
    channel = Path(argv[6])
    args = list(map(os.fsencode, argv[7:]))
    request = os.environ.get(REQUEST_ENV)
    if Path("initial.channel").exists():
        with open("replacement.channel", "x") as record:
            print(channel, file=record)
        assert args == [b"--resume", b"selected-session", b"--mode", b"safe"], args
        assert request == (None if case == "legacy" else HANDOFF_REQUEST), request
        return

    with open("initial.channel", "x") as record:
        print(channel, file=record)
    assert args == CASES[case], args
    assert REQUEST_ENV not in os.environ, request
    handoff = {"resume": "selected-session", "permission_mode": "safe"}
    if case != "legacy":
        handoff["request_id"] = HANDOFF_REQUEST
    with socket.socket(socket.AF_UNIX) as conn, conn.makefile("rb") as incoming:
        conn.connect(str(channel))
        conn.sendall(json.dumps({"next_session": handoff}).encode() + b"\n")
        assert incoming.readline() == b'{"accepted":true}\n'


def run_case(case):
    with tempfile.TemporaryDirectory(prefix="wrapper-launch.", dir=REPO / "tmp") as work:
        root = Path(work)
        bin_dir = root / "data/bin"
        bin_dir.mkdir(parents=True)
        (root / "config").mkdir()
        (root / "tmp").mkdir()
        wrapper = root / "nefor"
        shutil.copy2(DEBUG / "nefor-wrapper", wrapper)
        child = bin_dir / "nefor-engine"
        command = shlex.join([sys.executable, __file__, "--child", case])
        child.write_text(f'#!/bin/sh\nexec {command} "$@"\n')
        child.chmod(0o755)
        env = {"PATH": "/usr/bin:/bin", "TMPDIR": "tmp", "PYTHONDONTWRITEBYTECODE": "1",
               REQUEST_ENV: STALE_REQUEST}
        extra = [b"--", *CASES[case]] if case != "legacy" else []
        try:
            assert run_wrapper(wrapper, root, env, *extra) == 0
            initial = root / (root / "initial.channel").read_text().strip()
            replacement = root / (root / "replacement.channel").read_text().strip()
            assert initial != replacement
            assert not initial.exists() and not replacement.exists()
        except Exception:
            print_diagnostics(root)
            raise
    print(f"PASS: {case}", flush=True)


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without Python optimization (the fixtures use assertions).")
    if sys.argv[1:2] == ["--child"]:
        case, *argv = sys.argv[2:]
        engine(case, argv)
    else:
        cases = sys.argv[1:] or CASES
        (REPO / "tmp").mkdir(exist_ok=True)
        for case in cases:
            run_case(case)
