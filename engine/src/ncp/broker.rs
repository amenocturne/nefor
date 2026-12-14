//! The in-memory bus and the pipes it serves. Process exit is a notification,
//! not a decision about when the engine should exit.

use std::{
    collections::{HashMap, VecDeque},
    num::NonZeroUsize,
};

use futures::{future::BoxFuture, stream::FuturesUnordered, StreamExt};
use nefor_protocol::{
    bus::{BusCommand, BusFrame, ProcessError, ProcessObservation},
    event_log::LogEntry,
    frame::{normalize_line, ConnectionId, ConnectionInbound, ReaderEnd, WriterEnd},
    PluginName,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

use super::{
    connection::{
        run_exit_watcher, run_framed_reader, run_reader, run_stderr_pump, run_writer_observed,
        ConnectionOutbound,
    },
    runner::{self, ChildIo},
    transport::{ExitOutcome, Transport},
    BrokerError, PluginSpec, TerminalMode,
};

type BusWrite = BoxFuture<'static, ConnectionId>;

#[derive(Default)]
struct BusRead {
    next: Option<NonZeroUsize>,
    writing: bool,
    observations: VecDeque<(usize, ProcessObservation)>,
}

struct Peer {
    name: PluginName,
    observer: Option<ConnectionId>,
    bus: Option<BusRead>,
    input: mpsc::UnboundedSender<ConnectionOutbound>,
    input_closed: bool,
    reader_closed: bool,
    has_wait: bool,
    outcome: Option<ExitOutcome>,
    writer: JoinHandle<()>,
    writer_failure: oneshot::Receiver<WriterEnd>,
}

pub struct Broker {
    log: Vec<LogEntry>,
    peers: HashMap<ConnectionId, Peer>,
    inbound: mpsc::Receiver<(ConnectionId, ConnectionInbound)>,
    inbound_tx: mpsc::Sender<(ConnectionId, ConnectionInbound)>,
    exits: mpsc::Receiver<(ConnectionId, ExitOutcome)>,
    exits_tx: mpsc::Sender<(ConnectionId, ExitOutcome)>,
    writer_errors: mpsc::Receiver<ConnectionId>,
    writer_errors_tx: mpsc::Sender<ConnectionId>,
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
        let (inbound_tx, inbound) = mpsc::channel(256);
        let (exits_tx, exits) = mpsc::channel(256);
        let (writer_errors_tx, writer_errors) = mpsc::channel(256);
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

    #[cfg(unix)]
    pub fn start(&mut self, command: Vec<String>) -> Result<(), BrokerError> {
        let spec = PluginSpec {
            name: PluginName::new("initial").expect("valid name"),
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
        name: PluginName,
    ) -> ConnectionId {
        self.attach(transport, name, true, None)
    }

    fn attach(
        &mut self,
        transport: Transport,
        name: PluginName,
        command: bool,
        observer: Option<ConnectionId>,
    ) -> ConnectionId {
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
        if command {
            tokio::spawn(run_framed_reader(
                id,
                transport.reader,
                self.inbound_tx.clone(),
            ));
        } else {
            tokio::spawn(run_reader(id, transport.reader, self.inbound_tx.clone()));
        }
        if let Some(stderr) = transport.stderr {
            tokio::spawn(run_stderr_pump(name.to_string(), stderr));
        }
        let has_wait = transport.exit.is_some();
        if has_wait {
            tokio::spawn(run_exit_watcher(id, transport.exit, self.exits_tx.clone()));
        }
        self.peers.insert(
            id,
            Peer {
                name,
                observer,
                bus: command.then(BusRead::default),
                input,
                input_closed: false,
                reader_closed: false,
                has_wait,
                outcome: None,
                writer,
                writer_failure,
            },
        );
        id
    }

    /// Run until an explicit exit command, or until the initial command exits
    /// without one; the caller drops the runtime to close the pipes. Direct
    /// children are not killed in place of EOF.
    pub async fn run(mut self) -> i32 {
        loop {
            self.pump();
            tokio::select! {
                Some((id, message)) = self.inbound.recv() => {
                    if let Some(code) = self.handle_inbound(id, message).await {
                        return self.close(code);
                    }
                }
                Some((id, outcome)) = self.exits.recv() => {
                    if let Some(peer) = self.peers.get_mut(&id) { peer.outcome = Some(outcome); }
                    if let Some(code) = self.finish_exit(id) {
                        return self.close(code);
                    }
                }
                Some(id) = self.writer_errors.recv() => {
                    // Fold stdout already accepted by the reader before the
                    // writer fault reaches the observer.
                    for _ in 0..self.inbound.len() {
                        if let Ok((id, message)) = self.inbound.try_recv() {
                            if let Some(code) = self.handle_inbound(id, message).await {
                                return self.close(code);
                            }
                        }
                    }
                    self.writer_failed(id);
                }
                Some(id) = self.writes.next(), if !self.writes.is_empty() => {
                    if let Some(bus) = self.peers.get_mut(&id).and_then(|p| p.bus.as_mut()) {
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
    ) -> Option<i32> {
        let peer = self.peers.get(&id)?;
        match message {
            ConnectionInbound::Line(line) if peer.bus.is_some() => {
                match serde_json::from_str::<BusCommand>(&line) {
                    Ok(BusCommand::Exit { code }) => return Some(code),
                    Ok(command) => {
                        let frame = self.command(id, command);
                        if let Some(peer) = self.peers.get(&id) {
                            send(&peer.input, &frame);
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
                let peer = self.peers.get_mut(&id)?;
                peer.reader_closed = true;
                let has_wait = peer.has_wait;
                // A process that closed its stdout may still read its stdin;
                // only its exit or the config's close_input ends that.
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
                        return Some(code);
                    }
                } else {
                    self.peers.remove(&id);
                }
            }
        }
        None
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
        let outcome = peer.outcome.clone()?;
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
        if let Some(observer) = self.peers.get(&id).and_then(|p| p.observer) {
            if let Some(bus) = self.peers.get_mut(&observer).and_then(|p| p.bus.as_mut()) {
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

    fn pump(&mut self) {
        for (&id, peer) in &mut self.peers {
            let Some(bus) = peer.bus.as_mut() else {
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
            let line = encode(&frame);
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
                if let Some(bus) = self.peers.get_mut(&owner).and_then(|p| p.bus.as_mut()) {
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
                let result = if self.peers.values().any(|p| p.name == peer) {
                    Err(ProcessError::Failed {
                        message: format!("process already exists: {peer}"),
                    })
                } else {
                    let terminal = if foreground {
                        TerminalMode::Foreground
                    } else {
                        TerminalMode::Detached
                    };
                    let spec = PluginSpec {
                        name: peer.clone(),
                        command,
                        terminal,
                    };
                    runner::spawn_plugin(&spec)
                        .map(|transport| {
                            self.attach(transport, peer, false, Some(owner));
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
                    .filter(|p| p.bus.is_none() && !p.input_closed)
                    .map(|p| p.name.clone())
                    .collect();
                peers.sort_by(|l, r| l.as_str().cmp(r.as_str()));
                BusFrame::Peers { request_id, peers }
            }
            BusCommand::Exit { .. } => unreachable!("exit needs no receipt"),
        }
    }

    fn input_peer(&mut self, name: &PluginName) -> Result<&mut Peer, ProcessError> {
        self.peers
            .values_mut()
            .find(|p| &p.name == name && p.bus.is_none() && !p.input_closed)
            .ok_or_else(|| ProcessError::Unavailable { peer: name.clone() })
    }
}

fn encode(frame: &BusFrame) -> String {
    let mut line = serde_json::to_string(frame).expect("bus frame is serializable");
    line.push('\n');
    line
}

fn send(input: &mpsc::UnboundedSender<ConnectionOutbound>, frame: &BusFrame) {
    let _ = input.send(ConnectionOutbound::Send(encode(frame)));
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
        ExitOutcome::SpawnFailure { reason } => {
            serde_json::json!({ "kind": "spawn_failure", "reason": reason })
        }
        ExitOutcome::Unknown { reason } => {
            serde_json::json!({ "kind": "unknown", "reason": reason })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use tokio::{
        io::{self, AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
        time::{timeout, Duration},
    };

    struct Client(Lines<BufReader<io::DuplexStream>>, io::DuplexStream);

    impl Client {
        fn attach(broker: &mut Broker, name: &str) -> Self {
            let (tx, r) = io::duplex(128);
            let (w, rx) = io::duplex(128);
            broker.attach_command_transport(
                Transport {
                    reader: Box::pin(r),
                    writer: Box::pin(w),
                    stderr: None,
                    exit: None,
                },
                PluginName::new(name).unwrap(),
            );
            Self(BufReader::new(rx).lines(), tx)
        }

        async fn send(&mut self, value: Value) {
            self.1
                .write_all(format!("{value}\n").as_bytes())
                .await
                .unwrap();
        }

        async fn frame(&mut self) -> Value {
            let line = self.0.next_line().await.unwrap().expect("bus frame");
            serde_json::from_str(&line).unwrap()
        }
    }

    #[tokio::test]
    async fn two_command_peers_read_the_same_order_across_catch_up_and_live() {
        timeout(Duration::from_secs(2), async {
            let mut broker = Broker::new();
            let mut left = Client::attach(&mut broker, "left");
            let mut right = Client::attach(&mut broker, "right");
            let running = tokio::spawn(broker.run());
            left.send(json!({"op":"read_from","request_id":1,"position":1}))
                .await;
            assert_eq!(
                left.frame().await,
                json!({"op":"reading","request_id":1,"through":0})
            );
            let batch = |payloads: [&str; 2]| {
                payloads.map(|payload| json!({"ts":"t","origin":"step","payload":payload}))
            };
            left.send(json!({"op":"publish","request_id":2,"batch":batch(["a","b"])}))
                .await;
            assert_eq!(
                left.frame().await,
                json!({"op":"published","request_id":2,"through":2})
            );
            let first = left.frame().await;
            let second = left.frame().await;
            assert_eq!(
                first,
                json!({"op":"entry","position":1,"row":batch(["a","b"])[0]})
            );
            assert_eq!(
                second,
                json!({"op":"entry","position":2,"row":batch(["a","b"])[1]})
            );
            right
                .send(json!({"op":"read_from","request_id":1,"position":2}))
                .await;
            assert_eq!(
                right.frame().await,
                json!({"op":"reading","request_id":1,"through":2})
            );
            assert_eq!(right.frame().await, second);
            right
                .send(json!({"op":"read_from","request_id":2,"position":1}))
                .await;
            assert_eq!(
                right.frame().await,
                json!({"op":"reading","request_id":2,"through":2})
            );
            assert_eq!(right.frame().await, first);
            assert_eq!(right.frame().await, second);
            right
                .send(json!({"op":"publish","request_id":3,"batch":[]}))
                .await;
            assert_eq!(
                right.frame().await,
                json!({"op":"published","request_id":3,"through":2})
            );
            right
                .send(json!({"op":"publish","request_id":4,"batch":batch(["c","d"])}))
                .await;
            assert_eq!(
                right.frame().await,
                json!({"op":"published","request_id":4,"through":4})
            );
            for (position, row) in (3..=4).zip(batch(["c", "d"])) {
                let expected = json!({"op":"entry","position":position,"row":row});
                assert_eq!(left.frame().await, expected);
                assert_eq!(right.frame().await, expected);
            }
            left.send(json!({"op":"exit","code":7})).await;
            assert_eq!(running.await.unwrap(), 7);
            assert!(
                left.0.next_line().await.unwrap().is_none(),
                "exit has no receipt"
            );
        })
        .await
        .unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn process_lines_round_trip_beyond_sixteen_mib() {
        let mut broker = Broker::new();
        let peer = PluginName::new("echo").unwrap();
        let (reader, writer) = io::duplex(64 * 1024);
        let id = broker.attach(
            Transport {
                reader: Box::pin(reader),
                writer: Box::pin(writer),
                stderr: None,
                exit: None,
            },
            peer.clone(),
            false,
            None,
        );
        let large = "x".repeat(16 * 1024 * 1024 + 1);
        let result = broker.command(
            ConnectionId::next(),
            BusCommand::Deliver {
                request_id: std::num::NonZeroU64::MIN,
                peer,
                lines: vec![large.clone(), "next".into()],
            },
        );
        assert!(matches!(
            result,
            BusFrame::ProcessResult { error: None, .. }
        ));
        for expected in [large.as_str(), "next"] {
            let (source, message) = timeout(Duration::from_secs(2), broker.inbound.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(source, id);
            assert!(matches!(message, ConnectionInbound::Line(line) if line == expected));
        }
    }

    #[tokio::test]
    async fn close_input_keeps_final_output_before_real_exit() {
        timeout(Duration::from_secs(2), async {
            let mut broker = Broker::new();
            let mut client = Client::attach(&mut broker, "owner");
            let running = tokio::spawn(broker.run());
            client.send(json!({"op":"read_from","request_id":1,"position":1})).await;
            assert_eq!(client.frame().await["op"], "reading");
            client.send(json!({"op":"spawn","request_id":2,"peer":"witness","command":["sh","-c","while IFS= read -r line; do printf '%s\\n' \"$line\"; done; printf 'eof\\n'; exit 9"],"foreground":false})).await;
            assert_eq!(client.frame().await, json!({"op":"process_result","request_id":2,"error":null}));
            client.send(json!({"op":"deliver","request_id":3,"peer":"witness","lines":["a","b"]})).await;
            assert_eq!(client.frame().await, json!({"op":"process_result","request_id":3,"error":null}));
            client.send(json!({"op":"close_input","request_id":4,"peer":"witness"})).await;
            let mut lines = Vec::new();
            let mut admitted = false;
            loop {
                let frame = client.frame().await;
                if frame["op"] == "process_result" {
                    assert_eq!(frame, json!({"op":"process_result","request_id":4,"error":null}));
                    admitted = true;
                    continue;
                }
                assert_eq!(frame["through"], 0, "process facts are not bus rows");
                let obs = &frame["observation"];
                match obs["kind"].as_str().unwrap() {
                    "stdout" => lines.extend(obs["lines"].as_array().unwrap().iter().cloned()),
                    "exit" => { assert_eq!(obs["outcome"], json!({"kind":"exit_code","code":9})); break; }
                    _ => panic!("unexpected observation: {obs}"),
                }
            }
            assert!(admitted);
            assert_eq!(lines, ["a", "b", "eof"]);
            assert!(!running.is_finished(), "a process exit must not end the engine");
            client.send(json!({"op":"exit","code":0})).await;
            assert_eq!(running.await.unwrap(), 0);
        }).await.unwrap();
    }
}
