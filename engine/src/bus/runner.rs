//! Run the requested command directly, without a shell.

use std::process::Stdio;

use tokio::process::Command;

use crate::bus::error::BrokerError;
use crate::bus::spawn::{ProcessSpec, TerminalMode};
use crate::bus::transport::{BoxedReader, BoxedWriter, ExitOutcome, ProcessGroup, Transport};
use std::os::fd::AsRawFd as _;

/// Spawn the subprocess explicitly declared by `spec`.
pub fn spawn_process(spec: &ProcessSpec) -> Result<Transport, BrokerError> {
    spawn(spec, ChildIo::Pipes)
}

pub(crate) enum ChildIo {
    /// Stdin, stdout and stderr are pipes the engine reads and writes.
    Pipes,
    /// The initial command: its stdin is a socket carrying bus commands and
    /// frames, and it writes directly to the engine's stdout and stderr.
    BusSocket,
}

pub(crate) fn spawn(spec: &ProcessSpec, io: ChildIo) -> Result<Transport, BrokerError> {
    let command = &spec.command;
    let (binary, args) = command.split_first().ok_or_else(|| BrokerError::Spawn {
        name: spec.name.as_str().to_owned(),
        command: command.to_vec(),
        source: std::io::Error::new(std::io::ErrorKind::InvalidInput, "empty command array"),
    })?;

    let mut cmd = Command::new(binary);
    let spawn_error = |source| BrokerError::Spawn {
        name: spec.name.as_str().to_owned(),
        command: command.to_vec(),
        source,
    };
    cmd.args(args);
    let endpoint = match io {
        ChildIo::Pipes => None,
        ChildIo::BusSocket => {
            // Hand over the bus socket as fd 0 without publishing FD numbers
            // or routing the command's own output through the engine.
            use std::{os::fd::OwnedFd, os::unix::net::UnixStream};
            let (broker, client) = UnixStream::pair().map_err(spawn_error)?;
            broker.set_nonblocking(true).map_err(spawn_error)?;
            let broker = tokio::net::UnixStream::from_std(broker).map_err(spawn_error)?;
            cmd.stdin(Stdio::from(OwnedFd::from(client)))
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit());
            Some(broker)
        }
    };
    if matches!(io, ChildIo::Pipes) {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
    }
    cmd.process_group(0);
    let foreground_terminal =
        configure_terminal_foreground(&mut cmd, spec.terminal, &spec.name).map_err(spawn_error)?;

    let mut child = cmd.spawn().map_err(spawn_error)?;

    let stdio =
        |child: &mut tokio::process::Child| -> Result<(BoxedReader, BoxedWriter), BrokerError> {
            let stdin = child
                .stdin
                .take()
                .ok_or_else(|| io_err("child stdin missing"))?;
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| io_err("child stdout missing"))?;
            Ok((Box::pin(stdout), Box::pin(stdin)))
        };
    let (reader, writer): (BoxedReader, BoxedWriter) = match endpoint {
        Some(endpoint) => {
            let (reader, writer) = endpoint.into_split();
            (Box::pin(reader), Box::pin(writer))
        }
        None => stdio(&mut child)?,
    };

    let group = child.id().map(|pid| ProcessGroup(pid as libc::pid_t));
    let stderr = child
        .stderr
        .take()
        .map(|pipe| Box::pin(pipe) as BoxedReader);
    let exit = Box::pin(async move {
        let waited = child.wait().await;
        drop(foreground_terminal);
        match waited {
            Ok(status) if status.success() => ExitOutcome::CleanExit,
            Ok(status) => exit_outcome(status),
            Err(error) => ExitOutcome::Unknown {
                reason: error.to_string(),
            },
        }
    });

    Ok(Transport {
        reader,
        writer,
        stderr,
        group,
        exit,
    })
}

struct ForegroundTerminal {
    tty: std::fs::File,
    previous_group: libc::pid_t,
    process_name: crate::bus::control::ProcessName,
}

impl Drop for ForegroundTerminal {
    fn drop(&mut self) {
        if let Err(error) = set_terminal_foreground(self.tty.as_raw_fd(), self.previous_group) {
            tracing::error!(
                process = %self.process_name,
                %error,
                previous_group = self.previous_group,
                "failed to restore foreground terminal authority"
            );
        }
    }
}

fn configure_terminal_foreground(
    command: &mut Command,
    mode: TerminalMode,
    process_name: &crate::bus::control::ProcessName,
) -> std::io::Result<Option<ForegroundTerminal>> {
    if mode == TerminalMode::Detached {
        return Ok(None);
    }

    let tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")?;
    let tty_fd = tty.as_raw_fd();
    let previous_group = unsafe { libc::tcgetpgrp(tty_fd) };
    if previous_group == -1 {
        return Err(std::io::Error::last_os_error());
    }
    unsafe {
        command.pre_exec(move || set_terminal_foreground(tty_fd, libc::getpgrp()));
    }
    Ok(Some(ForegroundTerminal {
        tty,
        previous_group,
        process_name: process_name.clone(),
    }))
}

fn set_terminal_foreground(fd: std::os::fd::RawFd, group: libc::pid_t) -> std::io::Result<()> {
    unsafe {
        let mut blocked = std::mem::zeroed();
        if libc::sigemptyset(&mut blocked) == -1
            || libc::sigaddset(&mut blocked, libc::SIGTTOU) == -1
        {
            return Err(std::io::Error::last_os_error());
        }
        let mut previous = std::mem::zeroed();
        if libc::sigprocmask(libc::SIG_BLOCK, &blocked, &mut previous) == -1 {
            return Err(std::io::Error::last_os_error());
        }
        let result = libc::tcsetpgrp(fd, group);
        let terminal_error = (result == -1).then(std::io::Error::last_os_error);
        if libc::sigprocmask(libc::SIG_SETMASK, &previous, std::ptr::null_mut()) == -1 {
            return Err(std::io::Error::last_os_error());
        }
        match terminal_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

fn exit_outcome(status: std::process::ExitStatus) -> ExitOutcome {
    if let Some(code) = status.code() {
        return ExitOutcome::ExitCode(code);
    }

    use std::os::unix::process::ExitStatusExt as _;
    if let Some(signal) = status.signal() {
        return ExitOutcome::Signal(signal);
    }

    ExitOutcome::Crash
}

fn io_err(msg: &str) -> BrokerError {
    BrokerError::Io(std::io::Error::other(msg))
}

#[cfg(test)]
mod tests;
