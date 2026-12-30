//! `nefor exec`: a session without a screen, for scripts. The config sends what happens as JSON
//! lines. This prints answers or all of them, and hands on what the caller wants (`controls`).

mod controls;

use std::fs::File;
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::process::{ExitCode, ExitStatus};
use std::time::SystemTime;

use serde_json::{json, Value};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::process::Child;

use self::controls::{Command, Control, Controls, SocketError};
use crate::args::{ExecOptions, Launch};
use crate::engine::{kill, terminate, Engine, Programs, StartError, Stops};

#[derive(Debug, Error)]
pub(crate) enum PrepareError {
    #[error("output file {path}: {source}")]
    Output { path: PathBuf, source: io::Error },
    #[error(transparent)]
    Socket(#[from] SocketError),
}

/// Find what is wrong with the options before a model is paid for an answer.
pub(crate) fn prepare(options: &ExecOptions) -> Result<Controls, PrepareError> {
    check_output_file(options)?;
    Controls::open(options).map_err(PrepareError::from)
}

/// The answer that is in it stays until there is a new one, and no empty file appears.
fn check_output_file(options: &ExecOptions) -> Result<(), PrepareError> {
    let Some(path) = &options.output_last_message else {
        return Ok(());
    };
    let created = File::options().write(true).create_new(true).open(path);
    match created {
        Ok(_) => std::fs::remove_file(path),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            File::options().append(true).open(path).map(drop)
        }
        Err(error) => Err(error),
    }
    .map_err(|source| PrepareError::Output {
        path: path.clone(),
        source,
    })
}

#[derive(Debug, Error)]
pub(crate) enum ExecError {
    #[error(transparent)]
    Start(#[from] StartError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

pub(crate) async fn run(
    launch: &Launch,
    programs: &Programs,
    options: &ExecOptions,
    controls: Controls,
    mut stops: Stops,
) -> Result<ExitCode, ExecError> {
    let mut engine = Engine::start(programs.engine_command(None), &launch.argv)?;
    let code = run_session(&mut engine, options, controls, &mut stops).await?;
    Ok(code.into())
}

/// Returns the exit status for `nefor`.
async fn run_session(
    engine: &mut Engine,
    options: &ExecOptions,
    controls: Controls,
    stops: &mut Stops,
) -> Result<u8, ExecError> {
    let (config, _) = tokio::select! {
        biased;
        connection = engine.channel.accept() => connection?,
        status = engine.process.wait() => {
            return Ok(if is_startup_error(status?) { 2 } else { 1 });
        }
        code = stops.next() => {
            terminate(&engine.process);
            return Ok(match end_of(&mut engine.process, stops, true).await? {
                End::Exited(_) => code,
                End::Killed(code) => code,
            });
        }
    };

    let mut session = Session {
        options,
        config: BufReader::new(config).lines(),
        controls,
        is_attaching: false,
        request_prefix: request_prefix(),
        requests: 0,
        phase: Phase::Starting,
        output_failed: false,
    };
    let mut was_stopped = false;
    loop {
        let takes_controls = matches!(session.phase, Phase::Live) && !session.is_attaching;
        tokio::select! {
            biased;
            code = stops.next() => {
                if was_stopped {
                    kill(&engine.process);
                    engine.process.wait().await?;
                    return Ok(code);
                }
                was_stopped = true;
                // It may already be about to end.
                if session.phase.is_open() {
                    session.stop(code).await?;
                }
            }
            line = session.config.next_line() => match line? {
                Some(line) => session.hear(&line).await?,
                None => break,
            },
            control = session.controls.next(), if takes_controls => {
                session.obey(control?).await?;
            }
        }
    }

    let status = match end_of(&mut engine.process, stops, was_stopped).await? {
        End::Exited(status) => status,
        End::Killed(code) => return Ok(code),
    };
    Ok(match session.phase {
        Phase::Saved(code) if status.success() => code,
        Phase::Starting if is_startup_error(status) => 2,
        _ => {
            eprintln!("nefor: incomplete session or failed engine ({status})");
            1
        }
    })
}

/// Another process may use the same session after this one, so the number of it is not enough.
fn request_prefix() -> String {
    let now = SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default();
    format!("exec-{}-{}", std::process::id(), now.as_nanos())
}

/// The config could not be loaded.
fn is_startup_error(status: ExitStatus) -> bool {
    status.code() == Some(2)
}

enum End {
    Exited(ExitStatus),
    /// By a second signal, which asks for this exit status.
    Killed(u8),
}

async fn end_of(engine: &mut Child, stops: &mut Stops, mut was_stopped: bool) -> io::Result<End> {
    loop {
        tokio::select! {
            biased;
            status = engine.wait() => return Ok(End::Exited(status?)),
            code = stops.next() => {
                if was_stopped {
                    kill(engine);
                    engine.wait().await?;
                    return Ok(End::Killed(code));
                }
                terminate(engine);
                was_stopped = true;
            }
        }
    }
}

/// How far the session is. The last two have the exit status it ends with.
#[derive(Clone, Copy)]
enum Phase {
    /// The config is not ready for a prompt.
    Starting,
    Live,
    /// The config was asked to end the session.
    Stopping(u8),
    /// It has saved everything.
    Saved(u8),
}

impl Phase {
    fn is_open(self) -> bool {
        matches!(self, Self::Starting | Self::Live)
    }
}

struct Session<'a> {
    options: &'a ExecOptions,
    config: Lines<BufReader<UnixStream>>,
    controls: Controls,
    /// Somebody has come to the control socket, and the config has not yet told them what
    /// happened before.
    is_attaching: bool,
    request_prefix: String,
    requests: u32,
    phase: Phase,
    /// A failure was reported, and the next one would be the same.
    output_failed: bool,
}

impl Session<'_> {
    async fn send(&mut self, message: Value) -> io::Result<()> {
        let config = self.config.get_mut().get_mut();
        config.write_all(format!("{message}\n").as_bytes()).await?;
        Ok(())
    }

    async fn request(&mut self, control: Control) -> io::Result<()> {
        self.requests += 1;
        let id = self.request_id(self.requests);
        self.send(json!({"type": "control", "request_id": id, "control": control}))
            .await
    }

    fn request_id(&self, number: u32) -> String {
        format!("{}-{number}", self.request_prefix)
    }

    /// Ask the config to save the session and end.
    async fn stop(&mut self, code: u8) -> io::Result<()> {
        self.phase = Phase::Stopping(code);
        self.send(json!({"type": "shutdown"})).await
    }

    /// Something has happened in the session.
    async fn hear(&mut self, line: &str) -> Result<(), ExecError> {
        let event: Value = serde_json::from_str(line)?;
        let kind = event["type"].as_str();
        if kind == Some("projection") {
            // All that somebody who has just attached should know.
            self.controls.show(line).await;
            self.is_attaching = false;
            return Ok(());
        }
        if !self.is_attaching {
            self.controls.show(line).await;
        }
        if let Err(error) = print(self.options, line, &event) {
            if !self.output_failed {
                eprintln!("nefor: writing output: {error}");
                self.output_failed = true;
            }
            if self.phase.is_open() {
                return self.stop(1).await.map_err(ExecError::from);
            }
            self.phase = Phase::Stopping(1);
        }
        match (kind, self.phase) {
            (Some("ready"), Phase::Starting) => {
                self.phase = Phase::Live;
                if let Some(text) = self.options.prompt.clone() {
                    self.request(Control::Prompt { text }).await?;
                }
            }
            (Some("turn_finished"), Phase::Live)
                if self.options.one_shot
                    && event["request_ids"].as_array().is_some_and(|ids| {
                        let first = self.request_id(1);
                        ids.iter().any(|id| id == &first)
                    }) =>
            {
                let has_failed = event["status"] != "success";
                self.stop(has_failed.into()).await?;
            }
            (Some("flushed"), Phase::Stopping(code)) => {
                let has_failed = event["has_failed"] == true;
                self.phase = Phase::Saved(if code == 0 { has_failed.into() } else { code });
                self.send(json!({"type": "flush_received"})).await?;
            }
            _ => {}
        }
        Ok(())
    }

    /// The caller wants something.
    async fn obey(&mut self, command: Command) -> io::Result<()> {
        let is_one_shot = self.options.one_shot;
        match command {
            Command::Attach => {
                self.is_attaching = true;
                self.send(json!({"type": "attach"})).await?;
            }
            // Before its only answer, a one-shot run has failed.
            Command::Control(Control::Stop {}) => self.stop(is_one_shot.into()).await?,
            Command::Control(Control::Prompt { .. }) if is_one_shot => {
                eprintln!("nefor: one-shot already has a prompt");
            }
            Command::Control(control) => self.request(control).await?,
        }
        Ok(())
    }
}

#[derive(Debug, Error)]
enum OutputError {
    #[error(transparent)]
    Stdout(#[from] io::Error),
    #[error("missing answer")]
    MissingAnswer,
    #[error("{path}: {source}")]
    File { path: PathBuf, source: io::Error },
}

/// Print an event, or what a person should know of it.
fn print(options: &ExecOptions, line: &str, event: &Value) -> Result<(), OutputError> {
    let is_for_screen = !event["kind"].is_null();
    if options.json && (options.screen || !is_for_screen) {
        writeln!(io::stdout(), "{line}")?;
    }
    match event["type"].as_str() {
        Some("turn_finished") if event["status"] == "success" => {
            let answer = event["answer"].as_str().ok_or(OutputError::MissingAnswer)?;
            if !options.json {
                writeln!(io::stdout(), "{answer}")?;
            }
            if let Some(path) = &options.output_last_message {
                std::fs::write(path, answer).map_err(|source| OutputError::File {
                    path: path.clone(),
                    source,
                })?;
            }
        }
        Some("turn_finished") if !options.json => match event["error"]["message"].as_str() {
            Some(message) => eprintln!("nefor: {message}"),
            None => eprintln!("nefor: {}", event["error"]),
        },
        Some("error") if !options.json => {
            let field = |name: &str| event[name].as_str().unwrap_or_default().to_owned();
            eprintln!("nefor: {}: {}", field("title"), field("message"));
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests;
