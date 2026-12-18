from process_helpers import terminal
"""Offline handoff check for an already-built target/debug on Unix."""

import json
import os
from pathlib import Path
import shutil
import select
import signal
import socket
import subprocess
import sys
import tempfile
import time


TESTS = Path(__file__).resolve().parent
REPO = TESTS.parent.parent
DEBUG = Path(os.environ.get("CARGO_TARGET_DIR", REPO / "target")).resolve() / "debug"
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


def run_wrapper(wrapper, root, env, *extra_args, stderr_only=False, stderr_fd=None, listener=None):
    # Avoid pipes held open by descendants defeating the timeout.
    master, slave, claim = terminal()
    with master, slave, (root / "output.log").open("wb") as output:
        process = subprocess.Popen(
            [wrapper, "--data-dir", "data", "--config", "config", *extra_args], cwd=root, env=env, preexec_fn=claim,
            stdin=slave,
            stdout=subprocess.DEVNULL if stderr_only else output,
            stderr=stderr_fd if stderr_fd is not None else (output if stderr_only else subprocess.STDOUT),
        )
        try:
            if listener is not None:
                # Read the request, then disconnect without acknowledging it.
                with listener.accept()[0] as peer, peer.makefile("rb") as stream:
                    peer.settimeout(TIMEOUT)
                    request = json.loads(stream.readline())
                    assert request["next_session"]["resume"]
            # Drain the renderer so a full PTY cannot block terminal restoration.
            deadline = time.monotonic() + TIMEOUT
            while process.poll() is None:
                if time.monotonic() >= deadline:
                    raise subprocess.TimeoutExpired(process.args, TIMEOUT)
                if select.select([master], [], [], 0.05)[0]:
                    os.read(master.fileno(), 65536)
            status = process.returncode
        except BaseException:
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
    assert not (root / boot["argv"][1]).exists(), "wrapper left a channel socket behind"
    # The wrapper reports the exit only if its frontend ran; the config's
    # diagnostic and the nonzero status are the result either way.
    output = (root / "output.log").read_text()
    expected = {"connect-failure": "No such file or directory", "lost-ack": "peer closed"}
    assert "handoff channel closed: " + expected[case] in output, output


def verify_handoff(root, expected_version, large):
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
    # The replacement gets the launch mode, not the one the session asked for.
    assert second["argv"][4:] == ["--mode", "safe"], second
    assert replayed["texts"] == ["before-request", "after-ack"], replayed

    session = root / "data/sessions" / f"{session_id}.jsonl"
    assert list(session.parent.glob("*.jsonl")) == [session], "expected one resumed session file"
    header, *rows = read_jsonl(session)
    assert header["_session"] is True and header["session_id"] == session_id, header
    early_rows = read_jsonl(root / "fold-early.jsonl")
    assert early_rows == read_jsonl(root / "fold-late.jsonl") == rows[:len(early_rows)]
    assert replayed["count"] == late["count"] == replayed["replayed"] == late["replayed"] == len(early_rows)
    assert replayed["resume_id"] == late["resume_id"] != "stale"
    if large:
        snapshot = (root / "before.jsonl").read_bytes()
        assert len(snapshot) > 18 * 1024 * 1024
        print(f"Imported {len(early_rows)} rows from {len(snapshot)} bytes")
        assert snapshot == (root / "after-import.jsonl").read_bytes()
        assert session.read_bytes().startswith(snapshot)
        assert early_rows == read_jsonl(root / "before.jsonl")[1:]
        assert max(len(row["payload"].encode()) for row in early_rows) == 16 * 1024 * 1024 - 1
    # The gate actor forwarded the live mode change of each phase, and never a
    # saved row after the resume.
    for phase in ("first", "second"):
        peer = [row["body"] for row in read_jsonl(root / f"peer-{phase}.jsonl")]
        assert [(body["kind"], body.get("label")) for body in peer] == [("tool-gate.set_mode", phase)], peer
    assert all("historical" not in row for row in rows)
    assert late["texts"] == replayed["texts"]
    original = json.loads((root / "original-projection.json").read_bytes())
    assert "restored canonical text" in json.dumps(original["context"])
    for fold in (replayed, late):
        assert fold["projection"] == original["projection"]
        assert fold["context"] == original["context"]
        assert fold["watermark"] == 5 and fold["active"] == "fixture-conversation"
        assert fold["ordinary_missing"], "example agent's ordinary subscription must not receive imported facts"
        assert not fold["emitted"], "import must not publish replacement facts or projections"
    assert any(row["target"] == "fixture-idle" and row["payload"] == "  opaque payload \t"
               for row in early_rows if "target" in row)
    def bodies(log):
        return [json.loads(row["payload"])["body"] for row in log
                if row["payload"].startswith("{")]
    all_bodies = bodies(rows)
    fresh = rows[len(early_rows):]
    starts = [body for body in bodies(fresh) if body["kind"] == "sessions.session_start"]
    dones = [body for body in bodies(fresh) if body["kind"] == "sessions.resume_done"]
    assert [body["resume_id"] for body in starts] == [replayed["resume_id"]]
    assert [body["resume_id"] for body in dones] == [replayed["resume_id"]]
    assert all(row["payload"].startswith("{") for row in fresh)
    assert [body["text"] for body in all_bodies if body["kind"] == "chat.input.submit"] == [
        "before-request", "after-ack", "after-resume",
    ]
    assert [body["resume_id"] for body in all_bodies if body["kind"] == "sessions.resume_done"][0] == "stale"
    assert [body["label"] for body in bodies(early_rows) if "label" in body] == ["first"] * 4
    assert [body["label"] for body in bodies(rows[len(early_rows):]) if "label" in body] == ["second"] * 4
    assert sum(body["kind"] == "conversation.fact.recorded" for body in all_bodies) == 5
    assert [body["index"] for body in all_bodies if body["kind"] == "fixture.burst"] == (
        list(range(1, 1101)) if large else []
    )



def verify_invalid_tail(root, status):
    assert status > 0, "invalid batch must fail the replacement engine"
    events = read_jsonl(root / "trace.jsonl")
    assert [row["event"] for row in events] == [
        "first.boot", "accepted", "first.shutdown", "second.boot", "rejected", "second.shutdown",
    ], events
    assert "Session import failed" in events[4]["message"], events[4]
    assert "missing field" in events[4]["message"], events[4]
    snapshots = list((root / "data/sessions").glob("*.jsonl"))
    assert len(snapshots) == 1
    snapshot = (root / "before.jsonl").read_bytes()
    assert len(snapshot) > 18 * 1024 * 1024
    assert snapshots[0].read_bytes() == snapshot
    assert (root / "fold-early.jsonl").read_bytes() == b""
    assert not (root / "fold-late.jsonl").exists()
    assert "invalid batch exposed" not in (root / "output.log").read_text()


def print_diagnostics(root):
    for name in ("trace.jsonl", "output.log", "peer-first.jsonl", "peer-second.jsonl"):
        path = root / name
        if path.exists():
            with path.open("rb") as log:
                log.seek(max(0, path.stat().st_size - 8192))
                print(f"--- {name} (tail) ---\n{log.read(8192).decode(errors='replace')}", file=sys.stderr)


def run_case(case):
    if not __debug__:
        raise SystemExit("Run the fixture without Python optimization (it uses assertions).")
    names = ("nefor", "nefor-engine", "nefor-lua-executor")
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
        for name in names:
            shutil.copy2(DEBUG / name, bin_dir / name)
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
            "FIXTURE_CASE": case,
            "FIXTURE_TRACE": str(root / "trace.jsonl"),
        }
        try:
            public = DEBUG / "nefor"
            original = version(public, root, env)
            assert original.startswith("nefor "), original
            if case == "connect-failure":
                env["FIXTURE_CHANNEL"] = "missing.sock"
            if case == "lost-ack":
                env["FIXTURE_CHANNEL"] = "peer.sock"
                with socket.socket(socket.AF_UNIX) as listener:
                    listener.bind(str(root / "peer.sock"))
                    listener.listen()
                    listener.settimeout(TIMEOUT)
                    status = run_wrapper(bin_dir / "nefor", root, env, listener=listener)
            else:
                status = run_wrapper(bin_dir / "nefor", root, env)
            if case in ("success", "large"):
                assert status == 0, f"wrapper exited with status {status}"
                verify_handoff(root, original, case == "large")
            elif case == "large-invalid-tail":
                verify_invalid_tail(root, status)
            else:
                verify_failure(root, status, case)
            assert version(public, root, env) == original
        except Exception:
            print_diagnostics(root)
            raise
    print(f"PASS: {case}", flush=True)


if __name__ == "__main__":
    cases = ("success", "large", "large-invalid-tail", "connect-failure", "lost-ack")
    if len(sys.argv) == 2 and sys.argv[1] in cases:
        cases = (sys.argv[1],)
    elif len(sys.argv) != 1:
        raise SystemExit(f"Expected one of {', '.join(cases)} or no arguments")
    for case in cases:
        run_case(case)
