//! The engine of one session: starting it with a channel to its config, and stopping it.

use std::ffi::OsString;
use std::fs::Permissions;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Stdio;

use tempfile::TempDir;
use tokio::net::UnixListener;
use tokio::process::{Child, Command};
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::mpsc;

/// Tells the config which request of the person its session was started for, so that it can say
/// whether that has worked.
const REQUEST_ID: &str = "NEFOR_PRIVATE_SESSION_REQUEST_ID";

/// What an engine is started with.
pub(crate) struct Programs {
    pub(crate) engine: PathBuf,
    /// Runs the Lua of the config.
    pub(crate) executor: PathBuf,
    pub(crate) config: PathBuf,
    pub(crate) data: PathBuf,
    /// A checkout to take nefor's own Lua from.
    pub(crate) dev_dir: Option<PathBuf>,
}

impl Programs {
    pub(crate) fn engine_command(&self, request_id: Option<&str>) -> Command {
        let mut command = Command::new(&self.engine);
        command
            .args([&self.executor, &self.config, &self.data])
            .env("NEFOR_CONFIG_DIR", &self.config)
            .env("NEFOR_DATA_DIR", &self.data)
            // `nefor` may itself run in a session, which has these two of its own.
            .env_remove("NEFOR_DEV_DIR")
            .env_remove(REQUEST_ID)
            .envs(self.dev_dir.iter().map(|dir| ("NEFOR_DEV_DIR", dir)))
            .envs(request_id.map(|id| (REQUEST_ID, id)));
        command
    }
}

pub(crate) struct Engine {
    pub(crate) process: Child,
    /// The config connects here.
    pub(crate) channel: UnixListener,
    /// Holds the socket of the channel, and is deleted with this.
    _directory: TempDir,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum StartError {
    #[error(transparent)]
    TempDir(io::Error),
    #[error(transparent)]
    Bind(io::Error),
    #[error("launching private engine: {0}")]
    Spawn(#[source] io::Error),
}

impl Engine {
    /// Run `command` with a channel and the arguments for the config.
    pub(crate) fn start(mut command: Command, args: &[OsString]) -> Result<Self, StartError> {
        // Not in `TMPDIR`, whose path may be longer than that of a socket can be.
        let directory = tempfile::Builder::new()
            .prefix("nefor-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in("/tmp")
            .map_err(StartError::TempDir)?;
        let path = directory.path().join("channel");
        let channel = UnixListener::bind(&path).map_err(StartError::Bind)?;
        let process = command
            .arg("--channel")
            .arg(path)
            .args(args)
            .stdin(Stdio::null())
            // Ctrl+C in the terminal is for `nefor`, which then ends the engine in order.
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .map_err(StartError::Spawn)?;
        Ok(Self {
            process,
            channel,
            _directory: directory,
        })
    }
}

/// Ask the engine to end.
pub(crate) fn terminate(engine: &Child) {
    if let Some(number) = engine.id() {
        send_signal(number as libc::pid_t, libc::SIGTERM);
    }
}

/// End the engine and all it has started at once.
pub(crate) fn kill(engine: &Child) {
    if let Some(number) = engine.id() {
        // It leads a process group, which has the same number.
        send_signal(-(number as libc::pid_t), libc::SIGKILL);
    }
}

/// It is no failure if nobody is left to get it.
fn send_signal(target: libc::pid_t, signal: libc::c_int) {
    // SAFETY: an engine has a number only until it was waited for, and no other process can get
    // the same one before.
    unsafe { libc::kill(target, signal) };
}

/// Signals that ask `nefor` to end, as the exit status that each asks for. The first one ends the
/// session in order. If that takes too long for the person, a second one kills the engine.
pub(crate) struct Stops(pub(crate) mpsc::UnboundedReceiver<u8>);

impl Stops {
    pub(crate) fn from_signals() -> io::Result<Self> {
        let (sender, receiver) = mpsc::unbounded_channel();
        for (kind, status) in [
            (SignalKind::interrupt(), 130),
            (SignalKind::terminate(), 143),
            // The terminal was closed. The engine, in its own process group, is not told.
            (SignalKind::hangup(), 129),
        ] {
            let mut signals = signal(kind)?;
            let sender = sender.clone();
            tokio::spawn(async move {
                while signals.recv().await.is_some() && sender.send(status).is_ok() {}
            });
        }
        Ok(Self(receiver))
    }

    pub(crate) async fn next(&mut self) -> u8 {
        match self.0.recv().await {
            Some(status) => status,
            None => std::future::pending().await,
        }
    }
}
