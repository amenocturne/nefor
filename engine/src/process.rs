//! Start the client and the programs it asks for. Each leads a process group of
//! its own.

use std::{
    io,
    os::{fd::OwnedFd, unix::process::ExitStatusExt},
    process::{ExitStatus, Stdio},
};

use futures::{future::BoxFuture, FutureExt};
use rustix::process::{kill_process_group, Pid, Signal};
use tokio::{
    net::UnixStream,
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command},
};

use crate::protocol::ProcessName;

#[derive(Debug, thiserror::Error)]
#[error("failed to spawn process \"{name}\" (command {command:?}): {source}")]
pub struct SpawnError {
    name: ProcessName,
    command: Vec<String>,
    source: io::Error,
}

/// Resolves to a program's exit status. The program stays a zombie until this
/// is polled, so its process ID is not given to another one before.
pub(crate) type Exit = BoxFuture<'static, i32>;

pub(crate) struct Program {
    pub(crate) stdin: ChildStdin,
    pub(crate) stdout: ChildStdout,
    pub(crate) stderr: ChildStderr,
    pub(crate) group: ProcessGroup,
    pub(crate) exit: Exit,
}

pub(crate) struct ProcessGroup(Pid);

impl ProcessGroup {
    pub(crate) fn kill(&self) -> io::Result<()> {
        kill_process_group(self.0, Signal::KILL).map_err(Into::into)
    }
}

/// Start the client. Its stdin is the socket; its output goes where the
/// engine's own goes.
pub(crate) fn start_client(command: &[String]) -> Result<(UnixStream, Exit), SpawnError> {
    let start = || {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
        ours.set_nonblocking(true)?;
        let child = prepare(command)?
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .spawn()?;
        Ok((UnixStream::from_std(ours)?, wait(child)))
    };
    start().map_err(|source| SpawnError {
        name: ProcessName("initial".into()),
        command: command.to_vec(),
        source,
    })
}

pub(crate) fn start_program(name: &ProcessName, command: &[String]) -> Result<Program, SpawnError> {
    let start = || {
        let mut child = prepare(command)?
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let missing = || io::Error::other("a pipe is missing");
        Ok(Program {
            stdin: child.stdin.take().ok_or_else(missing)?,
            stdout: child.stdout.take().ok_or_else(missing)?,
            stderr: child.stderr.take().ok_or_else(missing)?,
            group: ProcessGroup(
                child
                    .id()
                    .and_then(|id| Pid::from_raw(id as i32))
                    .ok_or_else(|| io::Error::other("missing process ID"))?,
            ),
            exit: wait(child),
        })
    };
    start().map_err(|source| SpawnError {
        name: name.clone(),
        command: command.to_vec(),
        source,
    })
}

fn prepare(command: &[String]) -> io::Result<Command> {
    let (program, args) = command
        .split_first()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty command array"))?;
    let mut command = Command::new(program);
    command.args(args).process_group(0);
    Ok(command)
}

fn wait(mut child: Child) -> Exit {
    async move {
        match child.wait().await {
            Ok(status) => shell_code(status),
            Err(error) => {
                tracing::warn!(%error, "can't tell how a process ended");
                1
            }
        }
    }
    .boxed()
}

/// The code a shell would give for it.
fn shell_code(status: ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(1)
}
