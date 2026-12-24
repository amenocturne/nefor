//! The log, the programs and the one client that is told of both.

use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    io,
    num::NonZeroUsize,
    pin::pin,
    time::Instant,
};

use futures::{
    future::{BoxFuture, Fuse, FusedFuture},
    stream::FuturesUnordered,
    FutureExt, StreamExt,
};
use tokio::{
    io::AsyncRead,
    net::UnixStream,
    sync::{mpsc, oneshot},
};

use crate::{
    lines::{read_lines, write_lines, Stream, Waiting},
    messages::{write_messages, MessageReader, Outbound},
    process::{self, ProcessGroup, SpawnError},
    protocol::{one_line, BusCommand, BusFrame, ProcessError, ProcessName, ProcessObservation},
};

/// Start this command as the client and serve it. Returns the exit code for the
/// engine.
///
/// Programs that still run are not killed: they see the end of their input
/// once the runtime is dropped.
pub async fn run(command: &[String]) -> Result<i32, SpawnError> {
    let (socket, exit) = process::start_client(command)?;
    Ok(serve(socket, exit).await)
}

/// Serve the client at the other end of this socket until it asks to exit or
/// ends by itself. `exit` resolves to its exit code.
pub async fn serve(client: UnixStream, exit: impl Future<Output = i32>) -> i32 {
    let (from_client, to_client) = client.into_split();
    let (events, mut happened) = mpsc::unbounded_channel();
    let (frames, queued_frames) = mpsc::unbounded_channel();
    tokio::spawn(read_commands(
        MessageReader::new(from_client),
        events.clone(),
    ));
    tokio::spawn(write_messages(to_client, queued_frames));
    let mut bus = Bus {
        log: Vec::new(),
        client: frames,
        written: Fuse::terminated(),
        read_next: None,
        observations: VecDeque::new(),
        programs: HashMap::new(),
        exits: FuturesUnordered::new(),
        events,
    };

    let mut exit = pin!(exit);
    let mut client_code = None;
    let mut commands_ended = false;
    loop {
        // The client's last commands may still be on the way when it has ended.
        if let (Some(code), true) = (client_code, commands_ended) {
            if code != 0 {
                tracing::warn!(code, "the client ended without asking the engine to exit");
            }
            return code;
        }
        bus.tell_next();
        tokio::select! {
            Some(event) = happened.recv() => match event {
                Event::Command(command) => if let Some(code) = bus.obey(command) {
                    return code;
                },
                Event::CommandsEnded => commands_ended = true,
                Event::Line { program, stream, line } => bus.wrote(program, stream, line),
                Event::OutputEnded { program, broken } => bus.output_ended(program, broken),
            },
            // Only this loop waits for the programs, so none can end, and its
            // process group ID get another owner, while a command kills it.
            Some((program, code)) = bus.exits.next() => bus.ended(program, code),
            code = &mut exit, if client_code.is_none() => client_code = Some(code),
            _ = &mut bus.written, if !bus.written.is_terminated() => {}
        }
    }
}

enum Event {
    /// An error is a line that is no command.
    Command(io::Result<BusCommand>),
    CommandsEnded,
    Line {
        program: ProcessName,
        stream: Stream,
        line: String,
    },
    /// The last of one stream. A program whose messages can't be read is broken.
    OutputEnded {
        program: ProcessName,
        broken: bool,
    },
}

struct Bus {
    log: Vec<String>,
    client: mpsc::UnboundedSender<Outbound<BusFrame>>,
    /// Pending while a row or an observation is being written to the client.
    /// The next one waits for it, so an answer has at most one ahead of it.
    written: Fuse<oneshot::Receiver<()>>,
    /// The next row for the client, once it reads the log.
    read_next: Option<NonZeroUsize>,
    /// What programs did, each with the length of the log at that moment.
    observations: VecDeque<(usize, ProcessObservation)>,
    programs: HashMap<ProcessName, Program>,
    exits: FuturesUnordered<BoxFuture<'static, (ProcessName, i32)>>,
    events: mpsc::UnboundedSender<Event>,
}

struct Program {
    /// Nothing once its stdin is closed.
    input: Option<mpsc::UnboundedSender<Waiting>>,
    /// Stdout and stderr, while they are open.
    open_outputs: u8,
    state: State,
}

enum State {
    Running(ProcessGroup),
    /// It has ended, but its output may still be open.
    Ended(i32),
}

impl Bus {
    /// Do it and answer. Returns the exit code when the engine is to exit.
    fn obey(&mut self, command: io::Result<BusCommand>) -> Option<i32> {
        let result = |result: Result<(), ProcessError>| BusFrame::ProcessResult {
            error: result.err(),
        };
        let answer = match command {
            Err(error) => result(Err(ProcessError::Failed {
                message: format!("invalid bus command: {error}"),
            })),
            Ok(BusCommand::Exit { code }) => return Some(code),
            Ok(BusCommand::Publish { batch }) => {
                self.log.extend(batch);
                BusFrame::Published {
                    through: self.log.len(),
                }
            }
            Ok(BusCommand::ReadFrom { position }) => {
                self.read_next = Some(position);
                BusFrame::Reading {
                    through: self.log.len(),
                }
            }
            Ok(BusCommand::Spawn { peer, command }) => result(self.start(peer, &command)),
            Ok(BusCommand::Deliver { peer, line }) => result(self.write(peer, line)),
            Ok(BusCommand::CloseInput { peer }) => result(self.close_input(peer)),
            Ok(BusCommand::Kill { peer }) => result(self.kill(peer)),
        };
        self.send(answer, None);
        None
    }

    fn send(&self, message: BusFrame, written: Option<oneshot::Sender<()>>) -> bool {
        self.client.send(Outbound { message, written }).is_ok()
    }

    /// Give the client the next row or observation, in the order they happened.
    fn tell_next(&mut self) {
        let Some(position) = self.read_next else {
            return;
        };
        if !self.written.is_terminated() {
            return;
        }
        let rows_first = self
            .observations
            .front()
            .map_or(self.log.len(), |(through, _)| *through);
        let frame = if position.get() <= rows_first {
            self.read_next = position.checked_add(1);
            BusFrame::Entry {
                position,
                row: self.log[position.get() - 1].clone(),
            }
        } else if let Some((through, observation)) = self.observations.pop_front() {
            BusFrame::Observation {
                through,
                observation,
            }
        } else {
            return;
        };
        let (written, is_written) = oneshot::channel();
        if self.send(frame, Some(written)) {
            self.written = is_written.fuse();
        }
    }

    fn start(&mut self, name: ProcessName, command: &[String]) -> Result<(), ProcessError> {
        let failed = |message| ProcessError::Failed { message };
        if self.programs.contains_key(&name) {
            return Err(failed(format!("process already exists: {name}")));
        }
        let started =
            process::start_program(&name, command).map_err(|error| failed(error.to_string()))?;
        self.read(&name, Stream::Stdout, started.stdout);
        self.read(&name, Stream::Stderr, started.stderr);
        let (input, lines) = mpsc::unbounded_channel();
        let program = name.clone();
        tokio::spawn(async move {
            if let Err(error) = write_lines(&program, started.stdin, lines).await {
                tracing::warn!(%program, %error, "can't write to a program any more");
            }
        });
        let ended = name.clone();
        self.exits
            .push(started.exit.map(move |code| (ended, code)).boxed());
        self.programs.insert(
            name,
            Program {
                input: Some(input),
                open_outputs: 2,
                state: State::Running(started.group),
            },
        );
        Ok(())
    }

    fn read(
        &self,
        name: &ProcessName,
        stream: Stream,
        from: impl AsyncRead + Unpin + Send + 'static,
    ) {
        let program = name.clone();
        let events = self.events.clone();
        tokio::spawn(async move {
            let pass_on = |line| {
                let _ = events.send(Event::Line {
                    program: program.clone(),
                    stream,
                    line,
                });
            };
            let read = read_lines(from, stream, pass_on).await;
            if let Err(error) = &read {
                tracing::warn!(%program, ?stream, %error, "can't read a program's output any more");
            }
            let _ = events.send(Event::OutputEnded {
                program,
                broken: read.is_err() && stream == Stream::Stdout,
            });
        });
    }

    fn write(&mut self, name: ProcessName, line: String) -> Result<(), ProcessError> {
        let line = one_line(line)?;
        let since = Instant::now();
        // It can't be sent once the program has stopped reading.
        self.input_of(&name)
            .and_then(|input| input.as_ref()?.send(Waiting { since, line }).ok())
            .ok_or(ProcessError::Unavailable { peer: name })
    }

    /// What was already sent is still written, and then the pipe closes.
    fn close_input(&mut self, name: ProcessName) -> Result<(), ProcessError> {
        self.input_of(&name)
            .and_then(Option::take)
            .map(drop)
            .ok_or(ProcessError::Unavailable { peer: name })
    }

    /// The input of a program that runs. Nothing is in it once it was closed.
    fn input_of(
        &mut self,
        name: &ProcessName,
    ) -> Option<&mut Option<mpsc::UnboundedSender<Waiting>>> {
        self.programs
            .get_mut(name)
            .filter(|program| matches!(program.state, State::Running(_)))
            .map(|program| &mut program.input)
    }

    fn kill(&mut self, name: ProcessName) -> Result<(), ProcessError> {
        match self.programs.get(&name).map(|program| &program.state) {
            Some(State::Running(group)) => group.kill().map_err(|error| ProcessError::Failed {
                message: error.to_string(),
            }),
            Some(State::Ended(_)) | None => Err(ProcessError::Unavailable { peer: name }),
        }
    }

    fn wrote(&mut self, program: ProcessName, stream: Stream, line: String) {
        if stream == Stream::Stderr {
            return self.observe(ProcessObservation::Stderr {
                peer: program,
                line,
            });
        }
        // Lines that follow each other go to the client together.
        if let Some((through, ProcessObservation::Stdout { peer, lines })) =
            self.observations.back_mut()
        {
            if *through == self.log.len() && *peer == program {
                lines.push(line);
                return;
            }
        }
        self.observe(ProcessObservation::Stdout {
            peer: program,
            lines: vec![line],
        });
    }

    fn observe(&mut self, observation: ProcessObservation) {
        self.observations.push_back((self.log.len(), observation));
    }

    fn output_ended(&mut self, name: ProcessName, broken: bool) {
        if let Some(program) = self.programs.get_mut(&name) {
            program.open_outputs -= 1;
            if broken {
                program.input = None;
            }
        }
        self.forget_if_done(name);
    }

    fn ended(&mut self, name: ProcessName, code: i32) {
        if let Some(program) = self.programs.get_mut(&name) {
            program.state = State::Ended(code);
        }
        self.forget_if_done(name);
    }

    /// A program is done when it has ended and all of its output was read.
    fn forget_if_done(&mut self, name: ProcessName) {
        let Some(Program {
            open_outputs: 0,
            state: State::Ended(code),
            ..
        }) = self.programs.get(&name)
        else {
            return;
        };
        let code = *code;
        self.programs.remove(&name);
        self.observe(ProcessObservation::Exit { peer: name, code });
    }
}

async fn read_commands<R: AsyncRead + Unpin>(
    mut commands: MessageReader<R>,
    events: mpsc::UnboundedSender<Event>,
) {
    while let Some(command) = commands.next().await.transpose() {
        let ended = matches!(&command, Err(error) if error.kind() != io::ErrorKind::InvalidData);
        if ended || events.send(Event::Command(command)).is_err() {
            break;
        }
    }
    let _ = events.send(Event::CommandsEnded);
}
