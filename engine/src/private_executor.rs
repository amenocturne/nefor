//! Internal composition for an explicit, owned config child.

use std::{
    fs::File,
    io,
    os::fd::{AsFd, AsRawFd},
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::{atomic::Ordering, Arc, Mutex},
    time::Duration,
};

use nefor_protocol::{
    private_executor::{Drain, ExecutorWait, Status},
    PluginName,
};

use crate::{
    lua::executor::{self, ExecutorConfig, LuaExecutorEnd},
    ncp::{
        broker::{BrokerStopReason, ConfigBootRunError},
        transport::ExitOutcome,
        Broker, BrokerShared,
    },
};

#[derive(Debug)]
pub struct RunReport {
    /// A shutdown selected by the broker, not a child wait or a completion claim.
    pub requested_status: Option<i32>,
    pub stop: Result<BrokerStopReason, ConfigBootRunError>,
}

impl RunReport {
    /// Preserve the independent observations when forwarding across the
    /// private broker-to-wrapper boundary. A boot error may still have a wait.
    pub fn status(&self) -> Status {
        let (host_finished, wait, drain) = match &self.stop {
            Ok(BrokerStopReason::ExecutorEnded(end)) => (
                end.host_finished,
                end.outcome.as_ref(),
                if end.forced {
                    Drain::Forced
                } else {
                    Drain::Completed
                },
            ),
            Err(ConfigBootRunError::Boot(error)) => (false, error.outcome.as_ref(), Drain::Unknown),
            _ => (false, None, Drain::Unknown),
        };
        let wait = match wait {
            Some(ExitOutcome::CleanExit) => ExecutorWait::Exit(0),
            Some(ExitOutcome::ExitCode(code)) => ExecutorWait::Exit(*code),
            Some(ExitOutcome::Signal(signal)) => ExecutorWait::Signal(*signal),
            _ => ExecutorWait::Unknown,
        };
        Status {
            selected_status: self.requested_status,
            host_finished,
            wait,
            drain,
        }
    }
}

/// Start exactly one owned config child. The caller supplies its complete
/// command (including argv) and must drive this future through reaping.
/// No process status is synthesized from the shutdown request.
pub async fn run(
    shared: Arc<Mutex<BrokerShared>>,
    name: PluginName,
    command: Vec<String>,
    boot_budget: Duration,
) -> RunReport {
    let broker = Broker::new_detached(shared);
    let (code, selected) = broker.requested_exit_code_handle();
    let interrupt = broker.interrupt_handle();
    let signal = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt());
    let running = broker.run_with_config_boot_inheriting_output(name, command, vec![], boot_budget);
    tokio::pin!(running);
    let stop = if let Ok(mut signal) = signal {
        tokio::select! {
            stop = &mut running => stop,
            _ = signal.recv() => {
                interrupt.interrupt().await;
                running.await
            }
        }
    } else {
        running.await
    };
    RunReport {
        requested_status: selected
            .load(Ordering::SeqCst)
            .then(|| code.load(Ordering::SeqCst)),
        stop,
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ChildError {
    #[error("taking owned executor protocol: {0}")]
    Protocol(#[from] io::Error),
    #[error("running executor config: {0}")]
    Lua(#[from] mlua::Error),
}

/// One-shot child entry, called before reading stdin or launching any native
/// process. The caller must exit the child after observing this result. EOF
/// here is a transport observation, not proof the broker selected shutdown.
pub async fn run_child(
    init: PathBuf,
    argv: Vec<String>,
    config: ExecutorConfig,
) -> Result<LuaExecutorEnd, ChildError> {
    let stdin = io::stdin();
    let endpoint = UnixStream::from(stdin.as_fd().try_clone_to_owned()?);
    if !endpoint.peer_addr()?.is_unnamed() || !endpoint.local_addr()?.is_unnamed() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected an anonymous Unix socket pair",
        )
        .into());
    }
    let mut kind: libc::c_int = 0;
    let mut len = std::mem::size_of_val(&kind) as libc::socklen_t;
    // SAFETY: kind and len are live writable buffers of the indicated size.
    if unsafe {
        libc::getsockopt(
            endpoint.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            (&mut kind as *mut libc::c_int).cast(),
            &mut len,
        )
    } == -1
    {
        return Err(io::Error::last_os_error().into());
    }
    if kind != libc::SOCK_STREAM {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "expected a stream socket").into());
    }
    endpoint.set_nonblocking(true)?;
    let (reader, writer) = tokio::net::UnixStream::from_std(endpoint)?.into_split();
    let null = File::open("/dev/null")?;
    // SAFETY: both descriptors are live, and this one-shot entry runs before
    // anything else uses stdin. The protocol copy is close-on-exec.
    if unsafe { libc::dup2(null.as_raw_fd(), libc::STDIN_FILENO) } == -1 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(executor::run_config(Box::pin(reader), Box::pin(writer), init, argv, config).await?)
}
