"""Test-only controlling-terminal guard and campaign process-group owner."""

import argparse
import errno
import math
import os
import resource
import select
import signal
import subprocess
import sys
import threading
import time


POLL = 0.02
DRAIN = 1.0
CLEANUP_GRACE = 0.25
CANCEL_SIGNALS = (signal.SIGTERM, signal.SIGINT, signal.SIGHUP)


def isolated():
    if any(os.isatty(fd) for fd in (0, 1, 2)):
        return False
    try:
        fd = os.open('/dev/tty', os.O_RDWR | os.O_NOCTTY)
    except OSError as error:
        if error.errno in (errno.ENXIO, errno.ENODEV):
            return True
        raise  # EPERM, etc. is not proof of terminal absence.
    os.close(fd)
    return False


def close_inherited_descriptors():
    # The descriptor limit can be unlimited, which closerange cannot take.
    limit = resource.getrlimit(resource.RLIMIT_NOFILE)[0]
    if limit == resource.RLIM_INFINITY or limit > 1 << 20:
        limit = 1 << 20
    os.closerange(3, limit)


def exec_checked(argv, new_session=False):
    if new_session and not os.getsid(0) == os.getpgrp() == os.getpid():
        sys.exit('test launcher: expected a new session and process group')
    if not isolated():
        sys.exit('test launcher: controlling terminal or terminal stdio still present')
    with open(os.devnull, 'rb') as null:
        os.dup2(null.fileno(), 0)
    close_inherited_descriptors()
    os.execvp(argv[0], argv)


def group_signal(pid, signum, exited=None):
    try:
        os.killpg(pid, signum)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        # Darwin reports EPERM for an unreaped zombie-only group.
        if sys.platform == "darwin" and exited is not None and exited():
            return False
        raise


class ChildExit:
    """Observe exit without freeing the group leader's PID before signaling."""

    def __init__(self, pid):
        self.pid = pid
        self.exited = False
        self.queue = select.kqueue() if sys.platform == 'darwin' else None
        if self.queue is not None:
            event = select.kevent(pid, filter=select.KQ_FILTER_PROC,
                                  flags=select.KQ_EV_ADD | select.KQ_EV_ONESHOT,
                                  fflags=select.KQ_NOTE_EXIT)
            try:
                self.queue.control([event], 0)
            except ProcessLookupError:
                # This exact child has not been reaped. It beat registration.
                self.exited = True

    def ready(self):
        if not self.exited:
            if self.queue is None:
                self.exited = os.waitid(os.P_PID, self.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT) is not None
            else:
                self.exited = bool(self.queue.control(None, 1, 0))
        return self.exited

    def close(self):
        if self.queue is not None:
            self.queue.close()


def darwin_group_members(pgid):
    import ctypes

    # XNU proc_listpids(PROC_PGRP_ONLY) scans allproc and zombproc under
    # proc_list_lock, also held when publishing a child or changing its PGID.
    # A full buffer is inconclusive; never trust a possibly truncated list.
    libproc = ctypes.CDLL('/usr/lib/libproc.dylib', use_errno=True)
    query = libproc.proc_listpgrppids
    query.argtypes = (ctypes.c_int, ctypes.c_void_p, ctypes.c_int)
    query.restype = ctypes.c_int
    pids = (ctypes.c_int * 3)()
    ctypes.set_errno(0)  # libproc can return 0 for either empty or error.
    count = query(pgid, pids, ctypes.sizeof(pids))
    if ctypes.get_errno() or not 0 <= count < len(pids):
        return None
    return tuple(pids[:count])


def kill_and_sweep(pid, exited, end):
    if sys.platform != 'darwin':
        group_signal(pid, signal.SIGKILL, exited)
        return True

    first = True
    while first or time.monotonic() < end:
        first = False
        try:
            # EPERM can mean zombie-only OR that a live member was denied.
            group_signal(pid, signal.SIGKILL)
        except PermissionError:
            pass
        try:
            # For forks staying in this group, a fork in progress has its
            # parent present until publication; a published child is in the
            # locked snapshot. This does not track concurrent group migration.
            # Ignore only the reserved leader, and only if exit was observed
            # BEFORE the snapshot. Never infer absence by checking each sampled
            # PID later: a fork could hand off membership between checks.
            leader_exited = exited is not None and exited()
            members = darwin_group_members(pid)
        except (OSError, AttributeError):
            members = None
        now = time.monotonic()
        if now >= end:
            return False
        if members == () or (leader_exited and members == (pid,)):
            return True
        time.sleep(min(POLL, end - now))
    return False


def write_all(fd, data):
    remaining = memoryview(data)
    while remaining:
        remaining = remaining[os.write(fd, remaining):]


def report(message):
    # A blocked caller sink must not block teardown, even for diagnostics.
    reported = threading.Event()

    def write():
        try:
            write_all(2, f'test launcher: {message}\n'.encode())
            reported.set()
        except OSError:
            pass

    threading.Thread(target=write, daemon=True).start()
    return reported.wait(POLL)


class Tee(threading.Thread):
    def __init__(self, source, fd):
        super().__init__(daemon=True)
        self.source = source
        self.fd = fd
        self.complete = False

    def run(self):
        with self.source:
            try:
                while chunk := os.read(self.source.fileno(), 65536):
                    write_all(self.fd, chunk)
            except OSError:
                return
            self.complete = True


def supervise(child, deadline, grace, cancellation):
    watch = None
    try:
        tees = [Tee(child.stdout, 1), Tee(child.stderr, 2)]
        watch = ChildExit(child.pid)
        for tee in tees:
            tee.start()
        expired = False
        while cancellation() is None:
            if deadline is not None and time.monotonic() >= deadline:
                expired = True
                break
            if watch.ready():
                break
            time.sleep(POLL)

        stopping = expired or cancellation() is not None
        end = time.monotonic() + (grace if stopping else CLEANUP_GRACE)
        # All group signals precede wait(): even a zombie leader reserves its PID.
        sent = group_signal(child.pid, signal.SIGTERM, watch.ready)
        while sent and time.monotonic() < end:
            if not group_signal(child.pid, 0, watch.ready):
                break
            time.sleep(POLL)
        force = not watch.ready()
    finally:
        # Even if setup or supervision raises, share the existing post-KILL
        # wait budget between the sweep and reap. No other path signals the
        # group; wait can release the PGID only after the final sweep.
        end = time.monotonic() + DRAIN
        complete = False
        try:
            complete = kill_and_sweep(child.pid, watch.ready if watch else None, end)
        finally:
            try:
                if not complete:
                    report(f'group cleanup incomplete (PGID {child.pid}: no proof of absence before cutoff)')
            finally:
                try:
                    status = child.wait(timeout=max(0, end - time.monotonic()))
                finally:
                    if watch is not None:
                        watch.close()

    return status, expired, force, tees, complete


def own(argv, timeout, grace):
    first_signal = None

    def latch(signum, _frame):
        nonlocal first_signal
        if first_signal is None:
            first_signal = signum

    signal.signal(signal.SIGCHLD, signal.SIG_DFL)
    for signum in CANCEL_SIGNALS:
        signal.signal(signum, latch)
    deadline = None if timeout is None else time.monotonic() + timeout
    if first_signal is not None:
        return 128 + first_signal

    child = subprocess.Popen(
        [sys.executable, '-I', '-S', __file__, '_exec', '--', *argv],
        start_new_session=True, close_fds=True, stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    )
    status, expired, force, tees, complete = supervise(child, deadline, grace, lambda: first_signal)

    end = time.monotonic() + DRAIN
    for tee in tees:
        tee.join(max(0, end - time.monotonic()))
    incomplete = [name for name, tee in zip(('stdout', 'stderr'), tees) if not tee.complete]
    result = (137 if force else 124) if expired else (
        128 + first_signal if first_signal is not None else status if status >= 0 else 128 - status
    )
    if incomplete and not report(f"capture incomplete ({', '.join(incomplete)})") and result == 0:
        return 125
    if not complete and result == 0:
        return 125
    return result


def positive_seconds(raw):
    seconds = float(raw)
    if not math.isfinite(seconds) or seconds <= 0:
        raise argparse.ArgumentTypeError('expected positive finite seconds')
    return seconds


def main():
    parser = argparse.ArgumentParser(usage='%(prog)s MODE [OPTIONS] -- COMMAND [ARG ...]')
    parser.add_argument('mode', choices=('own', 'guard', 'require-isolated', '_exec'))
    parser.add_argument('--timeout', type=positive_seconds)
    parser.add_argument('--kill-after', type=positive_seconds)
    args = sys.argv[1:]
    if '--' not in args or args.index('--') == len(args) - 1:
        parser.error('expected -- COMMAND [ARG ...]')
    separator = args.index('--')
    options = parser.parse_args(args[:separator])
    argv = args[separator + 1:]
    if options.mode != 'own' and (options.timeout is not None or options.kill_after is not None):
        parser.error('--timeout and --kill-after are only for own')
    if options.mode == '_exec':
        exec_checked(argv, new_session=True)
    if options.mode == 'require-isolated' or (options.mode == 'guard' and isolated()):
        exec_checked(argv)
    return own(argv, options.timeout, options.kill_after or 1.0)


if __name__ == '__main__':
    sys.exit(main())
