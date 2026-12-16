//! One private frontend channel and one engine wait per opening.
use crate::log;
use crate::log::LogDestination;
use crate::{args::Frontend, channel, exec, Session};
use anyhow::{ensure, Context, Result};
use std::{
    env,
    ffi::OsString,
    io::{self, Read, Seek, SeekFrom},
    os::unix::{ffi::OsStrExt, fs::MetadataExt, process::ExitStatusExt},
    path::{Path, PathBuf},
    process::{ExitCode, ExitStatus, Stdio},
};
use tokio::{
    io::{AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf},
    net::UnixListener,
    process::{Child, Command},
    signal::unix::{signal, SignalKind},
    sync::mpsc,
};

const SESSION_REQUEST_ENV: &str = "NEFOR_PRIVATE_SESSION_REQUEST_ID";
pub(crate) struct MatchedArtifacts<'a> {
    pub(crate) executor: &'a Path,
    pub(crate) engine: &'a Path,
    pub(crate) config: &'a Path,
    pub(crate) data: &'a Path,
    pub(crate) dev_dir: Option<&'a Path>,
}

/// Launch arguments as `parse` split them: the first engine gets `initial`,
/// every engine after a switch gets `overrides` after its session selector.
pub(crate) struct LaunchArgs<'a> {
    pub(crate) initial: &'a [OsString],
    pub(crate) overrides: &'a [OsString],
}
impl LaunchArgs<'_> {
    fn after_switch(&self, session: &Session) -> Vec<OsString> {
        let resume = session
            .resume
            .iter()
            .flat_map(|id| ["--resume".into(), id.into()]);
        resume.chain(self.overrides.iter().cloned()).collect()
    }
}

/// Stop requests from signals, as the exit code each one asks for.
pub(crate) struct Stops(mpsc::UnboundedReceiver<u8>);
impl Stops {
    fn from_signals() -> io::Result<Self> {
        let (tx, rx) = mpsc::unbounded_channel();
        // A closed terminal sends SIGHUP; without handling it the engine,
        // in its own process group, would outlive nefor.
        for (kind, code) in [
            (SignalKind::interrupt(), 130),
            (SignalKind::terminate(), 143),
            (SignalKind::hangup(), 129),
        ] {
            let mut stream = signal(kind)?;
            let tx = tx.clone();
            tokio::spawn(
                async move { while stream.recv().await.is_some() && tx.send(code).is_ok() {} },
            );
        }
        Ok(Self(rx))
    }
    #[cfg(test)]
    pub(crate) fn manual() -> (mpsc::UnboundedSender<u8>, Self) {
        let (tx, rx) = mpsc::unbounded_channel();
        (tx, Self(rx))
    }
    pub(crate) async fn recv(&mut self) -> u8 {
        match self.0.recv().await {
            Some(code) => code,
            None => std::future::pending().await,
        }
    }
}

pub(crate) fn supervise(
    artifacts: MatchedArtifacts<'_>,
    frontend: &Frontend,
    args: LaunchArgs<'_>,
) -> Result<ExitCode> {
    // Do this before starting the runtime. Only stdio should cross exec;
    // otherwise a caller's open pipe can be kept alive by the engine tree.
    seal_inherited_fds()?;
    let destination = if matches!(frontend, Frontend::Tui) {
        let destination = log::resolve(None, artifacts.data, |name| env::var(name).ok());
        log::install_terminal_diagnostics(&destination)?;
        destination
    } else {
        LogDestination::Stderr
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let entered = runtime.enter();
    // Before binding the control socket, so a signal from here on is a stop
    // request that unwinds and removes it rather than killing nefor.
    let stops = Stops::from_signals()?;
    let input = match frontend {
        Frontend::Exec(opts) => {
            // Listen before any engine starts, so a socket that cannot be
            // bound is a usage error with nothing to stop.
            match exec::Input::new(opts) {
                Ok(input) => Some(input),
                Err(err) => {
                    eprintln!("nefor: {err:#}");
                    return Ok(ExitCode::from(2));
                }
            }
        }
        _ => None,
    };
    drop(entered);
    let (status, startup_offset, code) = tokio::task::LocalSet::new().block_on(
        &runtime,
        run(&artifacts, frontend, input, stops, &args, &destination),
    )?;
    if let (false, LogDestination::File(path)) = (status.success(), &destination) {
        eprintln!("nefor: engine exited with {status}; see {destination} for details");
        if let Some(offset) = startup_offset {
            // Failure to replay the log must not replace the engine's exit status.
            let _ = replay_startup(path, offset);
        }
    }
    if let Some(code) = code {
        return Ok(code.into());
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
        .arg("--private-executor-child-v1")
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

struct Screen {
    task: Option<tokio::task::JoinHandle<Result<()>>>,
    input: BufReader<ReadHalf<DuplexStream>>,
    output: WriteHalf<DuplexStream>,
    partial: Vec<u8>,
}
impl Screen {
    fn start() -> Self {
        let (peer, terminal) = tokio::io::duplex(64 * 1024);
        let (input, output) = tokio::io::split(peer);
        let task = tokio::task::spawn_local(async move {
            nefor_tui::run(terminal)
                .await
                .map_err(|e| anyhow::anyhow!("terminal: {e}"))
        });
        Self {
            task: Some(task),
            input: BufReader::new(input),
            output,
            partial: Vec::new(),
        }
    }
    async fn close(mut self) -> Result<()> {
        // The read half keeps the duplex alive; explicitly signal display EOF.
        self.output.shutdown().await?;
        let mut sink = tokio::io::sink();
        let (wait, drain) = tokio::join!(
            finished(&mut self.task),
            tokio::io::copy(&mut self.input, &mut sink)
        );
        wait?;
        drain?;
        Ok(())
    }
}
async fn finished(task: &mut Option<tokio::task::JoinHandle<Result<()>>>) -> Result<()> {
    if let Some(handle) = task {
        let result = handle.await;
        *task = None;
        result??;
    }
    Ok(())
}
async fn relay_terminal(
    listener: &UnixListener,
    screen: &mut Option<Screen>,
    next: &mut Option<Session>,
) -> Result<()> {
    let (socket, _) = match screen {
        None => listener.accept().await?,
        Some(screen) => {
            tokio::select! {connection=listener.accept()=>connection?,result=finished(&mut screen.task)=>return result}
        }
    };
    let screen = screen.get_or_insert_with(Screen::start);
    channel::relay(
        socket,
        &mut screen.input,
        &mut screen.partial,
        &mut screen.output,
        finished(&mut screen.task),
        next,
    )
    .await
}
type Outcome = (ExitStatus, Option<u64>, Option<u8>);
async fn run(
    artifacts: &MatchedArtifacts<'_>,
    frontend: &Frontend,
    input: Option<exec::Input>,
    stops: Stops,
    args: &LaunchArgs<'_>,
    destination: &LogDestination,
) -> Result<Outcome> {
    let mut screen = None;
    let result = run_engines(
        artifacts,
        frontend,
        input,
        stops,
        args,
        destination,
        &mut screen,
    )
    .await;
    if let Some(screen) = screen {
        let closed = screen.close().await;
        if result.as_ref().is_ok_and(|(status, ..)| status.success()) {
            closed?;
        }
    }
    result
}
async fn run_engines(
    artifacts: &MatchedArtifacts<'_>,
    frontend: &Frontend,
    mut input: Option<exec::Input>,
    mut stops: Stops,
    args: &LaunchArgs<'_>,
    destination: &LogDestination,
    screen: &mut Option<Screen>,
) -> Result<Outcome> {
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
            if let Some(request_id) = &session.request_id {
                command.env(SESSION_REQUEST_ENV, request_id);
            }
            command.args(args.after_switch(&session));
        } else {
            command.args(args.initial);
        }

        command.stdin(Stdio::null());
        let mut engine = command.spawn().context("launching private engine")?;
        if let (Frontend::Exec(opts), Some(input)) = (frontend, input.take()) {
            let (status, code) = exec::run(&listener, opts, input, &mut stops, &mut engine).await?;
            return Ok((status, None, Some(code)));
        }
        let mut stopping = false;
        let status = {
            let connection = async {
                if matches!(frontend, Frontend::Tui) {
                    relay_terminal(&listener, screen, &mut next).await
                } else {
                    std::future::pending().await
                }
            };
            tokio::pin!(connection);
            let mut done = false;
            loop {
                tokio::select! {
                    biased;
                    result = &mut connection, if !done => {
                        result.context("relaying private channel")?;
                        done = true;
                    }
                    status = engine.wait() => break status?,
                    _ = stops.recv() => {
                        if stopping {
                            kill_engine_group(&engine)?;
                        } else {
                            terminate_engine(&engine)?;
                            stopping = true;
                        }
                    }
                }
            }
        };
        if !status.success()
            || stopping
            || next.is_none()
            || screen.as_ref().is_some_and(|s| s.task.is_none())
        {
            return Ok((
                status,
                if screen.is_none() { log_offset } else { None },
                None,
            ));
        }
    }
}

pub(super) fn terminate_engine(engine: &Child) -> io::Result<()> {
    signal_engine(engine, libc::SIGTERM)
}

/// Ends the engine and the rest of its process group without a flush: the
/// answer to a second stop request after the graceful one did not finish.
pub(super) fn kill_engine_group(engine: &Child) -> io::Result<()> {
    match engine.id() {
        // The engine leads its own process group.
        // macOS answers EPERM for a group whose members are all zombies.
        Some(pid) => signal_pid(
            -(pid as libc::pid_t),
            libc::SIGKILL,
            &[libc::ESRCH, libc::EPERM],
        ),
        None => Ok(()),
    }
}

fn signal_engine(engine: &Child, signal: libc::c_int) -> io::Result<()> {
    match engine.id() {
        Some(pid) => signal_pid(pid as libc::pid_t, signal, &[libc::ESRCH]),
        None => Ok(()),
    }
}

/// Signals `pid`; `gone` lists the errors that mean nothing is left to signal.
fn signal_pid(pid: libc::pid_t, signal: libc::c_int, gone: &[libc::c_int]) -> io::Result<()> {
    // SAFETY: an unreaped child's PID, or the group it leads, cannot have been reused.
    if unsafe { libc::kill(pid, signal) } == -1 {
        let error = io::Error::last_os_error();
        if !error
            .raw_os_error()
            .is_some_and(|code| gone.contains(&code))
        {
            return Err(error);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn new_and_resumed_sessions_start_with_the_launch_choices() {
        let launch = crate::args::parse(
            [
                "resume",
                "-m",
                "p/m",
                "--effort",
                "high",
                "--permission-mode",
                "yolo",
            ]
            .map(OsString::from)
            .into(),
        )
        .unwrap();
        let args = LaunchArgs {
            initial: &launch.argv,
            overrides: &launch.overrides,
        };
        let choices = ["--mode", "yolo", "--model", "p/m", "--effort", "high"];
        assert_eq!(launch.argv, [&["--picker"][..], &choices].concat());
        let fresh = Session {
            resume: None,
            request_id: Some("new".into()),
        };
        assert_eq!(args.after_switch(&fresh), choices);
        let resumed = Session {
            resume: Some("saved".into()),
            request_id: Some("resume".into()),
        };
        assert_eq!(
            args.after_switch(&resumed),
            [&["--resume", "saved"][..], &choices].concat()
        );
    }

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
