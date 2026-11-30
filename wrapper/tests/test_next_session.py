"""Offline handoff check for an already-built target/debug on Unix."""

import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile


TESTS = Path(__file__).resolve().parent
REPO = TESTS.parent.parent
DEBUG = REPO / "target" / "debug"
TIMEOUT = 20


def read_jsonl(path):
    raw = path.read_bytes()
    assert raw.endswith(b"\n"), f"incomplete JSONL: {path}"
    return [json.loads(line) for line in raw.splitlines()]


def version(binary, root, env):
    return subprocess.run(
        [binary, "--version"], cwd=root, env=env, stdin=subprocess.DEVNULL,
        capture_output=True, text=True, check=True, timeout=5,
    ).stdout.strip()


def run_wrapper(wrapper, root, env):
    # Avoid pipes held open by descendants defeating the timeout.
    with (root / "output.log").open("wb") as output:
        process = subprocess.Popen(
            [wrapper, "data", "config"], cwd=root, env=env, start_new_session=True,
            stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT,
        )
        try:
            status = process.wait(timeout=TIMEOUT)
        except (subprocess.TimeoutExpired, KeyboardInterrupt):
            # Give the wrapper a chance to reap the engine and remove its socket.
            process.terminate()
            try:
                process.wait(timeout=2)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                process.wait(timeout=2)
            raise
    assert status == 0, f"wrapper exited with status {status}"


def verify_handoff(root, expected_version):
    events = read_jsonl(root / "trace.jsonl")
    assert [row["event"] for row in events] == [
        "first.boot", "accepted", "first.shutdown", "second.boot", "replayed", "second.shutdown",
    ], events
    first, accepted, stopped_first, second, replayed, stopped_second = events
    assert first["pid"] != second["pid"], "handoff must start a different engine process"
    assert first["pid"] == stopped_first["pid"] and second["pid"] == stopped_second["pid"]
    for boot in (first, second):
        assert boot["executable"] == str(root / "data/bin/nefor-engine"), boot
        assert "nefor " + boot["version"] == expected_version, boot
        assert not (root / boot["argv"][1]).exists(), "wrapper left a channel socket behind"
    session_id = accepted["session_id"]
    assert session_id == second["argv"][3] == replayed["session_id"], events
    assert second["argv"][4:] == ["--permission-mode", "auto"], second
    assert replayed["texts"] == ["before-request", "after-ack"], replayed

    session = root / "data/sessions" / f"{session_id}.jsonl"
    assert list(session.parent.glob("*.jsonl")) == [session], "expected one resumed session file"
    header, *rows = read_jsonl(session)
    assert header["_session"] is True and header["session_id"] == session_id, header
    bodies = [json.loads(row["payload"])["body"] for row in rows]
    assert [(body["kind"], body["text"]) for body in bodies] == [
        ("chat.input.submit", "before-request"),
        ("chat.input.submit", "after-ack"),
        ("chat.input.submit", "after-resume"),
    ], bodies


def print_diagnostics(root):
    for name in ("trace.jsonl", "output.log"):
        path = root / name
        if path.exists():
            with path.open("rb") as log:
                log.seek(max(0, path.stat().st_size - 8192))
                print(f"--- {name} (tail) ---\n{log.read(8192).decode(errors='replace')}", file=sys.stderr)


def main():
    if not __debug__:
        raise SystemExit("Run the fixture without Python optimization (it uses assertions).")
    names = {"nefor": "nefor-engine", "nefor-wrapper": "nefor", "nefor-connector": "nefor-connector"}
    for name in names:
        binary = DEBUG / name
        if not binary.is_file() or not os.access(binary, os.X_OK):
            raise SystemExit(f"Missing executable {binary}; this fixture expects prebuilt debug binaries.")

    scratch = REPO / "tmp"
    scratch.mkdir(exist_ok=True)
    if scratch.resolve() != scratch:
        raise SystemExit(f"Refusing to stage into a symlink: {scratch}")
    with tempfile.TemporaryDirectory(prefix="wrapper-next-session.", dir=scratch) as work:
        root = Path(work)
        bin_dir = root / "data/bin"
        bin_dir.mkdir(parents=True)
        for name, staged_name in names.items():
            shutil.copy2(DEBUG / name, (root if name == "nefor-wrapper" else bin_dir) / staged_name)
        (root / "config").mkdir()
        shutil.copyfile(TESTS / "next_session/init.lua", root / "config/init.lua")
        for name in ("home", "xdg-config", "xdg-data", "xdg-cache", "xdg-state", "tmp"):
            (root / name).mkdir()
        # Relative wrapper arguments and TMPDIR keep AF_UNIX paths short even
        # when the worktree itself lives under a long absolute path.
        env = {
            "PATH": "/usr/bin:/bin", "HOME": str(root / "home"),
            "XDG_CONFIG_HOME": str(root / "xdg-config"),
            "XDG_DATA_HOME": str(root / "xdg-data"),
            "XDG_CACHE_HOME": str(root / "xdg-cache"),
            "XDG_STATE_HOME": str(root / "xdg-state"),
            "TMPDIR": "tmp", "NEFOR_LOG_STDERR": "1", "RUST_LOG": "info",
            "FIXTURE_LUA_ROOT": str(REPO / "lua"),
            "FIXTURE_TRACE": str(root / "trace.jsonl"),
        }
        try:
            public = DEBUG / "nefor"
            original = version(public, root, env)
            assert original.startswith("nefor "), original
            run_wrapper(root / "nefor", root, env)
            verify_handoff(root, original)
            assert version(bin_dir / "nefor-engine", root, env) == original
            assert version(public, root, env) == original
        except Exception:
            print_diagnostics(root)
            raise
    print("PASS: accepted next_session, reaped first engine, and resumed the complete transcript")


if __name__ == "__main__":
    main()
