use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn terminal_flags(tty: &File) -> libc::tcflag_t {
    let mut settings = std::mem::MaybeUninit::uninit();
    assert_eq!(
        unsafe { libc::tcgetattr(tty.as_raw_fd(), settings.as_mut_ptr()) },
        0
    );
    unsafe { settings.assume_init() }.c_lflag
}

fn read_until(tty: &mut File, needle: &[u8]) -> Vec<u8> {
    let mut output = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !output.windows(needle.len()).any(|bytes| bytes == needle) {
        let mut fd = libc::pollfd {
            fd: tty.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            unsafe { libc::poll(&mut fd, 1, remaining.as_millis() as i32) } > 0,
            "missing {:?} in {:?}",
            needle,
            output
        );
        let mut bytes = [0; 4096];
        let count = tty.read(&mut bytes).unwrap();
        assert!(count > 0);
        output.extend_from_slice(&bytes[..count]);
    }
    output
}

#[test]
fn sigterm_restores_raw_mode_and_alternate_screen() {
    let (mut master, mut slave) = (-1, -1);
    let mut size = libc::winsize {
        ws_row: 24,
        ws_col: 80,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut size,
            )
        },
        0
    );
    let (mut master, slave) = unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
    for fd in [master.as_raw_fd(), slave.as_raw_fd()] {
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) },
            0
        );
    }
    let original = terminal_flags(&master);
    let fd = slave.as_raw_fd();
    let mut command = Command::new(env!("CARGO_BIN_EXE_nefor-tui"));
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() == -1 || libc::ioctl(fd, libc::TIOCSCTTY as _, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        read_until(&mut master, b"\x1b[?2004h");
        assert_ne!(terminal_flags(&master), original);
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"{\"kind\":\"frontend_error\",\"message\":\"a broken view\"}\n")
            .unwrap();
        read_until(&mut master, b"Frontend error: a broken view");
        assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGTERM) }, 0);
        let teardown = read_until(&mut master, b"\x1b[?25h");
        assert!(teardown.windows(8).any(|bytes| bytes == b"\x1b[?1049l"));
        assert!(teardown.windows(8).any(|bytes| bytes == b"\x1b[?2004l"));
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            assert!(
                Instant::now() < deadline,
                "frontend did not exit after SIGTERM"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(terminal_flags(&master), original);
    }));
    if let Err(panic) = result {
        let _ = child.kill();
        drop(master);
        drop(slave);
        let _ = child.try_wait();
        std::panic::resume_unwind(panic);
    }
}
