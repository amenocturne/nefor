//! Run the detached broker and publish its shutdown observations to the wrapper.

use std::{
    fs::File,
    io::{self, Write},
    os::fd::{AsFd, AsRawFd},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use nefor::ncp::{
    broker::{ConfigBootError, ConfigBootFailure, ConfigBootRunError},
    private_broker,
    transport::ExitOutcome,
    BrokerShared,
};
use nefor_protocol::PluginName;

pub(super) fn run_command(
    runtime: &tokio::runtime::Runtime,
    command: Vec<String>,
    output: File,
) -> Result<i32> {
    shared_report(
        runtime.block_on(private_broker::run(
            Arc::new(Mutex::new(BrokerShared::new())),
            PluginName::new("config-lua")?,
            command,
            Duration::from_secs(30),
        )),
        output,
    )
}

pub(super) fn shared_report(report: private_broker::RunReport, mut output: File) -> Result<i32> {
    let status = report.status();
    let mut line = serde_json::to_vec(&status)?;
    line.push(b'\n');
    output
        .write_all(&line)
        .context("publishing private generation status")?;
    // Peers registered during boot start only after it completes, so an
    // executor that exits during boot leaves nothing to tear down. Its own
    // status is the result: a startup error or a finished one-shot command.
    if let Err(ConfigBootRunError::Boot(ConfigBootError {
        reason: ConfigBootFailure::Disconnected,
        outcome: Some(outcome),
        ..
    })) = &report.stop
    {
        match outcome {
            ExitOutcome::CleanExit => return Ok(0),
            ExitOutcome::ExitCode(code) => return Ok(*code),
            _ => {}
        }
    }
    ensure!(
        status.allows_replacement(),
        "private generation teardown unconfirmed: {report:?}"
    );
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
