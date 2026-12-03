"""Offline process/PTY lifetime checks for a prebuilt debug wrapper on Unix."""

import argparse
import os
from pathlib import Path
import pty
import select
import shlex
import shutil
import signal
import socket
import sys
import tempfile
import termios
import tty

from test_launch import COLD_ARGS, REQUEST_ENV, STALE_REQUEST
from test_next_session import DEBUG, REPO, print_diagnostics, run_wrapper


STARTUP_EXITS = {"startup-failure": 23, "startup-exit-2": 2, "startup-exit-37": 37}
INVALID_ARG = b"--invalid-fixture-arg"
STARTUP_STDERR = "fixture: invalid example agent argument --invalid-fixture-arg"
ENTER_ALT = b"\x1b[?1049h"
LEAVE_ALT = b"\x1b[?1049l"
CONNECTED_FAILURE_STDERR = "fixture: engine failed after ordered shutdown"
RESTORED_STDERR = "fixture: terminal restored"
CASES = {
    **{case: f"private engine exited with exit status: {code}" for case, code in STARTUP_EXITS.items()},
    "spawn-failure": "launching private engine",
    "frontend-spawn-failure": "launching the terminal frontend",
    "invalid-script": "resolving terminal frontend script config/missing.lua",
    "delayed-connection": None,
    "switch": None,
    "engine-failure-with-cleanup-error": "private engine exited with exit status: 37",
    "relay-failure": "relaying private channel",
    "terminal-first": None,
    "engine-first": None,
    "engine-failure": "private engine exited with exit status: 24",
    "terminal-failure": "terminal frontend exited with exit status: 25",
    "terminate": "terminated",
    "interrupt": "interrupted",
}
HANDOFF_CASES = {
    "handoff-terminal-exit": None,
    "handoff-terminal-failure": "terminal frontend exited with exit status: 25",
    "handoff-engine-failure": "private engine exited with exit status: 24",
}
CASES.update(HANDOFF_CASES)
ENGINE_EXITS = {**STARTUP_EXITS, "engine-failure": 24, "handoff-engine-failure": 24,
                "engine-failure-with-cleanup-error": 37}
QUIT_CASES = ("terminal-first", "engine-failure")
NO_TERMINAL_CASES = (*STARTUP_EXITS, "spawn-failure", "frontend-spawn-failure", "invalid-script")
HANDOFF = b'{"next_session":{"resume":"saved","permission_mode":"auto"}}\n'
ACK = b'{"accepted":true}\n'
DISPLAY = b'{"event":{"text":"ready"}}\n'
REPLACEMENT_DISPLAY = b'{"event":{"text":"replacement"}}\n'
FINAL_INPUT = b'{"input":{"kind":"chat.interrupt_all"}}\n'
QUIT = b'{"frontend_quit":true}\n'


def boot(role):
    # Exclusive creation also rejects an accidental restart.
    with open(f"{role}.pid", "x") as file:
        print(os.getpid(), file=file)


def mark(name):
    Path(name).touch()


def send_gate(name):
    with open(name, "wb", buffering=0) as gate:
        gate.write(b"1")


def read_gate(name):
    with open(name, "rb", buffering=0) as gate:
        assert gate.read(1) == b"1"


def release_terminal_and_wait_for_exit():
    # Register while the TUI is still held at the FIFO. Pipe EOF and a marker
    # written by the TUI would not prove it has actually exited.
    pid = int(Path("terminal.pid").read_text())
    if hasattr(select, "kqueue"):
        event = select.kevent(pid, filter=select.KQ_FILTER_PROC,
                             flags=select.KQ_EV_ADD | select.KQ_EV_ONESHOT,
                             fflags=select.KQ_NOTE_EXIT)
        queue = select.kqueue()
        try:
            queue.control([event], 0)
            send_gate("tui-exit")
            events = queue.control(None, 1)
            assert len(events) == 1 and events[0].fflags & select.KQ_NOTE_EXIT, events
        finally:
            queue.close()
    else:
        fd = os.pidfd_open(pid)
        try:
            send_gate("tui-exit")
            assert select.select([fd], [], [])[0] == [fd]
        finally:
            os.close(fd)


def engine(case, argv):
    if Path("engine.pid").exists():
        boot("replacement")
        assert case == "switch", "unexpected replacement engine"
        assert Path("engine-shutdown").exists()
        assert_reaped(Path.cwd(), "engine")
        assert argv[5] == "--channel" and argv[7:] == ["--resume", "saved", "--mode", "auto"], argv
        assert argv[6] != Path("channel.path").read_text()
        Path("replacement.channel").write_text(argv[6])
        with socket.socket(socket.AF_UNIX) as conn, conn.makefile("rb") as incoming:
            conn.connect(argv[6])
            conn.sendall(REPLACEMENT_DISPLAY)
            assert incoming.readline() == FINAL_INPUT
        return 0
    boot("engine")
    assert argv[5] == "--channel", argv
    expected_args = []
    if case == "terminal-first":
        expected_args = COLD_ARGS
    elif case in STARTUP_EXITS:
        expected_args = [INVALID_ARG]
    assert list(map(os.fsencode, argv[7:])) == expected_args, argv
    channel = argv[6]
    Path("channel.path").write_text(channel)
    if case in STARTUP_EXITS or case == "delayed-connection":
        assert termios.tcgetattr(sys.stderr)[3] & termios.ICANON
        assert not Path("terminal.pid").exists()
        if case in STARTUP_EXITS:
            print(STARTUP_STDERR, file=sys.stderr, flush=True)
            return STARTUP_EXITS[case]
        # An eager exec necessarily fails: only this engine can put the TUI
        # at its expected path, after observing the pre-connect terminal.
        Path("data/bin/held-tui").rename("data/bin/nefor-tui")
        mark("engine-pre-connect")
    with socket.socket(socket.AF_UNIX) as conn, conn.makefile("rb") as incoming:
        conn.connect(channel)
        if case == "frontend-spawn-failure":
            signal.pause()  # Spawn failure must stop/reap a still-live engine.
            raise AssertionError("unexpected wakeup")
        # Even with no display frame yet, the accepted connection must start
        # the TUI. For connected faults, this also proves the TUI is in raw mode.
        read_gate("tui-ready")
        if case == "relay-failure":
            conn.sendall(b"not json\n")
            signal.pause()  # Stay alive until the wrapper kills and reaps us.
            raise AssertionError("unexpected wakeup")
        conn.sendall(DISPLAY)
        assert incoming.readline() == FINAL_INPUT
        if case in ("terminate", "interrupt"):
            signum = signal.SIGTERM if case == "terminate" else signal.SIGINT
            os.kill(os.getppid(), signum)
            signal.pause()  # The wrapper must explicitly stop and reap us.
            raise AssertionError("unexpected wakeup")
        if case in HANDOFF_CASES or case == "switch":
            conn.sendall(HANDOFF)
            assert incoming.readline() == ACK
            mark("ack-received")
            if case in HANDOFF_CASES:
                release_terminal_and_wait_for_exit()
                mark("terminal-exited-before-flush")
                conn.sendall(DISPLAY)  # Final frame still belongs to the old engine.
            conn.shutdown(socket.SHUT_WR)
            assert incoming.read() == b"", "wrapper sent input or quit after ACK"
            mark("engine-shutdown")
        if case in QUIT_CASES:
            # This is an observed orderly quit, not merely socket EOF.
            assert incoming.readline() == QUIT
            mark("quit-received")
    if case in ("engine-failure", "handoff-engine-failure"):
        print(CONNECTED_FAILURE_STDERR, file=sys.stderr, flush=True)
        return 24
    if case == "engine-failure-with-cleanup-error":
        print(CONNECTED_FAILURE_STDERR, file=sys.stderr, flush=True)
        return 37
    return 0


def terminal(case, argv):
    boot("terminal")
    assert REQUEST_ENV not in os.environ, os.environ.get(REQUEST_ENV)
    assert argv[:2] == ["--private-channel", "--script"] and len(argv) == 3, argv
    assert Path(argv[2]) == Path("config/ui.lua").resolve(), argv
    fd = sys.stderr.fileno()
    original = termios.tcgetattr(fd)
    try:
        tty.setraw(fd)
        assert termios.tcgetattr(fd) != original
        os.write(fd, ENTER_ALT)
        if case not in NO_TERMINAL_CASES:
            send_gate("tui-ready")
        if case not in NO_TERMINAL_CASES and case != "relay-failure":
            assert sys.stdin.buffer.readline() == DISPLAY
            sys.stdout.buffer.write(FINAL_INPUT)
            sys.stdout.buffer.flush()
        if case == "switch":
            assert sys.stdin.buffer.readline() == REPLACEMENT_DISPLAY
            sys.stdout.buffer.write(FINAL_INPUT)
            sys.stdout.buffer.flush()
        if case in HANDOFF_CASES:
            read_gate("tui-exit")
        elif case not in QUIT_CASES:
            assert sys.stdin.buffer.read() == b""
    finally:
        termios.tcsetattr(fd, termios.TCSANOW, original)
        os.write(fd, LEAVE_ALT)
        mark("restored")
    print(RESTORED_STDERR, file=sys.stderr, flush=True)
    if case == "engine-failure-with-cleanup-error":
        return 25  # A secondary cleanup failure must not mask the engine status.
    if case in ("terminal-failure", "handoff-terminal-failure"):
        print("fixture: terminal failed", file=sys.stderr)
        return 25
    return 0


def terminal_settings(fd):
    attrs = termios.tcgetattr(fd)
    # Darwin can set PENDIN when returning to canonical mode. It is kernel
    # state (reprocess pending input on next read), not a terminal mode.
    attrs[3] &= ~getattr(termios, "PENDIN", 0)
    return attrs


def assert_reaped(root, role):
    pid = int((root / f"{role}.pid").read_text())
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return
    raise AssertionError(f"{role} PID {pid} still exists after wrapper exit")


def run_case(case):
    if case in HANDOFF_CASES and not hasattr(select, "kqueue"):
        try:
            os.close(os.pidfd_open(os.getpid()))
        except (AttributeError, OSError) as error:
            print(f"SKIP: {case} (no process-exit gate: {error})", flush=True)
            return
    with tempfile.TemporaryDirectory(prefix="wrapper-lifetime.", dir=REPO / "tmp") as work:
        root = Path(work)
        (root / "config").mkdir()
        (root / "config/ui.lua").touch()
        (root / "tmp").mkdir()
        bin_dir = root / "data/bin"
        bin_dir.mkdir(parents=True)
        wrapper = root / "nefor"
        shutil.copy2(DEBUG / "nefor-wrapper", wrapper)
        for role, name in (("engine", "nefor-engine"), ("terminal", "nefor-tui")):
            if role == "engine" and case == "spawn-failure":
                continue
            if role == "terminal" and case == "frontend-spawn-failure":
                continue
            if role == "terminal" and case == "delayed-connection":
                name = "held-tui"
            path = bin_dir / name
            command = shlex.join([sys.executable, __file__, "--child", role, case])
            path.write_text(f'#!/bin/sh\nexec {command} "$@"\n')
            path.chmod(0o755)
        os.mkfifo(root / "tui-ready")
        if case in HANDOFF_CASES:
            os.mkfifo(root / "tui-exit")
        master, slave = pty.openpty()
        try:
            original = terminal_settings(slave)
            env = {"PATH": "/usr/bin:/bin", "TMPDIR": "tmp",
                   "PYTHONDONTWRITEBYTECODE": "1", REQUEST_ENV: STALE_REQUEST}
            extra_args = [b"--", *COLD_ARGS] if case == "terminal-first" else []
            if case in STARTUP_EXITS:
                extra_args = [b"--", INVALID_ARG]
            script = "config/missing.lua" if case == "invalid-script" else "config/ui.lua"
            status = run_wrapper(wrapper, root, env, script, *extra_args, stderr_only=True, stderr_fd=slave)
            tty_output = b""
            while select.select([master], [], [], 0)[0]:
                tty_output += os.read(master, 4096)
            (root / "output.log").write_bytes(tty_output)
            output = tty_output.decode(errors="replace")
            expected = CASES[case]
            assert "Broken pipe" not in output, output
            if case in HANDOFF_CASES:
                for name in ("ack-received", "terminal-exited-before-flush", "engine-shutdown"):
                    assert (root / name).exists(), (name, output)
                assert "before opening" not in output, output
            if case == "switch":
                assert (root / "ack-received").exists(), output
                assert_reaped(root, "replacement")
                assert not (root / (root / "replacement.channel").read_text()).exists()
            else:
                assert not (root / "replacement.pid").exists(), output
            if case in STARTUP_EXITS:
                assert output.index(STARTUP_STDERR) < output.index(expected), output
            if case == "delayed-connection":
                assert (root / "engine-pre-connect").exists(), output
            if case == "engine-failure-with-cleanup-error":
                assert output.index(CONNECTED_FAILURE_STDERR) < output.index(RESTORED_STDERR) < output.index(expected), output
                assert "terminal cleanup: terminal frontend exited with exit status: 25" in output, output
            if case == "relay-failure":
                assert "expected ident" in output and "private engine exited" not in output, output
            if expected:
                assert status == ENGINE_EXITS.get(case, 1) and expected in output, (status, output)
            else:
                assert status == 0, (status, output)
            if case in ("engine-failure", "terminal-failure"):
                assert "fixture:" in output, output
            if case in ("spawn-failure", "invalid-script"):
                assert not (root / "engine.pid").exists(), output
            else:
                assert_reaped(root, "engine")
                assert not (root / (root / "channel.path").read_text()).exists()
            if case in NO_TERMINAL_CASES:
                assert not (root / "terminal.pid").exists(), output
                assert not (root / "restored").exists(), output
                assert ENTER_ALT not in tty_output and LEAVE_ALT not in tty_output, tty_output
            else:
                assert_reaped(root, "terminal")
                assert (root / "restored").exists(), "terminal never reached its restoration path"
                assert tty_output.count(ENTER_ALT) == tty_output.count(LEAVE_ALT) == 1, tty_output
                assert tty_output.index(ENTER_ALT) < tty_output.index(LEAVE_ALT), tty_output
                if expected:
                    assert output.index(RESTORED_STDERR) < output.index(expected), output
            assert not list((root / "tmp").iterdir()), "wrapper left a listener directory behind"
            assert terminal_settings(slave) == original, "terminal attributes were not restored"
            assert (root / "quit-received").exists() == (case in QUIT_CASES)
        except Exception:
            print_diagnostics(root)
            raise
        finally:
            os.close(slave)
            os.close(master)
    print(f"PASS: {case}", flush=True)


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without Python optimization (the fixtures use assertions).")
    if sys.argv[1:2] == ["--child"]:
        role, case, *argv = sys.argv[2:]
        raise SystemExit({"engine": engine, "terminal": terminal}[role](case, argv))
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("case", nargs="?", choices=CASES)
    selected = parser.parse_args().case
    (REPO / "tmp").mkdir(exist_ok=True)
    for case in (selected,) if selected else CASES:
        run_case(case)
