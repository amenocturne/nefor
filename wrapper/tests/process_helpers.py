import subprocess

def descendants(pid):
    rows = subprocess.check_output(['/bin/ps', '-ww', '-axo', 'pid=,ppid=,command='], text=True)
    family = {pid: ''}
    for _ in range(10):
        size = len(family)
        for row in rows.splitlines():
            child, parent, command = row.split(maxsplit=2)
            if int(parent) in family:
                family[int(child)] = command
        if len(family) == size:
            break
    return {p: cmd for p, cmd in family.items() if p != pid}


def terminal():
    import fcntl
    import os
    import pty
    import struct
    import termios

    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 24, 80, 0, 0))

    def claim():
        os.setsid()
        fcntl.ioctl(0, termios.TIOCSCTTY, 0)

    return os.fdopen(master, 'rb', buffering=0), os.fdopen(slave, 'rb'), claim
