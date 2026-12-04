# Private staging witness: real broker/Lua wait, protocol fixture terminal.
# Does not exercise the stock TUI, installer, or conversation replay.
import errno
import json
import os
import pty
import select
import shlex
import shutil
import signal
import sys
import time
from pathlib import Path


def terminal():
    with open("/dev/tty") as keys, open("/dev/tty", "w") as tty:
        def show(text):
            tty.write(f"{os.getpid()} {text}\n")
            tty.flush()

        def emit(frame):
            print(json.dumps(frame), flush=True)

        assert json.loads(sys.stdin.readline()) == {"screen": "original"}
        show("original")
        assert keys.readline().strip() == "lose"
        emit({"input": "lose"})
        loss = json.loads(sys.stdin.readline())["executor_lost"]
        assert loss["status"] == {
            "wait": {"exit": 29}, "host_finished": False,
            "selected_status": None, "drain": "completed", "persistence": "not_requested",
            "settlement": "no_outstanding",
        }, loss
        assert loss["can_recover"] is True
        show("executor exit 29; work outcome unknown")
        request = {"resume": "saved", "permission_mode": "safe", "request_id": "explicit"}
        emit({"input": "must-not-be-retried"})
        emit({"next_session": request})  # An old active handoff is not recovery.
        emit({"generation": "stale", "recover_session": request})
        show("stale requests sent")
        assert keys.readline().strip() == "/resume saved"
        emit({"generation": loss["generation"], "recover_session": request})
        assert json.loads(sys.stdin.readline()) == {"screen": "replacement"}
        show("replacement")
        assert keys.readline().strip() == "quit"
        emit({"input": "quit"})
        assert sys.stdin.readline() == ""  # confirmed shutdown, not another loss


def test(wrapper, fixture, root):
    (root / "bin").mkdir(parents=True)
    config = root / "config"
    config.mkdir()
    shutil.copyfile(Path(__file__).with_name("executor_loss_fixture.lua"), config / "init.lua")
    for binary, args in {
        "nefor-engine": [fixture, "wrapper-status-fixture"],
        "nefor-tui": [sys.executable, __file__, "terminal"],
    }.items():
        path = root / "bin" / binary
        path.write_text(f'#!/bin/sh\nexec {shlex.join(args)} "$@"\n')
        path.chmod(0o700)
    pid, fd = pty.fork()
    if pid == 0:
        # The wrapper creates the socket below this short OS directory.
        env = {"HOME": str(root), "PATH": "/usr/bin:/bin", "TMPDIR": "/tmp"}
        os.execve(wrapper, [wrapper, "--detached", str(root), str(config), str(config / "init.lua")], env)
    received = bytearray()

    def until(text):
        end = time.monotonic() + 10
        while text not in received:
            remaining = end - time.monotonic()
            assert remaining > 0 and select.select([fd], [], [], remaining)[0], received
            try:
                chunk = os.read(fd, 4096)
            except OSError as error:
                if error.errno != errno.EIO:
                    raise
                chunk = b""
            assert chunk, received
            received.extend(chunk)

    def ui_pid(text):
        until(text)
        return next(line.split()[0] for line in received.splitlines() if line.endswith(text))

    reaped = False
    try:
        first = ui_pid(b" original")
        os.write(fd, b"lose\n")
        assert ui_pid(b" executor exit 29; work outcome unknown") == first
        until(b"stale requests sent")
        assert (root / "launches").read_text() == "[]\n"
        assert not select.select([fd], [], [], 0.3)[0], received
        assert (root / "launches").read_text() == "[]\n"
        os.write(fd, b"/resume saved\n")
        assert ui_pid(b" replacement") == first
        assert [json.loads(line) for line in (root / "launches").read_text().splitlines()] == [
            [], ["--resume", "saved", "--mode", "safe"],
        ]
        os.write(fd, b"quit\n")
        end = time.monotonic() + 10
        while time.monotonic() < end:
            waited, status = os.waitpid(pid, os.WNOHANG)
            if waited:
                reaped = True
                assert status == 0, (status, received)
                break
            if select.select([fd], [], [], 0.05)[0]:
                try:
                    received.extend(os.read(fd, 4096))
                except OSError as error:
                    if error.errno != errno.EIO:
                        raise
        assert reaped, received
        print("real executor exit 29 (broker exit 19); original terminal PID; explicit recovery only")
    finally:
        os.close(fd)
        if not reaped:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            os.waitpid(pid, 0)


if __name__ == "__main__":
    if sys.argv[1] == "terminal":
        terminal()
    else:
        test(*(str(Path(path).resolve()) for path in sys.argv[1:3]), Path(sys.argv[3]).resolve())
