//! The in-memory bus and the pipes it serves. Only the initial command’s
//! exit ends the engine without an explicit exit request.

use std::{
    collections::{HashMap, VecDeque},
    num::NonZeroUsize,
};

use crate::bus::{
    control::{BusCommand, BusFrame, ProcessError, ProcessName, ProcessObservation},
    frame::{
        normalize_line, read_frames, ConnectionId, ConnectionInbound, Framing, ReaderEnd, WriterEnd,
    },
};
use futures::{
    future::BoxFuture,
    future::{Fuse, FusedFuture},
    stream::FuturesUnordered,
    FutureExt, StreamExt,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

use super::{
    connection::{run_writer_observed, ConnectionOutbound},
    runner::{self, ChildIo},
    transport::{ExitOutcome, ProcessGroup, Transport},
    BrokerError, ProcessSpec, TerminalMode,
};

struct Peer {
    name: ProcessName,
    input: mpsc::UnboundedSender<ConnectionOutbound>,
    input_closed: bool,
    readers: usize,
    group: Option<ProcessGroup>,
    exit: Option<ExitOutcome>,
    writer: JoinHandle<()>,
    writer_failure: oneshot::Receiver<WriterEnd>,
}

struct Bus {
    log: Vec<String>,
    peers: HashMap<ConnectionId, Peer>,
    inbound: mpsc::UnboundedReceiver<((ConnectionId, Framing), ConnectionInbound)>,
    inbound_tx: mpsc::UnboundedSender<((ConnectionId, Framing), ConnectionInbound)>,
    exits: FuturesUnordered<BoxFuture<'static, (ConnectionId, ExitOutcome)>>,
    writer_errors: mpsc::UnboundedReceiver<ConnectionId>,
    writer_errors_tx: mpsc::UnboundedSender<ConnectionId>,
    initial: ConnectionId,
    next: Option<NonZeroUsize>,
    flush: Fuse<oneshot::Receiver<()>>,
    observations: VecDeque<(usize, ProcessObservation)>,
}

#[derive(Default)]
pub struct Broker {
    initial: Option<(Transport, ProcessName)>,
}

impl Broker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn start(&mut self, command: Vec<String>) -> Result<(), BrokerError> {
        if self.initial.is_some() {
            return Err(BrokerError::Io(std::io::Error::other(
                "initial command already started",
            )));
        }
        let spec = ProcessSpec {
            name: ProcessName::new("initial")?,
            command,
            terminal: TerminalMode::Detached,
        };
        let transport = runner::spawn(&spec, ChildIo::BusSocket)?;
        *self = Self::from_transport(transport, spec.name);
        Ok(())
    }

    pub fn from_transport(transport: Transport, name: ProcessName) -> Self {
        Self {
            initial: Some((transport, name)),
        }
    }

    pub async fn run(self) -> Result<i32, BrokerError> {
        let (transport, name) = self
            .initial
            .ok_or_else(|| BrokerError::Io(std::io::Error::other("missing initial command")))?;
        Bus::new(transport, name).run().await
    }
}

impl Bus {
    fn new(transport: Transport, name: ProcessName) -> Self {
        let (inbound_tx, inbound) = mpsc::unbounded_channel();

        let (writer_errors_tx, writer_errors) = mpsc::unbounded_channel();
        let mut bus = Self {
            log: Vec::new(),
            peers: HashMap::new(),
            inbound,
            inbound_tx,
            exits: FuturesUnordered::new(),
            writer_errors,
            writer_errors_tx,
            initial: ConnectionId::next(),
            next: None,
            flush: Fuse::terminated(),
            observations: VecDeque::new(),
        };
        bus.attach(bus.initial, transport, name);
        bus
    }

    fn attach(&mut self, id: ConnectionId, transport: Transport, name: ProcessName) {
        let (input, rx) = mpsc::unbounded_channel();
        let (failure_tx, writer_failure) = oneshot::channel();
        let writer = tokio::spawn(run_writer_observed(
            id,
            name.to_string(),
            transport.writer,
            rx,
            failure_tx,
            self.writer_errors_tx.clone(),
        ));
        let stream = if id == self.initial {
            Framing::Command
        } else {
            Framing::Stdout
        };
        tokio::spawn(read_frames(
            (id, stream),
            transport.reader,
            self.inbound_tx.clone(),
            stream,
        ));
        let readers = 1 + usize::from(transport.stderr.is_some());
        if let Some(stderr) = transport.stderr {
            tokio::spawn(read_frames(
                (id, Framing::Stderr),
                stderr,
                self.inbound_tx.clone(),
                Framing::Stderr,
            ));
        }
        // Only this loop reaps children, so a kill cannot race group ID reuse.
        self.exits
            .push(async move { (id, transport.exit.await) }.boxed());
        self.peers.insert(
            id,
            Peer {
                name,
                input,
                input_closed: false,
                readers,
                group: transport.group,
                exit: None,
                writer,
                writer_failure,
            },
        );
    }

    /// Run until an explicit exit command, or until the initial command exits
    /// without one; the caller drops the runtime to close the pipes. Direct
    /// children are not killed in place of EOF.
    async fn run(mut self) -> Result<i32, BrokerError> {
        loop {
            self.pump()?;
            tokio::select! {
                Some((id, message)) = self.inbound.recv() => {
                    if let Some(code) = self.handle_inbound(id, message)? {
                        return Ok(self.close(code));
                    }
                }
                Some((id, outcome)) = self.exits.next(), if !self.exits.is_empty() => {
                    if let Some(peer) = self.peers.get_mut(&id) {
                        peer.group = None;
                        peer.exit = Some(outcome);
                    }
                    if let Some(code) = self.finish_exit(id) {
                        return Ok(self.close(code));
                    }
                }
                Some(id) = self.writer_errors.recv() => {
                    // Fold stdout already accepted by the reader before the
                    // writer fault reaches the observer.
                    for _ in 0..self.inbound.len() {
                        if let Ok((id, message)) = self.inbound.try_recv() {
                            if let Some(code) = self.handle_inbound(id, message)? {
                                return Ok(self.close(code));
                            }
                        }
                    }
                    self.writer_failed(id);
                }
                _ = &mut self.flush, if !self.flush.is_terminated() => {}
            }
        }
    }

    fn close(&self, code: i32) -> i32 {
        for peer in self.peers.values() {
            peer.writer.abort();
        }
        code
    }

    fn handle_inbound(
        &mut self,
        (id, stream): (ConnectionId, Framing),
        message: ConnectionInbound,
    ) -> Result<Option<i32>, BrokerError> {
        let Some(peer) = self.peers.get(&id) else {
            return Ok(None);
        };
        match message {
            ConnectionInbound::Line(line) if stream == Framing::Command => {
                match serde_json::from_str::<BusCommand>(&line) {
                    Ok(BusCommand::Exit { code }) => return Ok(Some(code)),
                    Ok(command) => {
                        let frame = self.command(command);
                        if let Some(peer) = self.peers.get(&id) {
                            let _ = peer.input.send(ConnectionOutbound::Send(encode(&frame)?));
                        }
                    }
                    Err(error) => tracing::warn!(peer = %peer.name, %error, "invalid bus command"),
                }
            }
            ConnectionInbound::Line(line) if stream == Framing::Stderr => {
                self.observe(
                    id,
                    ProcessObservation::Stderr {
                        peer: peer.name.clone(),
                        line,
                    },
                );
            }
            ConnectionInbound::Line(line) => {
                self.observe(
                    id,
                    ProcessObservation::Stdout {
                        peer: peer.name.clone(),
                        lines: vec![line],
                    },
                );
            }
            ConnectionInbound::Closed { reason } => {
                let Some(peer) = self.peers.get_mut(&id) else {
                    return Ok(None);
                };
                peer.readers -= 1;
                if reason != ReaderEnd::Eof && stream == Framing::Stdout {
                    peer.input_closed = true;
                    peer.writer.abort();
                }
                self.writer_failed(id);
                let kind = match reason {
                    ReaderEnd::Eof => None,
                    ReaderEnd::IoError => Some("read_io"),
                    ReaderEnd::InvalidUtf8 => Some("invalid_utf8"),
                };
                if let Some(kind) = kind {
                    let phase = if stream == Framing::Stderr {
                        "stderr"
                    } else {
                        "read"
                    };
                    self.transport_error(id, phase, kind);
                }
                return Ok(self.finish_exit(id));
            }
        }
        Ok(None)
    }

    fn writer_failed(&mut self, id: ConnectionId) -> bool {
        let Some(peer) = self.peers.get_mut(&id) else {
            return false;
        };
        let Ok(reason) = peer.writer_failure.try_recv() else {
            return false;
        };
        peer.input_closed = true;
        self.transport_error(id, reason.phase(), reason.kind());
        true
    }

    fn transport_error(&mut self, id: ConnectionId, phase: &str, kind: &str) {
        let name = self.peers[&id].name.clone();
        let reason = serde_json::json!({"kind": kind});
        tracing::warn!(peer = %name, phase, %reason, "process transport failed");
        self.observe(
            id,
            ProcessObservation::TransportError {
                peer: name,
                phase: phase.into(),
                reason,
            },
        );
    }

    /// Returns the engine's exit code when the exited peer was the initial
    /// command.
    fn finish_exit(&mut self, id: ConnectionId) -> Option<i32> {
        let peer = self.peers.get(&id)?;
        if peer.readers != 0 {
            return None;
        }
        let outcome = peer.exit.clone()?;
        if outcome != ExitOutcome::CleanExit {
            tracing::warn!(peer = %peer.name, ?outcome, "process exited abnormally");
        }
        peer.writer.abort();
        self.writer_failed(id);
        let peer = self.peers.get(&id)?;
        let code = (self.initial == id).then(|| exit_code(&outcome));
        self.observe(
            id,
            ProcessObservation::Exit {
                peer: peer.name.clone(),
                outcome: process_outcome_body(outcome),
            },
        );
        self.peers.remove(&id);
        code
    }

    fn observe(&mut self, id: ConnectionId, observation: ProcessObservation) {
        if id == self.initial {
            return;
        }
        let through = self.log.len();
        // Batch adjacent stdout frames at the same bus position. A
        // terminal observation remains a separate ordered callback.
        if let ProcessObservation::Stdout { peer, lines } = &observation {
            if let Some((
                tail,
                ProcessObservation::Stdout {
                    peer: previous,
                    lines: queued,
                },
            )) = self.observations.back_mut()
            {
                if *tail == through && previous == peer {
                    queued.extend(lines.iter().cloned());
                    return;
                }
            }
        }
        self.observations.push_back((through, observation));
    }

    fn pump(&mut self) -> Result<(), BrokerError> {
        let peer = &self.peers[&self.initial];
        if !self.flush.is_terminated() || peer.input_closed {
            return Ok(());
        }
        let observation = self.observations.front().map(|(through, _)| *through);
        let frame = match self.next {
            Some(position) if position.get() <= observation.unwrap_or(self.log.len()) => {
                let row = self.log[position.get() - 1].clone();
                self.next = position.get().checked_add(1).and_then(NonZeroUsize::new);
                BusFrame::Entry { position, row }
            }
            Some(_) => match self.observations.pop_front() {
                Some((through, observation)) => BusFrame::Observation {
                    through,
                    observation,
                },
                None => return Ok(()),
            },
            None => return Ok(()),
        };
        let (credit, flushed) = oneshot::channel();
        let line = encode(&frame)?;
        if peer
            .input
            .send(ConnectionOutbound::SendTracked(line, credit))
            .is_ok()
        {
            self.flush = flushed.fuse();
        }
        Ok(())
    }

    fn command(&mut self, command: BusCommand) -> BusFrame {
        match command {
            BusCommand::Publish { request_id, batch } => {
                self.log.extend(batch);
                BusFrame::Published {
                    request_id,
                    through: self.log.len(),
                }
            }
            BusCommand::ReadFrom {
                request_id,
                position,
            } => {
                self.next = Some(position);
                BusFrame::Reading {
                    request_id,
                    through: self.log.len(),
                }
            }
            BusCommand::Spawn {
                request_id,
                peer,
                command,
                foreground,
            } => {
                let result = if self
                    .peers
                    .iter()
                    .any(|(&id, p)| id != self.initial && p.name == peer)
                {
                    Err(ProcessError::Failed {
                        message: format!("process already exists: {peer}"),
                    })
                } else {
                    let terminal = if foreground {
                        TerminalMode::Foreground
                    } else {
                        TerminalMode::Detached
                    };
                    let spec = ProcessSpec {
                        name: peer.clone(),
                        command,
                        terminal,
                    };
                    runner::spawn_process(&spec)
                        .map(|transport| {
                            self.attach(ConnectionId::next(), transport, peer);
                        })
                        .map_err(|error| ProcessError::Failed {
                            message: error.to_string(),
                        })
                };
                BusFrame::ProcessResult {
                    request_id,
                    error: result.err(),
                }
            }
            BusCommand::Deliver {
                request_id,
                peer,
                lines,
            } => {
                let result = lines
                    .into_iter()
                    .map(normalize_line)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|err| ProcessError::Failed {
                        message: err.to_string(),
                    })
                    .and_then(|lines| {
                        let target = self.input_peer(&peer)?;
                        for mut line in lines {
                            line.push('\n');
                            target
                                .input
                                .send(ConnectionOutbound::Send(line))
                                .map_err(|_| ProcessError::WriterClosed { peer: peer.clone() })?;
                        }
                        Ok(())
                    });
                BusFrame::ProcessResult {
                    request_id,
                    error: result.err(),
                }
            }
            BusCommand::CloseInput { request_id, peer } => {
                let result = self.input_peer(&peer).and_then(|target| {
                    target.input_closed = true;
                    target
                        .input
                        .send(ConnectionOutbound::Close)
                        .map_err(|_| ProcessError::WriterClosed { peer: peer.clone() })
                });
                BusFrame::ProcessResult {
                    request_id,
                    error: result.err(),
                }
            }
            BusCommand::Kill { request_id, peer } => {
                let result = self
                    .child(&peer)
                    .and_then(|target| target.group.as_ref())
                    .ok_or(ProcessError::Unavailable { peer })
                    .and_then(|group| {
                        group.kill().map_err(|error| ProcessError::Failed {
                            message: error.to_string(),
                        })
                    });
                BusFrame::ProcessResult {
                    request_id,
                    error: result.err(),
                }
            }
            BusCommand::Peers { request_id } => {
                let mut peers: Vec<_> = self
                    .peers
                    .iter()
                    .filter(|(id, p)| **id != self.initial && !p.input_closed)
                    .map(|(_, p)| p.name.clone())
                    .collect();
                peers.sort_by(|l, r| l.as_str().cmp(r.as_str()));
                BusFrame::Peers { request_id, peers }
            }
            BusCommand::Exit { .. } => unreachable!("exit needs no receipt"),
        }
    }

    fn child(&mut self, name: &ProcessName) -> Option<&mut Peer> {
        self.peers
            .iter_mut()
            .find_map(|(&id, p)| (id != self.initial && &p.name == name).then_some(p))
    }

    fn input_peer(&mut self, name: &ProcessName) -> Result<&mut Peer, ProcessError> {
        self.child(name)
            .filter(|p| !p.input_closed && p.exit.is_none() && !p.input.is_closed())
            .ok_or_else(|| ProcessError::Unavailable { peer: name.clone() })
    }
}

fn encode(frame: &BusFrame) -> Result<String, serde_json::Error> {
    let mut line = serde_json::to_string(frame)?;
    line.push('\n');
    Ok(line)
}

// The status a shell would report for the initial command.
fn exit_code(outcome: &ExitOutcome) -> i32 {
    match outcome {
        ExitOutcome::CleanExit => 0,
        ExitOutcome::ExitCode(code) => *code,
        ExitOutcome::Signal(signal) => 128 + signal,
        _ => 1,
    }
}

fn process_outcome_body(outcome: ExitOutcome) -> serde_json::Value {
    match outcome {
        ExitOutcome::CleanExit => serde_json::json!({ "kind": "clean_exit" }),
        ExitOutcome::ExitCode(code) => serde_json::json!({ "kind": "exit_code", "code": code }),
        ExitOutcome::Signal(signal) => serde_json::json!({ "kind": "signal", "signal": signal }),
        ExitOutcome::Crash => serde_json::json!({ "kind": "crash" }),
        ExitOutcome::Unknown { reason } => {
            serde_json::json!({ "kind": "unknown", "reason": reason })
        }
    }
}

#[cfg(test)]
mod tests;
