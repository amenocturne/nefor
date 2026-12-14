//! One private frontend channel and one engine wait per opening.
use crate::{channel, Session};
use anyhow::{ensure, Context, Result};
use nefor_launch::log::{self, LogDestination};
use std::{
    env,
    ffi::OsString,
    io::{self, Read, Seek, SeekFrom},
    os::unix::{ffi::OsStrExt, fs::MetadataExt, process::ExitStatusExt},
    path::{Path, PathBuf},
    process::{ExitCode, ExitStatus, Stdio},
};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    net::UnixListener,
    process::{Child, ChildStdin, ChildStdout, Command},
    signal::unix::{signal, Signal, SignalKind},
};

const SESSION_REQUEST_ENV: &str = "NEFOR_PRIVATE_SESSION_REQUEST_ID";
const INTERRUPT: &[u8] = b"{\"kind\":\"interrupt\"}\n";

pub(crate) struct MatchedArtifacts<'a> {
    pub(crate) executor: &'a Path,
    pub(crate) engine: &'a Path,
    pub(crate) revision: &'a str,
    pub(crate) config: &'a Path,
    pub(crate) data: &'a Path,
    pub(crate) dev_dir: Option<&'a Path>,
}

pub(crate) fn supervise(
    artifacts: MatchedArtifacts<'_>,
    frontend: Option<std::process::Command>,
    initial_args: &[OsString],
) -> Result<ExitCode> {
    // Do this before starting the runtime. Only stdio should cross exec;
    // otherwise a caller's open pipe can be kept alive by the engine tree.
    seal_inherited_fds()?;
    let destination = if frontend.is_some() {
        log::resolve(None, artifacts.data, |name| env::var(name).ok())
    } else {
        LogDestination::Stderr
    };
    let (status, startup_offset) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(run(&artifacts, frontend, initial_args, &destination))?;
    if let (false, LogDestination::File(path)) = (status.success(), &destination) {
        eprintln!("nefor: engine exited with {status}; see {destination} for details");
        if let Some(offset) = startup_offset {
            // Failure to replay the log must not replace the engine's exit status.
            let _ = replay_startup(path, offset);
        }
    }
    let code = status.code().or_else(|| status.signal().map(|n| 128 + n));
    Ok(code
        .and_then(|n| u8::try_from(n).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from))
}

fn replay_startup(path: &Path, offset: u64) -> io::Result<()> {
    let mut file = std::fs::File::open(path)?;
    let appended = file.metadata()?.len().saturating_sub(offset);
    file.seek(SeekFrom::Start(offset))?;
    io::copy(&mut file.take(appended), &mut io::stderr().lock())?;
    Ok(())
}

fn seal_inherited_fds() -> io::Result<()> {
    let fds = std::fs::read_dir("/dev/fd")?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    for fd in fds
        .iter()
        .filter_map(|name| name.to_str()?.parse::<libc::c_int>().ok())
        .filter(|&fd| fd > 2)
    {
        // SAFETY: F_SETFD takes an integer. The directory's own fd may
        // already be closed, which is exactly what we want at exec.
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::EBADF) {
                return Err(error);
            }
        }
    }
    Ok(())
}

fn engine_command(artifacts: &MatchedArtifacts<'_>, path: &Path) -> Command {
    let mut command = Command::new(artifacts.engine);
    command
        .arg(artifacts.executor)
        .args(["--private-executor-child-v1", artifacts.revision])
        .arg(artifacts.engine)
        .arg(artifacts.config)
        .arg(artifacts.data)
        .arg("--")
        .arg("--channel")
        .arg(path)
        .env("NEFOR_CONFIG_DIR", artifacts.config)
        .env("NEFOR_DATA_DIR", artifacts.data)
        .env_remove(SESSION_REQUEST_ENV)
        // Keep terminal signals out of the engine, not jobs inside it.
        .process_group(0)
        .kill_on_drop(true);
    match artifacts.dev_dir {
        Some(checkout) => command.env("NEFOR_DEV_DIR", checkout),
        None => command.env_remove("NEFOR_DEV_DIR"),
    };
    command
}

/// Bytes `sockaddr_un.sun_path` holds on this platform, including the NUL.
fn sun_path_capacity() -> usize {
    // SAFETY: sockaddr_un is plain data, and all zeroes is a valid value.
    let address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    address.sun_path.len()
}

fn socket_fits(path: &Path) -> bool {
    path.as_os_str().as_bytes().len() < sun_path_capacity()
}

/// A fresh directory only this user can enter, for the private channel.
fn private_directory(root: &Path) -> Result<tempfile::TempDir> {
    let directory = tempfile::Builder::new()
        .prefix("nefor-")
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir_in(root)?;
    let metadata = std::fs::symlink_metadata(directory.path())?;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let user = unsafe { libc::geteuid() };
    ensure!(
        metadata.is_dir() && metadata.uid() == user && metadata.mode() & 0o777 == 0o700,
        "socket directory {} is not private to this user",
        directory.path().display()
    );
    Ok(directory)
}

/// The channel socket's directory and path. A long temporary root (a deep
/// TMPDIR) can push the path past `sun_path`; the directory then goes under
/// the short `fallback` root instead, with the same privacy checks.
fn socket_directory(root: &Path, fallback: &Path) -> Result<(tempfile::TempDir, PathBuf)> {
    let directory = private_directory(root)?;
    let path = if root.is_relative() {
        root.join(
            directory
                .path()
                .file_name()
                .context("missing socket directory name")?,
        )
    } else {
        directory.path().to_path_buf()
    }
    .join("channel");
    if socket_fits(&path) {
        return Ok((directory, path));
    }
    drop(directory);
    let directory = private_directory(fallback)?;
    let path = directory.path().join("channel");
    ensure!(
        socket_fits(&path),
        "no socket path fits sun_path ({} bytes): {}",
        sun_path_capacity(),
        path.display()
    );
    Ok((directory, path))
}

enum Frontend {
    Cli,
    Pending(Command),
    Running(Child, BufReader<ChildStdout>, ChildStdin, Vec<u8>),
}

async fn run(
    artifacts: &MatchedArtifacts<'_>,
    frontend: Option<std::process::Command>,
    initial_args: &[OsString],
    destination: &LogDestination,
) -> Result<(ExitStatus, Option<u64>)> {
    // Subscribe before spawning so an interrupt during startup is not lost.
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut frontend = if let Some(command) = frontend {
        let mut command = Command::from(command);
        command
            .env_remove(SESSION_REQUEST_ENV)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        Frontend::Pending(command)
    } else {
        Frontend::Cli
    };

    let result = run_engines(
        artifacts,
        initial_args,
        &mut frontend,
        destination,
        &mut terminate,
        &mut interrupt,
    )
    .await;
    if let Frontend::Running(mut tui, mut input, output, _) = frontend {
        // EOF lets the TUI unwind its terminal guard. Read stdout so it
        // can finish a write on the way out.
        drop(output);
        let mut sink = tokio::io::sink();
        let (wait, drain) = tokio::join!(tui.wait(), tokio::io::copy(&mut input, &mut sink));
        if result.as_ref().is_ok_and(|(status, _)| status.success()) {
            let status = wait.context("waiting for terminal frontend")?;
            ensure!(status.success(), "terminal frontend exited with {status}");
            drain.context("reading final terminal stdout")?;
        }
    }
    result
}

async fn run_engines(
    artifacts: &MatchedArtifacts<'_>,
    initial_args: &[OsString],
    frontend: &mut Frontend,
    destination: &LogDestination,
    terminate: &mut Signal,
    interrupt: &mut Signal,
) -> Result<(ExitStatus, Option<u64>)> {
    let mut next: Option<Session> = None;
    loop {
        let (_directory, path) = socket_directory(&env::temp_dir(), Path::new("/tmp"))?;
        let listener = UnixListener::bind(&path)?;
        let mut command = engine_command(artifacts, &path);
        let log_offset = if let LogDestination::File(path) = destination {
            let file = log::open_file(path)?;
            let metadata = file.metadata()?;
            command.stderr(file);
            metadata.is_file().then_some(metadata.len())
        } else {
            None
        };
        if let Some(session) = next.take() {
            if let Some(request_id) = session.request_id {
                command.env(SESSION_REQUEST_ENV, request_id);
            }
            if let Some(id) = session.resume {
                command.arg("--resume").arg(id);
            }
            command.arg("--mode").arg(session.permission_mode);
        } else {
            command.args(initial_args);
        }
        let mut engine = command.spawn().context("launching private engine")?;
        let mut stopping = false;
        let (status, channel_result) = {
            // The CLI hands SIGINT to its config as a stop intent. With a
            // terminal frontend, a running TUI reads Ctrl-C as a key in raw
            // mode, so a SIGINT here comes before the TUI is up (for example
            // during a first-launch install) and stops the engine like SIGTERM.
            let cli = matches!(frontend, Frontend::Cli);
            let (cli_signal, terminal_signal) = if cli {
                (Some(&mut *interrupt), None)
            } else {
                (None, Some(&mut *interrupt))
            };
            let connection = async {
                match cli_signal {
                    Some(signal) => cli_interrupt(&listener, signal).await,
                    None => relay_terminal(&listener, frontend, &mut next).await,
                }
            };
            tokio::pin!(connection);
            let mut channel_result = None;
            let mut terminal_signal = terminal_signal;
            let status = loop {
                tokio::select! {
                    biased;
                    status = engine.wait() => break status.context("waiting for private engine")?,
                    _ = terminate.recv(), if !stopping => {
                        terminate_engine(&engine)?;
                        stopping = true;
                    },
                    Some(_) = async {
                        match terminal_signal.as_mut() {
                            Some(signal) => signal.recv().await,
                            None => std::future::pending().await,
                        }
                    }, if !stopping => {
                        terminate_engine(&engine)?;
                        stopping = true;
                    },
                    result = &mut connection, if channel_result.is_none() => {
                        // Config EOF is not an engine exit or a reason to kill it.
                        channel_result = Some(result);
                    }
                }
            };
            (status, channel_result)
        };
        if !status.success() || stopping {
            let startup_offset = match frontend {
                Frontend::Pending(_) => log_offset,
                _ => None,
            };
            return Ok((status, startup_offset));
        }
        if let Some(result) = channel_result {
            result.context("relaying private channel")?;
        }
        if let Frontend::Running(tui, _, _, _) = frontend {
            if let Some(status) = tui.try_wait()? {
                ensure!(status.success(), "terminal frontend exited with {status}");
                return Ok((status, None));
            }
        }
        if next.is_none() {
            return Ok((status, None));
        }
    }
}

async fn cli_interrupt(listener: &UnixListener, interrupt: &mut Signal) -> Result<()> {
    // After forwarding the first SIGINT, this generation waits for exit without
    // polling for a second SIGINT.
    let (connection, _) = tokio::join!(listener.accept(), interrupt.recv());
    let (mut socket, _) = connection?;
    socket.write_all(INTERRUPT).await?;
    tokio::io::copy(&mut socket, &mut tokio::io::sink()).await?;
    Ok(())
}

async fn relay_terminal(
    listener: &UnixListener,
    frontend: &mut Frontend,
    next: &mut Option<Session>,
) -> Result<()> {
    let (socket, _) = match frontend {
        Frontend::Pending(_) => listener.accept().await?,
        Frontend::Running(tui, ..) => tokio::select! {
            connection = listener.accept() => connection?,
            result = tui.wait() => {
                let status = result?;
                ensure!(status.success(), "terminal frontend exited with {status}");
                return Ok(());
            }
        },
        Frontend::Cli => unreachable!(),
    };
    if let Frontend::Pending(command) = frontend {
        let mut tui = command.spawn().context("launching terminal frontend")?;
        let input = BufReader::new(tui.stdout.take().context("missing piped TUI stdout")?);
        let output = tui.stdin.take().context("missing piped TUI stdin")?;
        *frontend = Frontend::Running(tui, input, output, Vec::new());
    }
    let Frontend::Running(tui, input, output, partial) = frontend else {
        unreachable!()
    };
    channel::relay(
        socket,
        input,
        partial,
        output,
        async {
            let status = tui.wait().await?;
            ensure!(status.success(), "terminal frontend exited with {status}");
            Ok(())
        },
        next,
    )
    .await
}

fn terminate_engine(engine: &Child) -> io::Result<()> {
    if let Some(pid) = engine.id() {
        // SAFETY: an unreaped child's positive PID cannot have been reused.
        if unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) } == -1 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn channel_socket_moves_to_the_short_root_when_tmpdir_is_too_long() {
        let base = tempfile::tempdir().unwrap();
        let mut long = base.path().to_path_buf();
        while long.as_os_str().len() <= sun_path_capacity() {
            long.push("a-deep-temporary-directory");
        }
        fs::create_dir_all(&long).unwrap();
        let short = tempfile::tempdir_in("/tmp").unwrap();
        let (directory, path) = socket_directory(&long, short.path()).unwrap();
        assert!(
            directory.path().starts_with(short.path()),
            "{}",
            path.display()
        );
        assert!(socket_fits(&path));
        assert_eq!(
            fs::metadata(directory.path()).unwrap().permissions().mode() & 0o777,
            0o700
        );
        std::os::unix::net::UnixListener::bind(&path).unwrap();
        let (directory, _) = socket_directory(short.path(), &long).unwrap();
        assert!(directory.path().starts_with(short.path()));
    }
}
