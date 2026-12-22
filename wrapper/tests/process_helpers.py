def link_binary(source, target):
    """macOS checks every new executable file on its first run; a link is not a new file."""
    import errno
    import os
    import shutil

    try:
        os.link(source, target)
    except OSError as error:
        if error.errno != errno.EXDEV:
            raise
        shutil.copy2(source, target)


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
