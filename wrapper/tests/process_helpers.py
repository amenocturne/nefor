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
