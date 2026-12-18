//! The in-memory bus and the pipes it serves. Only the initial command’s
//! exit ends the engine without an explicit exit request.

use std::{
    collections::{HashMap, VecDeque},
    num::NonZeroUsize,
};

use crate::bus::{
    control::{BusCommand, BusFrame, ProcessError, ProcessName, ProcessObservation},
    frame::{normalize_line, ConnectionId, ConnectionInbound, ReaderEnd, WriterEnd},
};
use futures::{future::BoxFuture, stream::FuturesUnordered, StreamExt};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

use super::{
    connection::{
        run_exit_watcher, run_framed_reader, run_reader, run_writer_observed, ConnectionOutbound,
    },
    runner::{self, ChildIo},
    transport::{ExitOutcome, Transport},
    BrokerError, ProcessSpec, TerminalMode,
};

type BusWrite = BoxFuture<'static, ConnectionId>;

#[derive(Default)]
struct BusRead {
    next: Option<NonZeroUsize>,
    writing: bool,
    observations: VecDeque<(usize, ProcessObservation)>,
}

enum Role {
    Command(BusRead),
    Process { observer: ConnectionId },
}

impl Role {
    fn bus(&mut self) -> Option<&mut BusRead> {
        match self {
            Self::Command(bus) => Some(bus),
            Self::Process { .. } => None,
        }
    }
}

enum Wait {
    NoChild,
    Running,
    Exited(ExitOutcome),
}

struct Peer {
    name: ProcessName,
    role: Role,
    input: mpsc::UnboundedSender<ConnectionOutbound>,
    input_closed: bool,
    reader_closed: bool,
    wait: Wait,
    writer: JoinHandle<()>,
    writer_failure: oneshot::Receiver<WriterEnd>,
}

pub struct Broker {
    log: Vec<String>,
    peers: HashMap<ConnectionId, Peer>,
    inbound: mpsc::UnboundedReceiver<(ConnectionId, ConnectionInbound)>,
    inbound_tx: mpsc::UnboundedSender<(ConnectionId, ConnectionInbound)>,
    exits: mpsc::UnboundedReceiver<(ConnectionId, ExitOutcome)>,
    exits_tx: mpsc::UnboundedSender<(ConnectionId, ExitOutcome)>,
    writer_errors: mpsc::UnboundedReceiver<ConnectionId>,
    writer_errors_tx: mpsc::UnboundedSender<ConnectionId>,
    writes: FuturesUnordered<BusWrite>,
    // The engine lives as long as its initial command: once that process is
    // gone nothing can send Exit, so its final exit ends the engine.
    initial: Option<ConnectionId>,
}

impl Default for Broker {
    fn default() -> Self {
        Self::new()
    }
}

impl Broker {
    pub fn new() -> Self {
        let (inbound_tx, inbound) = mpsc::unbounded_channel();
        let (exits_tx, exits) = mpsc::unbounded_channel();
        let (writer_errors_tx, writer_errors) = mpsc::unbounded_channel();
        Self {
            log: Vec::new(),
            peers: HashMap::new(),
            inbound,
            inbound_tx,
            exits,
            exits_tx,
            writer_errors,
            writer_errors_tx,
            writes: FuturesUnordered::new(),
            initial: None,
        }
    }

    pub fn start(&mut self, command: Vec<String>) -> Result<(), BrokerError> {
        let spec = ProcessSpec {
            name: ProcessName::new("initial")?,
            command,
            terminal: TerminalMode::Detached,
        };
        let transport = runner::spawn(&spec, ChildIo::BusSocket)?;
        self.initial = Some(self.attach_command_transport(transport, spec.name));
        Ok(())
    }

    pub fn attach_command_transport(
        &mut self,
        transport: Transport,
        name: ProcessName,
    ) -> ConnectionId {
        self.attach(transport, name, Role::Command(BusRead::default()))
    }

    fn attach(&mut self, transport: Transport, name: ProcessName, role: Role) -> ConnectionId {
        let id = ConnectionId::next();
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
        if matches!(role, Role::Command(_)) {
            tokio::spawn(run_framed_reader(
                id,
                transport.reader,
                self.inbound_tx.clone(),
            ));
        } else {
            tokio::spawn(run_reader(id, transport.reader, self.inbound_tx.clone()));
        }
        let wait = if let Some(watcher) = transport.exit {
            tokio::spawn(run_exit_watcher(id, watcher, self.exits_tx.clone()));
            Wait::Running
        } else {
            Wait::NoChild
        };
        self.peers.insert(
            id,
            Peer {
                name,
                role,
                input,
                input_closed: false,
                reader_closed: false,
                wait,
                writer,
                writer_failure,
            },
        );
        id
    }

    /// Run until an explicit exit command, or until the initial command exits
    /// without one; the caller drops the runtime to close the pipes. Direct
    /// children are not killed in place of EOF.
    pub async fn run(mut self) -> Result<i32, BrokerError> {
        loop {
            self.pump()?;
            tokio::select! {
                Some((id, message)) = self.inbound.recv() => {
                    if let Some(code) = self.handle_inbound(id, message).await? {
                        return Ok(self.close(code));
                    }
                }
                Some((id, outcome)) = self.exits.recv() => {
                    if let Some(peer) = self.peers.get_mut(&id) { peer.wait = Wait::Exited(outcome); }
                    if let Some(code) = self.finish_exit(id) {
                        return Ok(self.close(code));
                    }
                }
                Some(id) = self.writer_errors.recv() => {
                    // Fold stdout already accepted by the reader before the
                    // writer fault reaches the observer.
                    for _ in 0..self.inbound.len() {
                        if let Ok((id, message)) = self.inbound.try_recv() {
                            if let Some(code) = self.handle_inbound(id, message).await? {
                                return Ok(self.close(code));
                            }
                        }
                    }
                    self.writer_failed(id);
                }
                Some(id) = self.writes.next(), if !self.writes.is_empty() => {
                    if let Some(bus) = self.peers.get_mut(&id).and_then(|p| p.role.bus()) {
                        bus.writing = false;
                    }
                }
            }
        }
    }

    fn close(&self, code: i32) -> i32 {
        for peer in self.peers.values() {
            peer.writer.abort();
        }
        code
    }

    async fn handle_inbound(
        &mut self,
        id: ConnectionId,
        message: ConnectionInbound,
    ) -> Result<Option<i32>, BrokerError> {
        let Some(peer) = self.peers.get(&id) else {
            return Ok(None);
        };
        match message {
            ConnectionInbound::Line(line) if matches!(peer.role, Role::Command(_)) => {
                match serde_json::from_str::<BusCommand>(&line) {
                    Ok(BusCommand::Exit { code }) => return Ok(Some(code)),
                    Ok(command) => {
                        let frame = self.command(id, command);
                        if let Some(peer) = self.peers.get(&id) {
                            let _ = peer.input.send(ConnectionOutbound::Send(encode(&frame)?));
                        }
                    }
                    Err(error) => tracing::warn!(peer = %peer.name, %error, "invalid bus command"),
                }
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
                peer.reader_closed = true;
                let has_wait = !matches!(peer.wait, Wait::NoChild);
                // A process that closed its stdout may still read its stdin;
                // only its exit or the client's close_input ends that.
                if !has_wait {
                    peer.input_closed = true;
                    // Stop a pending write, but collect any fault published
                    // before it stopped. The preceding output already arrived.
                    if !peer.writer.is_finished() {
                        peer.writer.abort();
                        let _ = (&mut peer.writer).await;
                    }
                }
                if !self.writer_failed(id) {
                    let kind = match reason {
                        ReaderEnd::Eof => None,
                        ReaderEnd::IoError => Some("read_io"),
                        ReaderEnd::InvalidUtf8 => Some("invalid_utf8"),
                    };
                    if let Some(kind) = kind {
                        self.transport_error(id, "read", kind);
                    }
                }
                if has_wait {
                    if let Some(code) = self.finish_exit(id) {
                        return Ok(Some(code));
                    }
                } else {
                    self.peers.remove(&id);
                }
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
        if !peer.reader_closed {
            return None;
        }
        let Wait::Exited(outcome) = &peer.wait else {
            return None;
        };
        let outcome = outcome.clone();
        if outcome != ExitOutcome::CleanExit {
            tracing::warn!(peer = %peer.name, ?outcome, "process exited abnormally");
        }
        peer.writer.abort();
        self.writer_failed(id);
        let peer = self.peers.get(&id)?;
        let code = (self.initial == Some(id)).then(|| exit_code(&outcome));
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
        if let Role::Process { observer } = self.peers[&id].role {
            if let Some(bus) = self.peers.get_mut(&observer).and_then(|p| p.role.bus()) {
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
                    )) = bus.observations.back_mut()
                    {
                        if *tail == through && previous == peer {
                            queued.extend(lines.iter().cloned());
                            return;
                        }
                    }
                }
                bus.observations.push_back((through, observation));
            }
        }
    }

    fn pump(&mut self) -> Result<(), BrokerError> {
        for (&id, peer) in &mut self.peers {
            let Some(bus) = peer.role.bus() else {
                continue;
            };
            if bus.writing || peer.input_closed {
                continue;
            }
            let observation = bus.observations.front().map(|(through, _)| *through);
            let frame = match bus.next {
                Some(position) if position.get() <= observation.unwrap_or(self.log.len()) => {
                    let row = self.log[position.get() - 1].clone();
                    bus.next = position.get().checked_add(1).and_then(NonZeroUsize::new);
                    BusFrame::Entry { position, row }
                }
                Some(_) => match bus.observations.pop_front() {
                    Some((through, observation)) => BusFrame::Observation {
                        through,
                        observation,
                    },
                    None => continue,
                },
                None => continue,
            };
            let (credit, flushed) = oneshot::channel();
            let line = encode(&frame)?;
            if peer
                .input
                .send(ConnectionOutbound::SendTracked(line, credit))
                .is_ok()
            {
                bus.writing = true;
                self.writes.push(Box::pin(async move {
                    let _ = flushed.await;
                    id
                }));
            }
        }
        Ok(())
    }

    fn command(&mut self, owner: ConnectionId, command: BusCommand) -> BusFrame {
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
                if let Some(bus) = self.peers.get_mut(&owner).and_then(|p| p.role.bus()) {
                    bus.next = Some(position);
                }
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
                    .values()
                    .any(|p| matches!(p.role, Role::Process { .. }) && p.name == peer)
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
                            self.attach(transport, peer, Role::Process { observer: owner });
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
            BusCommand::Peers { request_id } => {
                let mut peers: Vec<_> = self
                    .peers
                    .values()
                    .filter(|p| matches!(p.role, Role::Process { .. }) && !p.input_closed)
                    .map(|p| p.name.clone())
                    .collect();
                peers.sort_by(|l, r| l.as_str().cmp(r.as_str()));
                BusFrame::Peers { request_id, peers }
            }
            BusCommand::Exit { .. } => unreachable!("exit needs no receipt"),
        }
    }

    fn input_peer(&mut self, name: &ProcessName) -> Result<&mut Peer, ProcessError> {
        self.peers
            .values_mut()
            .find(|p| &p.name == name && matches!(p.role, Role::Process { .. }) && !p.input_closed)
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
