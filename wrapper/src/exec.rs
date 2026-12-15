//! Headless half of the private channel. Only the config projects session state.
use crate::args::Exec;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    io::{self, BufRead, Write},
    path::PathBuf,
    process::ExitStatus,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    net::{UnixListener, UnixStream},
    process::Child,
    signal::unix::Signal,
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
struct Socket {
    path: PathBuf,
    listener: UnixListener,
}
impl Drop for Socket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}
enum Input {
    Stdin(mpsc::UnboundedReceiver<String>),
    Listening(Socket),
    Attached(Socket, Lines<BufReader<UnixStream>>),
    Closed,
}
enum Action {
    Attach,
    Line(String),
}
impl Input {
    fn new(opts: &Exec) -> Result<Self> {
        if let Some(path) = &opts.control_socket {
            return Ok(Self::Listening(Socket {
                listener: UnixListener::bind(path)?,
                path: path.clone(),
            }));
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
    if opts.json {
        writeln!(io::stdout(), "{line}")?;
    }
    if event["type"] == "turn_finished" {
        if event["status"] == "success" {
            let answer = event["answer"].as_str().context("missing answer")?;
            if !opts.json {
                writeln!(io::stdout(), "{answer}")?;
            }
            if let Some(path) = &opts.output_last_message {
                std::fs::write(path, answer)?;
            }
        } else if !opts.json {
            eprintln!("nefor: {}", event["error"]);
        }
    }
    Ok(())
}

pub(crate) async fn run(
    listener: &UnixListener,
    opts: &Exec,
    interrupt: &mut Signal,
    terminate: &mut Signal,
    engine: &mut Child,
) -> Result<(ExitStatus, u8)> {
    let mut input = Input::new(opts)?;
    let (stream, _) = tokio::select! {
        biased;
        socket = listener.accept() => socket?,
        code = async { tokio::select! {
            _ = interrupt.recv() => 130,
            _ = terminate.recv() => 143,
        }} => {
            crate::supervisor::terminate_engine(engine)?;
            return Ok((engine.wait().await?, code));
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
            _ = interrupt.recv(), if open => Incoming::Signal(130),
            _ = terminate.recv(), if open => Incoming::Signal(143),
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
                        eprintln!("nefor: writing output: {err}");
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
    let status = engine.wait().await?;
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
