//! Each generation gets its own listener and child.
use crate::{channel, recovery, Handoff, Session};
use anyhow::{ensure, Context, Result};
use nefor_plugin_sdk::MAX_FRAME_BYTES;
use nefor_protocol::private_executor::PLUGIN_EXIT_REPORT_ENV;
use std::{
    cell::Cell,
    env,
    ffi::OsString,
    fmt,
    fs::OpenOptions,
    future::{ready, Future},
    io::Write,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    process::{ExitCode, ExitStatus, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
    process::{Child, ChildStdin, ChildStdout, Command},
    signal::unix::{signal, Signal, SignalKind},
    sync::oneshot,
    time::{sleep_until, timeout, Instant},
};

const SESSION_REQUEST_ENV: &str = "NEFOR_PRIVATE_SESSION_REQUEST_ID";

const SHUTDOWN_GRACE: Duration = nefor_protocol::private_executor::WRAPPER_DRAIN_LIMIT;
const REAP_LIMIT: Duration = Duration::from_secs(1);

async fn kill_and_reap(child: &mut Child) -> Result<()> {
    // Use the owned child handle, never a process group. Tokio knows whether
    // this child was already reaped and kill-on-drop remains the fallback.
    child.start_kill().context("killing child")?;
    timeout(REAP_LIMIT, child.wait())
        .await
        .context("timed out reaping killed child")?
        .context("reaping killed child")?;
    Ok(())
}

// One request per generation. Acknowledgment means the wrapper has the
// request, NOT that the engine has flushed, exited, or been replaced.
async fn handoff(
    mut socket: tokio::net::UnixStream,
    mut start_teardown: impl FnMut(),
) -> Result<Session> {
    let mut line = Vec::new();
    BufReader::new((&mut socket).take(MAX_FRAME_BYTES as u64))
        .read_until(b'\n', &mut line)
        .await?;
    ensure!(
        line.last() == Some(&b'\n'),
        "incomplete or oversized handoff"
    );
    let req: Handoff = serde_json::from_slice(&line)?;
    ensure!(
        !req.next_session.permission_mode.is_empty()
            && req
                .next_session
                .resume
                .as_ref()
                .is_none_or(|s| !s.is_empty()),
        "empty session argument"
    );
    start_teardown();
    socket.write_all(b"{\"accepted\":true}\n").await?;
    Ok(req.next_session)
}

#[derive(Debug)]
struct EngineExit(ExitStatus);

impl fmt::Display for EngineExit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "private engine exited with {}", self.0)
    }
}

impl std::error::Error for EngineExit {}

/// A wrapper signal ended the generation; the person asked to stop, so never park.
#[derive(Debug)]
struct Interrupted(&'static str);

impl fmt::Display for Interrupted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Interrupted {}

pub fn launch_staging() -> Result<ExitCode> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let mut parts = args.splitn(2, |arg| arg == "--");
    let staging = parts.next().unwrap_or_default();
    let (detached, staging) = match staging {
        [flag, rest @ ..] if flag == "--detached" => (true, rest),
        _ => (false, staging),
    };
    let initial_args = parts.next().unwrap_or_default();
    ensure!(
        (2..=3).contains(&staging.len()),
        "expected [--detached] DATA_ROOT CONFIG_DIR [TUI_SCRIPT] [-- EXAMPLE_ARGS...]"
    );
    let root = Path::new(&staging[0]).canonicalize()?;
    let config = Path::new(&staging[1]).canonicalize()?;
    let mut engine = std::process::Command::new(root.join("bin/nefor-engine"));
    engine
        .arg("--config")
        .arg(config)
        .arg("--data-dir")
        .arg(&root);
    let frontend = staging
        .get(2)
        .map(|script| {
            let script = Path::new(script);
            let resolved = script.canonicalize().with_context(|| {
                format!("resolving terminal frontend script {}", script.display())
            })?;
            let mut command = std::process::Command::new(root.join("bin/nefor-tui"));
            command.arg("--script").arg(resolved);
            Ok::<_, anyhow::Error>(command)
        })
        .transpose()?;
    let channel = if detached {
        ensure!(
            frontend.is_some(),
            "detached staging requires a recovery-capable terminal frontend"
        );
        ChannelArgument::DetachedStaging(initial_args)
    } else {
        ChannelArgument::Staging(initial_args)
    };
    supervise(engine, frontend, channel)
}

pub(crate) enum ChannelArgument<'a> {
    Staging(&'a [OsString]),
    DetachedStaging(&'a [OsString]),
}

/// Sibling executables of one build. The engine executable is composition
/// identity only, never a command the wrapper runs.
pub(crate) struct MatchedArtifacts<'a> {
    pub(crate) broker: &'a Path,
    pub(crate) executor: &'a Path,
    pub(crate) engine: &'a Path,
    pub(crate) revision: &'a str,
    pub(crate) config: &'a Path,
    pub(crate) data: &'a Path,
    pub(crate) dev_dir: Option<&'a Path>,
}

pub(crate) fn supervise_matched(
    artifacts: MatchedArtifacts<'_>,
    frontend: std::process::Command,
    initial_args: &[OsString],
) -> Result<ExitCode> {
    for path in [
        artifacts.broker,
        artifacts.executor,
        artifacts.engine,
        artifacts.config,
        artifacts.data,
        Path::new(frontend.get_program()),
    ] {
        ensure!(
            path.is_absolute(),
            "matched launch requires absolute paths: {}",
            path.display()
        );
    }
    let revision = artifacts.revision;
    ensure!(
        matches!(revision.len(), 40 | 64)
            && revision
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "matched launch requires a full build revision"
    );
    supervise_plan(Plan::Matched(artifacts, initial_args), Some(frontend))
}

fn broker_command(artifacts: &MatchedArtifacts<'_>) -> Command {
    let mut command = Command::new(artifacts.broker);
    command
        .arg(artifacts.executor)
        .args(["--private-executor-child-v1", artifacts.revision])
        .arg(artifacts.engine)
        .arg(artifacts.config)
        .arg(artifacts.data)
        .arg("--")
        .env_remove(recovery::REPORT_ENV)
        .env_remove(PLUGIN_EXIT_REPORT_ENV)
        .env_remove(SESSION_REQUEST_ENV)
        .kill_on_drop(true);
    match artifacts.dev_dir {
        Some(checkout) => command.env("NEFOR_DEV_DIR", checkout),
        None => command.env_remove("NEFOR_DEV_DIR"),
    };
    command
}

/// One generation with no terminal and no recovery: the CLI frontend and
/// package preparation. The broker inherits stdout and stderr; its numeric
/// exit status is the result.
pub(crate) fn supervise_headless(
    artifacts: MatchedArtifacts<'_>,
    argv: &[String],
) -> Result<ExitCode> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let directory = tempfile::Builder::new()
                .prefix("nefor-")
                .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
                .tempdir()?;
            let mut command = broker_command(&artifacts);
            command
                .args(argv)
                .stdin(matched_report(&directory.path().join("executor-status"))?);
            let mut child = command.spawn().context("launching the private broker")?;
            let mut signals = ShutdownSignals {
                terminate: signal(SignalKind::terminate())?,
                interrupt: signal(SignalKind::interrupt())?,
            };
            let status = loop {
                tokio::select! {
                    status = child.wait() => break status?,
                    _ = signals.recv() => {
                        // The broker reports SIGINT to Lua; the config decides.
                        if let Some(pid) = child.id() {
                            request_engine_interrupt(pid)?;
                        }
                    }
                }
            };
            Ok(
                match status.code().and_then(|code| u8::try_from(code).ok()) {
                    Some(code) => ExitCode::from(code),
                    None => ExitCode::FAILURE,
                },
            )
        })
}

enum Plan<'a> {
    Existing(std::process::Command, ChannelArgument<'a>),
    Matched(MatchedArtifacts<'a>, &'a [OsString]),
}

pub(crate) fn supervise(
    engine: std::process::Command,
    frontend: Option<std::process::Command>,
    channel: ChannelArgument<'_>,
) -> Result<ExitCode> {
    supervise_plan(Plan::Existing(engine, channel), frontend)
}

fn supervise_plan(plan: Plan<'_>, frontend: Option<std::process::Command>) -> Result<ExitCode> {
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(run(frontend, &plan));
    let Err(error) = result else {
        return Ok(ExitCode::SUCCESS);
    };
    // Only numeric engine exits pass through. Signaled engines and wrapper
    // errors keep the existing failure status. Report after run's cleanup.
    if let Some(code) = error
        .downcast_ref::<EngineExit>()
        .and_then(|exit| exit.0.code())
        .and_then(|code| u8::try_from(code).ok())
    {
        if matches!(
            plan,
            Plan::Existing(
                _,
                ChannelArgument::Staging(_) | ChannelArgument::DetachedStaging(_)
            )
        ) {
            eprintln!("Error: {error:?}");
        }
        return Ok(ExitCode::from(code));
    }
    Err(error)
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

async fn run(frontend: Option<std::process::Command>, plan: &Plan<'_>) -> Result<()> {
    let mut signals = ShutdownSignals {
        terminate: signal(SignalKind::terminate())?,
        interrupt: signal(SignalKind::interrupt())?,
    };
    let socket_root = if matches!(plan, Plan::Matched(..)) {
        env::temp_dir()
    } else {
        env::var_os("TMPDIR").map_or_else(|| "/tmp".into(), Into::into)
    };
    let mut frontend = if let Some(command) = frontend {
        let mut command = Command::from(command);
        command
            .env_remove(SESSION_REQUEST_ENV)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        Frontend::Pending(command)
    } else {
        Frontend::Headless
    };

    let mut plugin_exit_reports = Vec::new();
    let result = run_engines(
        &socket_root,
        plan,
        &mut frontend,
        &mut signals,
        &mut plugin_exit_reports,
    )
    .await;
    let result = close_frontend(frontend, result).await;
    // The TUI survives generation replacement. Emitting here, rather than
    // after each broker wait, keeps stderr out of its alternate screen.
    let _ = std::io::stderr().lock().write_all(&plugin_exit_reports);
    result
}

async fn close_frontend(frontend: Frontend, result: Result<()>) -> Result<()> {
    if let Frontend::Running(mut tui, mut input, output, _) = frontend {
        // EOF lets the TUI unwind its terminal guard. Drain stdout while it
        // exits so a full pipe cannot prevent it from reaching that guard.
        drop(output);
        let cleanup = match timeout(SHUTDOWN_GRACE, async {
            let mut sink = tokio::io::sink();
            tokio::join!(tui.wait(), tokio::io::copy(&mut input, &mut sink))
        })
        .await
        {
            Ok((status, drained)) => (|| {
                let status = status.context("waiting for terminal frontend")?;
                ensure!(status.success(), "terminal frontend exited with {status}");
                drained.context("draining terminal frontend stdout")?;
                Ok(())
            })(),
            Err(error) => {
                Err(anyhow::Error::from(error).context("timed out closing terminal frontend"))
            }
        };
        if cleanup.is_err() {
            if let Err(error) = kill_and_reap(&mut tui).await {
                eprintln!("terminal frontend reap: {error:#}");
            }
        }
        if result.is_ok() {
            return cleanup;
        }
        if let Err(error) = cleanup {
            eprintln!("terminal cleanup: {error:#}");
        }
    }
    result
}

enum Frontend {
    Headless,
    Pending(Command),
    Running(Child, BufReader<ChildStdout>, ChildStdin, Vec<u8>),
}

fn matched_report(path: &Path) -> Result<Stdio> {
    Ok(OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .context("creating private generation report")?
        .into())
}

async fn run_engines(
    socket_root: &Path,
    plan: &Plan<'_>,
    frontend: &mut Frontend,
    signals: &mut ShutdownSignals,
    plugin_exit_reports: &mut Vec<u8>,
) -> Result<()> {
    let mut next: Option<Replacement> = None;
    let detached = matches!(
        plan,
        Plan::Existing(_, ChannelArgument::DetachedStaging(_)) | Plan::Matched(..)
    );
    loop {
        let (directory, path) = socket_directory(socket_root, Path::new("/tmp"))?;
        let listener = UnixListener::bind(&path)?;
        let report_path = directory.path().join("executor-status");
        let plugin_exit_path = directory.path().join("plugin-exits");
        let (mut command, initial_args) = match plan {
            Plan::Matched(artifacts, initial_args) => {
                let mut command = broker_command(artifacts);
                command
                    .stdin(matched_report(&report_path)?)
                    .env(PLUGIN_EXIT_REPORT_ENV, &plugin_exit_path);
                (command, initial_args)
            }
            Plan::Existing(engine, channel) => {
                let mut command = Command::new(engine.get_program());
                command
                    .args(engine.get_args())
                    .arg("run")
                    .stdin(Stdio::null());
                if detached {
                    command.env(recovery::REPORT_ENV, &report_path);
                }
                let (ChannelArgument::Staging(initial_args)
                | ChannelArgument::DetachedStaging(initial_args)) = channel;
                (command, initial_args)
            }
        };
        command.env_remove(SESSION_REQUEST_ENV).kill_on_drop(true);
        command.arg("--channel").arg(path);
        let replacement_deadline = next.as_ref().map(|next| next.deadline);
        if let Some(Replacement { session, .. }) = next.take() {
            if let Some(request_id) = session.request_id {
                command.env(SESSION_REQUEST_ENV, request_id);
            }
            if let Some(id) = session.resume {
                command.arg("--resume").arg(id);
            }
            command.arg("--mode").arg(session.permission_mode);
        } else {
            command.args(*initial_args);
        }
        if replacement_deadline.is_some() {
            // Socket EOF can win the relay select, or the terminal can exit
            // while we're waiting for the old engine to finish.
            if let Frontend::Running(tui, _, _, _) = frontend {
                if let Some(status) = tui
                    .try_wait()
                    .context("checking terminal before replacement")?
                {
                    ensure!(status.success(), "terminal frontend exited with {status}");
                    return Ok(());
                }
            }
        }
        // Listener/argv preparation also consumes the old generation's grace.
        // This is the last check before committing to a synchronous spawn.
        check_teardown_deadline(replacement_deadline)?;
        tokio::select! {
            biased;
            reason = signals.recv() => return Err(Interrupted(reason).into()),
            () = ready(()) => {},
        }
        let mut child = command.spawn().context("launching private engine")?;
        let result =
            run_bounded_generation(&mut child, &listener, frontend, signals, detached).await;
        // Keep the primary error if cleanup itself fails.
        if result.is_err() {
            if let Err(error) = kill_and_reap(&mut child).await {
                eprintln!("private engine cleanup: {error:#}");
            }
        }
        if matches!(plan, Plan::Matched(..)) {
            match std::fs::read(&plugin_exit_path) {
                Ok(messages) => plugin_exit_reports.extend(messages),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => plugin_exit_reports.extend(
                    format!("nefor: could not read plugin exit diagnostics: {error}\n").bytes(),
                ),
            }
        }
        let status = if detached {
            recovery::read_status(&report_path)
        } else {
            None
        };
        let confirmed = status.and_then(|status| status.confirmed_shutdown());
        // In a detached generation every ending other than a confirmed handoff
        // or a confirmed clean exit is executor loss. With a terminal open, the
        // wrapper parks it with a report instead of exiting under it.
        let lost = match result {
            // Before a terminal exists (startup rejection) the original error is the report.
            Err(error)
                if error.is::<Interrupted>()
                    || !detached
                    || !matches!(frontend, Frontend::Running(..)) =>
            {
                return Err(error)
            }
            Err(error) => Some(Some(format!("{error:#}"))),
            Ok(Some(_)) if detached && confirmed != Some(0) => Some(Some(
                "the engine did not confirm the requested handoff shutdown".to_owned(),
            )),
            Ok(Some(replacement)) => {
                next = Some(replacement);
                None
            }
            // Before the startup boundary no terminal or session exists: the
            // config ended during boot, and its own status is the result.
            Ok(None) if !matches!(frontend, Frontend::Running(..)) => {
                let wait = child.try_wait()?.context("missing broker wait")?;
                if !wait.success() {
                    return Err(EngineExit(wait).into());
                }
                None
            }
            Ok(None) if detached && confirmed.is_none() => Some(None),
            Ok(None) if detached => {
                let wait = child.try_wait()?.context("missing broker wait")?;
                match confirmed {
                    _ if wait.success() => None,
                    // The config asked to end with this status and the
                    // executor confirmed it: an ordinary exit, not a loss.
                    Some(code) if wait.code() == Some(code) => return Err(EngineExit(wait).into()),
                    _ => Some(Some(EngineExit(wait).to_string())),
                }
            }
            Ok(None) => None,
        };
        if let Some(wrapper_error) = lost {
            let Frontend::Running(tui, input, output, partial) = frontend else {
                anyhow::bail!(
                    "private engine generation ended without a confirmed shutdown{}",
                    wrapper_error.map(|e| format!(": {e}")).unwrap_or_default()
                );
            };
            let token = directory
                .path()
                .file_name()
                .and_then(|name| name.to_str())
                .context("missing recovery generation token")?;
            let session = tokio::select! {
                biased;
                reason = signals.recv() => return Err(Interrupted(reason).into()),
                result = recovery::park(tui, input, output, partial, token, status, wrapper_error) => result?,
            };
            // The old engine has already been waited. Recovery is a new
            // request, not completion of old-generation teardown.
            next = session.map(|session| Replacement {
                session,
                deadline: Instant::now() + SHUTDOWN_GRACE,
            });
        }
        if next.is_none() {
            return Ok(());
        }
    }
}

struct ShutdownSignals {
    terminate: Signal,
    interrupt: Signal,
}

impl ShutdownSignals {
    async fn recv(&mut self) -> &'static str {
        tokio::select! {
            biased;
            _ = self.terminate.recv() => "terminated",
            _ = self.interrupt.recv() => "interrupted",
        }
    }
}

fn request_engine_interrupt(pid: u32) -> std::io::Result<()> {
    // The generation clears this PID synchronously on reap. While unreaped
    // it cannot be reused, and a positive PID never targets a process group.
    let pid = libc::pid_t::try_from(pid).map_err(std::io::Error::other)?;
    if pid <= 0 {
        return Err(std::io::Error::other("invalid owned child PID"));
    }
    if unsafe { libc::kill(pid, libc::SIGINT) } == 0 {
        Ok(())
    } else {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(())
        } else {
            Err(error)
        }
    }
}

struct Replacement {
    session: Session,
    deadline: Instant,
}

const DRAIN_TIMEOUT: &str = "timed out draining private engine generation";

fn check_teardown_deadline(deadline: Option<Instant>) -> Result<()> {
    ensure!(
        deadline.is_none_or(|deadline| Instant::now() < deadline),
        "{DRAIN_TIMEOUT}"
    );
    Ok(())
}

async fn run_bounded_generation(
    child: &mut Child,
    listener: &UnixListener,
    frontend: &mut Frontend,
    signals: &mut ShutdownSignals,
    detached: bool,
) -> Result<Option<Replacement>> {
    // An idle interactive generation has no deadline. Once teardown begins,
    // a single non-extending deadline bounds both relay drain and child exit.
    let (started, deadline) = oneshot::channel();
    let started = Cell::new(Some(started));
    let cutoff = Cell::new(None);
    let start_teardown = || {
        if let Some(started) = started.take() {
            let at = Instant::now() + SHUTDOWN_GRACE;
            cutoff.set(Some(at));
            let _ = started.send(at);
        }
    };
    let owned_pid = Cell::new(child.id());
    let (result, shutdown) = {
        let generation = await_generation(
            run_generation(
                child,
                listener,
                frontend,
                &start_teardown,
                &owned_pid,
                detached,
            ),
            deadline,
            &cutoff,
        );
        tokio::pin!(generation);
        tokio::select! {
            biased;
            reason = signals.recv() => {
                // The engine reports SIGINT to Lua; it does not handle SIGTERM.
                // Both wrapper signals permanently veto this generation's handoff.
                start_teardown();
                if let Some(pid) = owned_pid.get() {
                    if let Err(error) = request_engine_interrupt(pid) {
                        eprintln!("requesting private engine interrupt: {error}");
                    }
                }
                (generation.await, Some(reason))
            },
            result = &mut generation => (result, None),
        }
    };
    if let Some(reason) = shutdown {
        // If relay failed early, still allow the already-signaled child to
        // exit up to the same cutoff before run_engines forces termination.
        if result.is_err() {
            if let Some(at) = cutoff.get() {
                let _ = tokio::time::timeout_at(at, child.wait()).await;
            }
        }
        return Err(Interrupted(reason).into());
    }
    result
}

async fn await_generation(
    generation: impl Future<Output = Result<Option<Session>>>,
    deadline: oneshot::Receiver<Instant>,
    cutoff: &Cell<Option<Instant>>,
) -> Result<Option<Replacement>> {
    tokio::select! {
        biased;
        result = generation => {
            // Preserve a ready primary process error. Readiness is not a
            // timestamp: a ready success cannot beat an elapsed deadline.
            let session = result?;
            let deadline = cutoff.get();
            check_teardown_deadline(deadline)?;
            session.map(|session| {
                Ok(Replacement { session, deadline: deadline.context("missing handoff deadline")? })
            }).transpose()
        },
        Ok(()) = async {
            sleep_until(deadline.await?).await;
            Ok::<_, oneshot::error::RecvError>(())
        } => Err(anyhow::anyhow!(DRAIN_TIMEOUT)),
    }
}

async fn run_generation(
    child: &mut Child,
    listener: &UnixListener,
    frontend: &mut Frontend,
    start_teardown: impl Fn(),
    owned_pid: &Cell<Option<u32>>,
    detached: bool,
) -> Result<Option<Session>> {
    let connected = std::cell::Cell::new(false);
    let request = async {
        let (socket, _) = match frontend {
            Frontend::Headless | Frontend::Pending(_) => listener.accept().await?,
            Frontend::Running(tui, _, _, _) => tokio::select! {
                connection = listener.accept() => connection?,
                result = tui.wait() => {
                    // The liveness check and replacement spawn can't be atomic.
                    let status = result?;
                    anyhow::bail!("terminal frontend exited while opening a replacement engine: {status}");
                }
            },
        };
        connected.set(true);
        if matches!(frontend, Frontend::Headless) {
            return handoff(socket, &start_teardown)
                .await
                .map(channel::End::Handoff);
        }
        // The first private accept (not the first display frame) is the
        // startup boundary. Until then, the engine can reject startup without
        // the frontend taking over the terminal.
        if let Frontend::Pending(command) = frontend {
            let mut tui = command.spawn().context("launching the terminal frontend")?;
            // Both are guaranteed by Stdio::piped() on the pending command.
            let input = BufReader::new(tui.stdout.take().context("missing piped TUI stdout")?);
            let output = tui.stdin.take().context("missing piped TUI stdin")?;
            *frontend = Frontend::Running(tui, input, output, Vec::new());
        }
        let Frontend::Running(tui, input, output, partial_input) = frontend else {
            unreachable!("accepted a terminal connection without a frontend");
        };
        channel::relay(
            socket,
            input,
            partial_input,
            output,
            async {
                let status = tui.wait().await?;
                ensure!(status.success(), "terminal frontend exited with {status}");
                Ok(())
            },
            &start_teardown,
        )
        .await
    };
    tokio::pin!(request);
    let exit = async {
        let status = child.wait().await?;
        owned_pid.set(None);
        Ok::<_, std::io::Error>(status)
    };
    tokio::pin!(exit);
    let (end, status) = tokio::select! {
        biased;
        status = &mut exit => {
            let status = status?;
            ensure!(status.success() || (detached && connected.get()), EngineExit(status));
            let end = if connected.get() {
                start_teardown();
                request.await.context("relaying private channel")?
            } else {
                channel::End::Closed
            };
            (end, status)
        }
        result = &mut request => {
            let end = result.context("relaying private channel")?;
            start_teardown();
            let status = exit.await?;
            (end, status)
        }
    };
    ensure!(
        status.success() || (detached && matches!(end, channel::End::Closed)),
        EngineExit(status)
    );
    match end {
        channel::End::Closed => Ok(None),
        channel::End::Handoff(session) => Ok(Some(session)),
        channel::End::FrontendExitedDuringHandoff(status) => status.map(|()| None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, future::poll_fn, os::unix::fs::PermissionsExt, task::Poll};

    #[tokio::test(start_paused = true)]
    async fn ready_handoff_at_deadline_cannot_reach_replacement() {
        let (start, timer) = oneshot::channel();
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        start.send(deadline).unwrap();
        let cutoff = Cell::new(Some(deadline));
        let (finish, ready) = oneshot::channel();
        let generation = await_generation(async { Ok(Some(ready.await?)) }, timer, &cutoff);
        tokio::pin!(generation);
        poll_fn(|cx| {
            assert!(generation.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;

        // Neither the generation nor the timer is polled during advance.
        let session =
            serde_json::from_str::<Session>(r#"{"resume":"saved","permission_mode":"auto"}"#)
                .unwrap();
        assert!(finish.send(session).is_ok());
        tokio::time::advance(SHUTDOWN_GRACE).await;
        let result = generation.await;
        assert!(matches!(result, Err(error) if error.to_string() == DRAIN_TIMEOUT));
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
        // A root that fits keeps the socket there.
        let (directory, _) = socket_directory(short.path(), &long).unwrap();
        assert!(directory.path().starts_with(short.path()));
    }

    #[test]
    fn report_preserves_observations_without_granting_replacement() {
        use nefor_protocol::private_executor::{
            Drain, ExecutorLoss, ExecutorWait, Persistence, Settlement, Status,
        };

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("report");
        let _writer = matched_report(&path).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(matched_report(&path).is_err());
        assert!(recovery::read_status(&path).is_none());
        for (wait, drain, allowed) in [
            (ExecutorWait::Exit(29), Drain::Forced, false),
            (ExecutorWait::Exit(29), Drain::Unknown, false),
            (ExecutorWait::Unknown, Drain::Completed, false),
            (ExecutorWait::Exit(256), Drain::Completed, false),
            (ExecutorWait::Signal(0), Drain::Completed, false),
            (ExecutorWait::Signal(15), Drain::Completed, true),
            (ExecutorWait::Exit(29), Drain::Completed, true),
        ] {
            let status = Status {
                selected_status: Some(0),
                host_finished: true,
                wait,
                drain,
                persistence: Persistence::RequestedUnconfirmed,
                settlement: Settlement::Unresolved,
            };
            fs::write(
                &path,
                format!("{}\n", serde_json::to_string(&status).unwrap()),
            )
            .unwrap();
            let observed = recovery::read_status(&path);
            assert_eq!(observed, Some(status));
            assert_eq!(status.allows_replacement(), allowed);
            assert_eq!(status.confirmed_shutdown(), None);
            let notice = ExecutorLoss {
                generation: "fixture".into(),
                status: observed,
                can_recover: true,
                wrapper_error: None,
            };
            assert_eq!(notice.allows_recovery(), allowed);
            assert_eq!(
                notice.wait(),
                if wait.observed() {
                    wait
                } else {
                    ExecutorWait::Unknown
                }
            );
        }
        let complete = Status {
            selected_status: Some(0),
            host_finished: true,
            wait: ExecutorWait::Exit(0),
            drain: Drain::Completed,
            persistence: Persistence::Unknown,
            settlement: Settlement::NoOutstanding,
        };
        for (persistence, expected) in [
            (Persistence::Unknown, None),
            (Persistence::NotRequested, Some(0)),
            (Persistence::RequestedUnconfirmed, None),
            (Persistence::ConfirmedNoJournal, Some(0)),
            (Persistence::ConfirmedSynced, Some(0)),
        ] {
            let status = Status {
                persistence,
                ..complete
            };
            fs::write(
                &path,
                format!("{}\n", serde_json::to_string(&status).unwrap()),
            )
            .unwrap();
            assert_eq!(
                recovery::read_status(&path).unwrap().confirmed_shutdown(),
                expected
            );
        }
        let unresolved = Status {
            settlement: Settlement::Unresolved,
            persistence: Persistence::ConfirmedSynced,
            ..complete
        };
        assert_eq!(unresolved.confirmed_shutdown(), None);
        assert!(unresolved.allows_replacement());
        let legacy =
            r#"{"selected_status":0,"host_finished":true,"wait":{"exit":0},"drain":"completed"}"#;
        fs::write(&path, format!("{legacy}\n")).unwrap();
        assert!(
            recovery::read_status(&path).is_none(),
            "missing persistence"
        );
        let missing_settlement = r#"{"selected_status":0,"host_finished":true,"wait":{"exit":0},"drain":"completed","persistence":"confirmed_synced"}"#;
        fs::write(&path, format!("{missing_settlement}\n")).unwrap();
        assert!(recovery::read_status(&path).is_none(), "missing settlement");
        fs::write(&path, serde_json::to_string(&complete).unwrap()).unwrap();
        assert!(
            recovery::read_status(&path).is_none(),
            "missing frame terminator"
        );
    }
}
