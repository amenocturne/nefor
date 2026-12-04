# Exercise the example agent reducer through the real TUI wire and a controlling PTY.

import argparse
import fcntl
import json
import os
import pty
import select
import struct
import subprocess
import tempfile
import time
import termios
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
CHAT = ROOT / "examples/nefor-agent/chat/init.lua"


def run(binary, chat, data, private, inherited):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0))

    def attach_tty():
        os.setsid()
        fcntl.ioctl(slave, termios.TIOCSCTTY, 0)

    command = [binary, "--script", str(chat), "--lua-root", str(ROOT / "lua")]
    if private:
        command.append("--private-channel")
    env = {"TERM": "xterm-256color", "NEFOR_DEV_DIR": str(ROOT),
           "NEFOR_EXAMPLE_CHAT_DIR": str(CHAT.parent), "NEFOR_DATA_DIR": str(data), "HOME": str(data)}
    if inherited:
        env["NEFOR_PRIVATE_TUI"] = "1"
    with subprocess.Popen(command, cwd=ROOT, env=env, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          pass_fds=(slave,), preexec_fn=attach_tty) as proc:
        try:
            pending = bytearray()

            def receive():
                deadline = time.monotonic() + 5
                while b"\n" not in pending:
                    remaining = max(0, deadline - time.monotonic())
                    ready, _, _ = select.select([proc.stdout, master], [], [], remaining)
                    assert ready and remaining, "TUI did not emit a frame"
                    if master in ready:
                        os.read(master, 8192)
                    if proc.stdout in ready:
                        chunk = os.read(proc.stdout.fileno(), 8192)
                        assert chunk, "TUI closed its output before emitting a frame"
                        pending.extend(chunk)
                end = pending.index(b"\n")
                frame = json.loads(pending[:end])
                del pending[:end + 1]
                return frame

            def wait_for_rendered(text):
                deadline = time.monotonic() + 5
                screen_bytes = bytearray()
                while text not in screen_bytes:
                    remaining = max(0, deadline - time.monotonic())
                    ready, _, _ = select.select([master], [], [], remaining)
                    assert ready and remaining, f"TUI did not render {text!r}: {screen_bytes!r}"
                    screen_bytes.extend(os.read(master, 8192))

            def send(body, kind="event", source="sessions"):
                frame = {"type": kind, "from": source, "ts": "2026-04-21T00:00:00.000Z", "body": body}
                proc.stdin.write(json.dumps(frame).encode() + b"\n")
                proc.stdin.flush()

            if not private:
                ready = receive()
                assert ready["type"] == "system" and ready["body"]["kind"] == "ready", ready
                send({"kind": "ready_ok", "engine_version": "test"}, "system", "engine")
            surface = receive()
            assert surface["input" if private else "body"]["kind"] == "chat.surface.ready", surface
            send({"kind": "sessions.session_start", "session_id": "active", "producer_id": "recorder"})
            # Wait for the preceding inbound frame to be reduced before typing.
            send({"kind": "chat.error.append", "message": "transport-fixture-ready"}, source="engine")
            wait_for_rendered(b"transport-fixture-ready")
            os.write(master, b"/new\r")
            if private:
                effect = receive()
                assert set(effect) == {"next_session"} and effect["next_session"]["request_id"], effect
                assert effect["next_session"].get("resume") is None, effect
            else:
                wait_for_rendered(b"Session switching unavailable")
                # Dismiss the local warning, then inspect the very next wire frame.
                # This also fails if the refused command emitted anything first.
                os.write(master, b"\r")
                os.write(master, b"still active\r")
                effect = receive()
                assert effect["type"] == "event" and "next_session" not in effect, effect
                assert effect["body"]["kind"] == "chat.input.submit", effect
                assert effect["body"]["text"] == "still active", effect
            print(f"{'private' if private else 'NCP'} inherited={inherited}: {effect}")
        finally:
            if proc.poll() is None:
                try:
                    send({"kind": "shutdown"}, "system", "engine")
                except BrokenPipeError:
                    pass
            proc.stdin.close()
            deadline = time.monotonic() + 5
            while proc.poll() is None and time.monotonic() < deadline:
                if select.select([master], [], [], 0.05)[0]:
                    os.read(master, 8192)
            if proc.poll() is None:
                proc.kill()
            proc.wait(timeout=5)
            stderr = proc.stderr.read().decode(errors="replace")
            os.close(slave)
            os.close(master)
            assert proc.returncode == 0, stderr


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=lambda path: Path(path).resolve())
    parser.add_argument("--chat", type=Path, default=CHAT)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(dir=ROOT / "tmp", prefix="chat-transport-") as data:
        for private, inherited in [(True, True), (False, True), (True, False), (False, False)]:
            run(args.binary, args.chat.resolve(), Path(data), private, inherited)
