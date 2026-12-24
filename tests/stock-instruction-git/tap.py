import os
import subprocess
import sys
import threading
from pathlib import Path


# Observe the real native peer.
with subprocess.Popen([Path(__file__).with_name('git-worktree-real')],
                      stdin=subprocess.PIPE, stdout=subprocess.PIPE) as peer:
    def feed():
        with open(os.environ['FIXTURE_TRACE'] + '.in', 'wb', buffering=0) as trace:
            for line in sys.stdin.buffer:
                trace.write(line)
                peer.stdin.write(line)
                peer.stdin.flush()
        peer.stdin.close()

    reader = threading.Thread(target=feed, daemon=True)
    reader.start()
    with open(os.environ['FIXTURE_TRACE'] + '.out', 'wb', buffering=0) as trace:
        for line in peer.stdout:
            trace.write(line)
            sys.stdout.buffer.write(line)
            sys.stdout.buffer.flush()
    reader.join()
    sys.exit(peer.wait())
