//! Sessions in the terminal, one engine after the other. The terminal stays open in between, with
//! what the person has typed.

mod relay;

use std::fs::File;
use std::io::{self, Seek as _, SeekFrom};
use std::os::unix::process::ExitStatusExt as _;
use std::path::Path;
use std::pin::pin;
use std::process::{ExitCode, ExitStatus};

use self::relay::{relay, RelayError, Terminal};
use crate::args::Launch;
use crate::engine::{kill, terminate, Engine, Programs, StartError, Stops};
use crate::log;

#[derive(Debug, thiserror::Error)]
pub(crate) enum SessionError {
    #[error(transparent)]
    Start(#[from] StartError),
    #[error(transparent)]
    Log(#[from] log::LogError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("relaying private channel: {0}")]
    Accept(#[source] io::Error),
    #[error("relaying private channel: {0}")]
    Relay(#[source] RelayError),
    #[error(transparent)]
    Close(RelayError),
}

/// Returns the exit status of the last engine. All of them write their trouble into `log`, or on
/// stderr without it.
pub(crate) async fn run(
    launch: &Launch,
    programs: &Programs,
    log: Option<&Path>,
    mut stops: Stops,
) -> Result<ExitCode, SessionError> {
    // It opens when a config connects.
    let mut terminal = None;
    let ended = run_engines(launch, programs, log, &mut stops, &mut terminal).await;
    let was_open = terminal.is_some();
    let closed = match terminal {
        Some(terminal) => terminal.close().await,
        None => Ok(()),
    };
    let (status, log_start) = ended?;
    if status.success() {
        closed.map_err(SessionError::Close)?;
    } else if let Some(log) = log {
        let path = log.display();
        eprintln!("nefor: engine exited with {status}; see {path} for details");
        if !was_open {
            // Nothing was on the screen that could have said why.
            let _ = print_from(log, log_start);
        }
    }
    let code = status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal));
    let code = code.and_then(|code| u8::try_from(code).ok());
    Ok(code.map_or(ExitCode::FAILURE, ExitCode::from))
}

fn print_from(log: &Path, start: u64) -> io::Result<()> {
    let mut log = File::open(log)?;
    log.seek(SeekFrom::Start(start))?;
    io::copy(&mut log, &mut io::stderr())?;
    Ok(())
}

/// Returns how the last engine ended, and where its part of the log begins.
async fn run_engines(
    launch: &Launch,
    programs: &Programs,
    log: Option<&Path>,
    stops: &mut Stops,
    terminal: &mut Option<Terminal>,
) -> Result<(ExitStatus, u64), SessionError> {
    let mut args = launch.argv.clone();
    let mut request_id = None;
    loop {
        let mut command = programs.engine_command(request_id.as_deref());
        let mut log_start = 0;
        if let Some(log) = log {
            let log = log::open(log)?;
            log_start = log.metadata()?.len();
            command.stderr(log);
        }
        let mut engine = Engine::start(command, &args)?;

        // What the config has asked for, if this is not the last one.
        let mut next = None;
        let mut was_stopped = false;
        let status = {
            let mut relay = pin!(async {
                let (config, _) = engine
                    .channel
                    .accept()
                    .await
                    .map_err(SessionError::Accept)?;
                let terminal = terminal.get_or_insert_with(Terminal::open);
                relay(config, terminal, &mut next)
                    .await
                    .map_err(SessionError::Relay)
            });
            let mut is_connected = true;
            loop {
                tokio::select! {
                    biased;
                    end = &mut relay, if is_connected => {
                        end?;
                        is_connected = false;
                    }
                    status = engine.process.wait() => break status?,
                    _ = stops.next() => {
                        if was_stopped {
                            kill(&engine.process);
                        } else {
                            terminate(&engine.process);
                        }
                        was_stopped = true;
                    }
                }
            }
        };
        match next {
            Some(session) if status.success() && !was_stopped => {
                args = launch.args_for_another(session.resume);
                request_id = session.request_id;
            }
            _ => return Ok((status, log_start)),
        }
    }
}
