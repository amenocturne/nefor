"""Offline handoff check for an already-built target/debug on Unix."""

import json
import os
from pathlib import Path
import shlex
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
    return status


def stage_connector(connector, case):
    if case == "spawn-failure":
        connector.unlink()
    elif case != "success":
        real = connector.with_name("real-connector")
        connector.rename(real)
        if case == "connect-failure":
            # Run the real connector against a nonexistent path.
            command = f'exec {shlex.quote(str(real))} "$1.missing"'
        else:
            assert case == "lost-ack"
            # A pipe with no reader guarantees EPIPE when the connector
            # forwards the wrapper's ACK, without racing a socket close.
            redirect = (
                "import os, sys; r, w = os.pipe(); os.close(r); "
                "os.dup2(w, 1); os.close(w); os.execv(sys.argv[1], sys.argv[1:])"
            )
            command = f'exec {shlex.join([sys.executable, "-c", redirect, str(real)])} "$1"'
        connector.write_text(f"#!/bin/sh\n{command}\n")
        connector.chmod(0o755)


def verify_failure(root, status, case):
    assert status > 0, f"expected a visible wrapper failure, got status {status}"
    boot, stopped = read_jsonl(root / "trace.jsonl")
    assert boot["event"] == "first.boot" and stopped["event"] == "first.shutdown"
    assert boot["pid"] == stopped["pid"], (boot, stopped)
    try:
        os.kill(boot["pid"], 0)
    except ProcessLookupError:
        pass
    else:
        raise AssertionError(f"engine PID {boot['pid']} still exists")
    assert not Path(boot["argv"][1]).exists(), "wrapper left a channel socket behind"
    output = (root / "output.log").read_text()
    assert "private engine exited with exit status: 1" in output, output
    if case == "spawn-failure":
        assert "failed to spawn" in output, output
    else:
        assert "connector exited before acceptance, code 1" in output, output
        expected = {"connect-failure": "No such file or directory", "lost-ack": "Broken pipe"}
        assert expected[case] in output, output


def verify_handoff(root, expected_version):
    events = read_jsonl(root / "trace.jsonl")
    assert [row["event"] for row in events] == [
        "first.boot", "accepted", "first.shutdown", "second.boot", "replayed", "late", "second.shutdown",
    ], events
    first, accepted, stopped_first, second, replayed, late, stopped_second = events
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
    early_rows = replayed["rows"]
    assert early_rows == late["rows"] == rows[:len(early_rows)]
    assert all("historical" not in row for row in rows)
    assert late["texts"] == replayed["texts"]
    assert late["watermark"] == replayed["watermark"] == 1
    assert any(row["target"] == "fixture-idle" and row["payload"] == "  opaque payload \t"
               for row in early_rows if "target" in row)
    def bodies(log):
        return [json.loads(row["payload"])["body"] for row in log
                if row["payload"].startswith("{")]
    all_bodies = bodies(rows)
    assert [body["text"] for body in all_bodies if body["kind"] == "chat.input.submit"] == [
        "before-request", "after-ack", "after-resume",
    ]
    assert [body["resume_id"] for body in all_bodies if body["kind"] == "sessions.resume_done"][0] == "stale"
    assert [body["label"] for body in bodies(early_rows) if "label" in body] == ["first"] * 4
    assert [body["label"] for body in bodies(rows[len(early_rows):]) if "label" in body] == ["second"] * 4
    assert sum(body["kind"] == "conversation.fact.recorded" for body in all_bodies) == 1



def print_diagnostics(root):
    for name in ("trace.jsonl", "output.log"):
        path = root / name
        if path.exists():
            with path.open("rb") as log:
                log.seek(max(0, path.stat().st_size - 8192))
                print(f"--- {name} (tail) ---\n{log.read(8192).decode(errors='replace')}", file=sys.stderr)


def run_case(case):
    if not __debug__:
        raise SystemExit("Run the fixture without Python optimization (it uses assertions).")
    names = {"nefor": "nefor-engine", "nefor-wrapper": "nefor", "nefor-connector": "nefor-connector"}
    for name in names:
        binary = DEBUG / name
        if not binary.is_file() or not os.access(binary, os.X_OK):
            raise SystemExit(f"Missing executable {binary}; this fixture expects prebuilt debug binaries.")

    scratch = Path(tempfile.gettempdir()).resolve()
    scratch.mkdir(exist_ok=True)
    if scratch.resolve() != scratch:
        raise SystemExit(f"Refusing to stage into a symlink: {scratch}")
    with tempfile.TemporaryDirectory(prefix="wrapper-next-session.", dir=scratch) as work:
        root = Path(work)
        bin_dir = root / "data/bin"
        bin_dir.mkdir(parents=True)
        for name, staged_name in names.items():
            shutil.copy2(DEBUG / name, (root if name == "nefor-wrapper" else bin_dir) / staged_name)
        stage_connector(bin_dir / "nefor-connector", case)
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
            status = run_wrapper(root / "nefor", root, env)
            if case == "success":
                assert status == 0, f"wrapper exited with status {status}"
                verify_handoff(root, original)
            else:
                verify_failure(root, status, case)
            assert version(bin_dir / "nefor-engine", root, env) == original
            assert version(public, root, env) == original
        except Exception:
            print_diagnostics(root)
            raise
    print(f"PASS: {case}", flush=True)


if __name__ == "__main__":
    cases = ("success", "spawn-failure", "connect-failure", "lost-ack")
    if len(sys.argv) == 2 and sys.argv[1] in cases:
        cases = (sys.argv[1],)
    elif len(sys.argv) != 1:
        raise SystemExit(f"Expected one of {', '.join(cases)} or no arguments")
    for case in cases:
        run_case(case)
