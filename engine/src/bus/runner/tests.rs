use super::*;
use nefor_protocol::bus::ProcessName;

#[test]
fn foreground_terminal_is_restored_after_process_completion_and_spawn_failure() {
    for case in ["natural", "spawn-failure"] {
        run_terminal_process_case(case);
    }
}

fn run_terminal_process_case(case: &str) {
    use std::fs::File;
    use std::os::fd::{AsRawFd as _, FromRawFd as _};
    use std::os::unix::process::CommandExt as _;
    use std::time::{Duration, Instant};

    let mut master_fd = -1;
    let mut slave_fd = -1;
    let opened = unsafe {
        libc::openpty(
            &mut master_fd,
            &mut slave_fd,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(
        opened,
        0,
        "openpty failed: {}",
        std::io::Error::last_os_error()
    );
    let master = unsafe { File::from_raw_fd(master_fd) };
    let slave = unsafe { File::from_raw_fd(slave_fd) };
    let scratch = tempfile::tempdir().expect("scratch directory");
    let pid_path = scratch.path().join("process.pid");
    let release_path = scratch.path().join("release");

    let mut command = std::process::Command::new(std::env::current_exe().expect("test binary"));
    command
        .arg("--exact")
        .arg("bus::runner::tests::terminal_process_helper")
        .arg("--nocapture")
        .env("NEFOR_TERMINAL_TEST_CASE", case)
        .env("NEFOR_TERMINAL_TEST_PID", &pid_path)
        .env("NEFOR_TERMINAL_TEST_RELEASE", &release_path);
    let controlling_tty = slave.as_raw_fd();
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::ioctl(controlling_tty, libc::TIOCSCTTY as _, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            set_terminal_foreground(controlling_tty, libc::getpgrp())
        });
    }
    let mut helper = command.spawn().expect("spawn terminal test helper");
    drop(slave);

    if case != "spawn-failure" {
        let deadline = Instant::now() + Duration::from_secs(5);
        // The helper creates the marker before writing the pid into it.
        let read_pid = || {
            std::fs::read_to_string(&pid_path)
                .ok()
                .and_then(|pid| pid.trim().parse::<libc::pid_t>().ok())
        };
        while read_pid().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let process_group = read_pid().expect("process pid marker");
        while unsafe { libc::tcgetpgrp(master.as_raw_fd()) } != process_group
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            unsafe { libc::tcgetpgrp(master.as_raw_fd()) },
            process_group,
            "process process group never received foreground authority ({case})"
        );
        File::create(&release_path).expect("release process/helper");
    }

    let status = helper.wait().expect("wait for terminal test helper");
    assert!(
        status.success(),
        "terminal helper failed for {case}: {status}"
    );
}

#[test]
fn terminal_process_helper() {
    use std::os::fd::AsRawFd as _;
    let Ok(case) = std::env::var("NEFOR_TERMINAL_TEST_CASE") else {
        return;
    };
    let pid_path = std::env::var("NEFOR_TERMINAL_TEST_PID").expect("pid path");
    let release_path = std::env::var("NEFOR_TERMINAL_TEST_RELEASE").expect("release path");
    let own_group = unsafe { libc::getpgrp() };
    let tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .expect("helper controlling tty");
    assert_eq!(unsafe { libc::tcgetpgrp(tty.as_raw_fd()) }, own_group);

    let command = match case.as_str() {
        "spawn-failure" => vec!["/definitely/missing/nefor-terminal-test-process".into()],
        "natural" => vec![
            "sh".into(),
            "-c".into(),
            format!(
                "printf '%s' \"$$\" > '{}'; while [ ! -e '{}' ]; do sleep 0.01; done",
                pid_path, release_path
            ),
        ],
        other => panic!("unknown terminal test case: {other}"),
    };
    let spec = ProcessSpec {
        name: ProcessName::new("terminal-test-process").expect("valid"),
        terminal: TerminalMode::Foreground,
        command,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let _runtime_guard = runtime.enter();

    if case == "spawn-failure" {
        assert!(matches!(
            spawn_process(&spec),
            Err(BrokerError::Spawn { .. })
        ));
    } else {
        let mut transport = spawn_process(&spec).expect("spawn foreground process");
        let outcome = runtime.block_on(transport.exit.take().expect("exit watcher"));
        match case.as_str() {
            "natural" => assert_eq!(outcome, ExitOutcome::CleanExit),
            other => panic!("unknown terminal test case: {other}"),
        }
    }

    assert_eq!(
        unsafe { libc::tcgetpgrp(tty.as_raw_fd()) },
        own_group,
        "engine process group was not restored after {case}"
    );
}
