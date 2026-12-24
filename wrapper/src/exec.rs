//! Headless half of the private channel. Only the config projects session state.
use crate::args::Exec;
use crate::supervisor::{kill_engine_group, terminate_engine, Stops};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{self, BufRead, Write},
    path::PathBuf,
    process::ExitStatus,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    net::{UnixListener, UnixStream},
    process::Child,
    sync::mpsc,
};

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Control {
    Prompt { text: String },
    Steer { text: String },
    Cancel {},
    Compact {},
    Usage {},
    Stop {},
}
fn parse(line: &str) -> Result<Control> {
    let command = serde_json::from_str(line)?;
    if let Control::Prompt { text } | Control::Steer { text } = &command {
        ensure!(!text.trim().is_empty(), "empty text");
    }
    Ok(command)
}
async fn send(stream: &mut UnixStream, value: Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(&value)?;
    bytes.push(b'\n');
    stream.write_all(&bytes).await?;
    Ok(())
}
pub(crate) struct Socket {
    path: PathBuf,
    listener: UnixListener,
}
impl Drop for Socket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}
pub(crate) enum Input {
    Stdin(mpsc::UnboundedReceiver<String>),
    Listening(Socket),
    Attached(Socket, Lines<BufReader<UnixStream>>),
    Closed,
}
/// Try the `-o` file before a model is paid for the answer. An old answer in
/// it stays until the new one is there, and no empty file appears.
pub(crate) fn check_output_file(opts: &Exec) -> Result<()> {
    let Some(path) = &opts.output_last_message else {
        return Ok(());
    };
    match File::options().write(true).create_new(true).open(path) {
        Ok(_) => std::fs::remove_file(path),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            File::options().append(true).open(path).map(drop)
        }
        Err(err) => Err(err),
    }
    .with_context(|| format!("output file {}", path.display()))
}
enum Action {
    Attach,
    Line(String),
}
impl Input {
    pub(crate) fn new(opts: &Exec) -> Result<Self> {
        if let Some(path) = &opts.control_socket {
            return Ok(Self::Listening(Socket {
                listener: UnixListener::bind(path)
                    .with_context(|| format!("control socket {}", path.display()))?,
                path: path.clone(),
            }));
        }
        if opts.one_shot {
            // Its stdin belongs to the caller, such as a shell's `while read` loop.
            return Ok(Self::Closed);
        }
        // Tokio's blocking stdin would hold runtime shutdown open until the next keystroke.
        let (tx, rx) = mpsc::unbounded_channel();
        std::thread::Builder::new().spawn(move || {
            for line in io::stdin().lock().lines() {
                match line {
                    Ok(line) => {
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        eprintln!("nefor: stdin: {err}");
                        break;
                    }
                }
            }
        })?;
        Ok(Self::Stdin(rx))
    }
    async fn next(&mut self) -> Result<Action> {
        loop {
            match self {
                Self::Stdin(rx) => match rx.recv().await {
                    Some(line) => return Ok(Action::Line(line)),
                    None => *self = Self::Closed,
                },
                Self::Listening(socket) => {
                    let (peer, _) = socket.listener.accept().await?;
                    if let Self::Listening(socket) = std::mem::replace(self, Self::Closed) {
                        *self = Self::Attached(socket, BufReader::new(peer).lines());
                    }
                    return Ok(Action::Attach);
                }
                Self::Attached(_, peer) => match peer.next_line().await {
                    Ok(Some(line)) => return Ok(Action::Line(line)),
                    other => {
                        if let Err(err) = other {
                            eprintln!("nefor: socket: {err}")
                        }
                        self.detach()
                    }
                },
                Self::Closed => return std::future::pending().await,
            }
        }
    }
    fn detach(&mut self) {
        if let Self::Attached(socket, _) = std::mem::replace(self, Self::Closed) {
            *self = Self::Listening(socket)
        }
    }
    async fn show(&mut self, line: &str) {
        if let Self::Attached(_, peer) = self {
            if let Err(err) = peer
                .get_mut()
                .get_mut()
                .write_all(format!("{line}\n").as_bytes())
                .await
            {
                eprintln!("nefor: socket: {err}");
                self.detach()
            }
        }
    }
}

enum Phase {
    Starting,
    Live,
    Stopping(u8),
    Confirmed(u8),
}
fn output(opts: &Exec, line: &str, event: &Value) -> Result<()> {
    // `kind` marks what is meant for a terminal to draw.
    if opts.json && (opts.screen || event["kind"].is_null()) {
        writeln!(io::stdout(), "{line}")?;
    }
    if event["type"] == "turn_finished" {
        if event["status"] == "success" {
            let answer = event["answer"].as_str().context("missing answer")?;
            if !opts.json {
                writeln!(io::stdout(), "{answer}")?;
            }
            if let Some(path) = &opts.output_last_message {
                std::fs::write(path, answer).with_context(|| path.display().to_string())?;
            }
        } else if !opts.json {
            match event["error"]["message"].as_str() {
                Some(message) => eprintln!("nefor: {message}"),
                None => eprintln!("nefor: {}", event["error"]),
            }
        }
    } else if event["type"] == "error" && !opts.json {
        let field = |name: &str| event[name].as_str().unwrap_or_default().to_owned();
        eprintln!("nefor: {}: {}", field("title"), field("message"));
    }
    Ok(())
}

/// The answer to a second stop signal, once the graceful shutdown the first
/// one started or joined is not finishing: end the engine's whole process
/// group without a flush.
async fn killed(engine: &mut Child, code: u8) -> Result<(ExitStatus, u8)> {
    kill_engine_group(engine)?;
    Ok((engine.wait().await?, code))
}

pub(crate) async fn run(
    listener: &UnixListener,
    opts: &Exec,
    mut input: Input,
    stops: &mut Stops,
    engine: &mut Child,
) -> Result<(ExitStatus, u8)> {
    let (stream, _) = tokio::select! {
        biased;
        socket = listener.accept() => socket?,
        code = stops.recv() => {
            terminate_engine(engine)?;
            return tokio::select! {
                biased;
                status = engine.wait() => Ok((status?, code)),
                code = stops.recv() => killed(engine, code).await,
            };
        }
        status = engine.wait() => {
            let status = status?;
            return Ok((status, if status.code() == Some(2) { 2 } else { 1 }));
        }
    };
    let mut lines = BufReader::new(stream).lines();
    let prefix = format!(
        "exec-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let initial = format!("{prefix}-1");
    let mut counter = 1u64;
    let mut phase = Phase::Starting;
    let mut projecting = false;
    let mut output_failed = false;
    // The first signal is graceful in every phase; only a second one kills.
    let mut signalled = false;
    loop {
        let live = matches!(phase, Phase::Live);
        let open = live || matches!(phase, Phase::Starting);
        enum Incoming {
            Signal(u8),
            Frame(Option<String>),
            Control(Action),
        }
        let incoming = tokio::select! {
            biased;
            code = stops.recv() => {
                if std::mem::replace(&mut signalled, true) {
                    return killed(engine, code).await;
                }
                if !open {
                    // A stop is already flushing; this signal joins it.
                    continue;
                }
                Incoming::Signal(code)
            }
            frame = lines.next_line() => Incoming::Frame(frame?),
            action = input.next(), if live && !projecting => Incoming::Control(action?),
        };
        let writer = lines.get_mut().get_mut();
        let end = match incoming {
            Incoming::Signal(code) => code,
            Incoming::Frame(None) => break,
            Incoming::Frame(Some(line)) => {
                let event: Value = serde_json::from_str(&line)?;
                let kind = event["type"].as_str();
                if kind == Some("projection") {
                    if projecting {
                        input.show(&line).await;
                        projecting = false;
                    }
                    continue;
                }
                if !projecting {
                    input.show(&line).await;
                }
                if let Err(err) = output(opts, &line, &event) {
                    if !output_failed {
                        eprintln!("nefor: writing output: {err:#}");
                        output_failed = true;
                    }
                    if open {
                        phase = Phase::Stopping(1);
                        send(writer, json!({"type":"shutdown"})).await?;
                        continue;
                    }
                }
                match kind {
                    Some("ready") if matches!(phase, Phase::Starting) => {
                        if let Some(text) = &opts.prompt {
                            send(writer,json!({"type":"control","request_id":initial,"control":{"type":"prompt","text":text}})).await?;
                        }
                        phase = Phase::Live;
                        continue;
                    }
                    Some("turn_finished")
                        if live && opts.one_shot && event["request_id"] == initial =>
                    {
                        u8::from(event["status"] != "success")
                    }
                    Some("flushed") => {
                        let Phase::Stopping(code) = phase else {
                            anyhow::bail!("unexpected flush")
                        };
                        send(writer, json!({"type":"flush_received"})).await?;
                        phase = Phase::Confirmed(code);
                        continue;
                    }
                    _ => continue,
                }
            }
            Incoming::Control(Action::Attach) => {
                send(writer, json!({"type":"attach"})).await?;
                projecting = true;
                continue;
            }
            Incoming::Control(Action::Line(line)) => match parse(&line) {
                Err(err) => {
                    eprintln!("nefor: invalid control: {err}");
                    continue;
                }
                Ok(Control::Stop {}) => u8::from(opts.one_shot),
                Ok(Control::Prompt { .. }) if opts.one_shot => {
                    eprintln!("nefor: one-shot already has a prompt");
                    continue;
                }
                Ok(control) => {
                    counter += 1;
                    send(writer,json!({"type":"control","request_id":format!("{prefix}-{counter}"),"control":control})).await?;
                    continue;
                }
            },
        };
        phase = Phase::Stopping(end);
        send(writer, json!({"type":"shutdown"})).await?;
    }
    drop(lines);
    let status = loop {
        tokio::select! {
            biased;
            status = engine.wait() => break status?,
            code = stops.recv() => {
                if std::mem::replace(&mut signalled, true) {
                    return killed(engine, code).await;
                }
                terminate_engine(engine)?;
            }
        }
    };
    let code = match phase {
        Phase::Confirmed(code) if status.success() && !output_failed => code,
        Phase::Confirmed(_) if status.success() => 1,
        Phase::Starting if status.code() == Some(2) => 2,
        _ => {
            eprintln!("nefor: incomplete session or failed engine ({status})");
            1
        }
    };
    Ok((status, code))
}

#[cfg(test)]
mod tests;
