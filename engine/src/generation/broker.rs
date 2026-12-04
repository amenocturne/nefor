//! Run the detached broker and publish its confirmed status to the wrapper.

use std::{
    fs::File,
    io::{self, Write},
    os::fd::{AsFd, AsRawFd},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use nefor::ncp::{private_broker, BrokerShared};
use nefor_protocol::{
    private_executor::{Drain, ExecutorWait},
    PluginName,
};

#[cfg(feature = "embedded-lua")]
pub(super) fn run(
    runtime: &tokio::runtime::Runtime,
    engine_executable: &std::path::Path,
    args: Vec<String>,
    output: File,
) -> Result<i32> {
    let mut command = vec![
        engine_executable
            .to_str()
            .context("non-UTF-8 engine executable")?
            .into(),
        super::CHILD.into(),
    ];
    command.extend(args);
    run_command(runtime, command, output)
}

pub(super) fn run_command(
    runtime: &tokio::runtime::Runtime,
    command: Vec<String>,
    mut output: File,
) -> Result<i32> {
    let report = runtime.block_on(private_broker::run(
        Arc::new(Mutex::new(BrokerShared::new())),
        PluginName::new("config-lua")?,
        command,
        Duration::from_secs(30),
    ));
    let status = report.status();
    // A cutoff can return with unaccounted peers; do not make that
    // result usable by the staging reader's wait-only recovery rule.
    ensure!(
        status.drain == Drain::Completed && status.wait != ExecutorWait::Unknown,
        "private generation teardown unconfirmed: {report:?}"
    );
    let mut line = serde_json::to_vec(&status)?;
    line.push(b'\n');
    output
        .write_all(&line)
        .context("publishing private generation status")?;
    Ok(status.confirmed_shutdown().unwrap_or(1))
}

pub(super) fn take_report_file() -> Result<File> {
    let fd = io::stdin().as_fd().try_clone_to_owned()?;
    // SAFETY: fd is live and F_GETFL takes no extra argument.
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    if flags == -1 {
        return Err(io::Error::last_os_error().into());
    }
    let report = File::from(fd);
    ensure!(
        flags & libc::O_ACCMODE == libc::O_WRONLY
            && report.metadata()?.is_file()
            && report.metadata()?.len() == 0,
        "private generation requires a fresh write-only report file on stdin"
    );
    // Keep only the close-on-exec copy; the report isn't Lua or plugin stdin.
    let null = File::open("/dev/null")?;
    // SAFETY: stdin has not been used and both descriptors are live.
    if unsafe { libc::dup2(null.as_raw_fd(), libc::STDIN_FILENO) } == -1 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(report)
}
