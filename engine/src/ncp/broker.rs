//! Broker — central state + event loop.
//!
//! Owns peer transports, process accounting, and the canonical in-memory log.
//! Ordinary ingress stays raw until composition publishes it. In-process and
//! detached publication share the same append point; directed delivery only
//! enqueues a frame. Session persistence and policy are composition concerns.

use std::collections::{HashMap, VecDeque};
use std::num::{NonZeroU64, NonZeroUsize};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use nefor_protocol::prepared_write_drain as write_drain;
use nefor_protocol::private_executor::{Persistence, Settlement};
use nefor_protocol::{Body, Envelope, PluginName, PluginOutgoing, Timestamp};
use serde_json::{json, Map, Value};
use tokio::sync::{mpsc, oneshot};

#[cfg(all(unix, feature = "private-broker"))]
use super::classifier;
use super::connection::run_framed_reader;
use super::executor_append::{
    AppendOperation, RawAppend, EXECUTOR_APPEND, EXECUTOR_APPEND_OUTCOME,
};
use super::executor_boot::{
    self, LogTailReceipt, LogTailRequest, RegisterOutcome, RegisterReceipt, RegisterRequest,
    SeedOutcome, SeedReceipt, SeedRequest, BOOT_ACCEPTED, BOOT_READY, REGISTER_OUTCOME,
    REGISTER_PEER, SEED_LOG, SEED_OUTCOME,
};
use super::executor_delivery::prepared::{
    self, AssessmentId, PrepareWrite, PreparedExecute, PreparedScope, PreparedTerminal,
};
use super::executor_delivery::{
    peer_event_body, ActionDrainFrame, ActionSettlement, DeliveryAdmission, DeliveryRequest,
    DeliveryResponse, DirectedDelivery, DrainSubject, SettlementId, SettlementScope, ACTION_DRAIN,
    ACTION_SETTLE, DELIVER, DELIVERY_OUTCOME,
};
use super::executor_membership::{PluginsRequest, PluginsResponse, PLUGINS, PLUGINS_OUTCOME};
use super::executor_replay::{LogFrame, PeerInput, EXECUTOR_LOG, PEER_INPUT};
use super::executor_shutdown::{self, ShutdownAdmission, ShutdownResponse};
use crate::event_log::{LogEntry, Origin};
use crate::ncp::connection::{
    admit_frame, run_exit_watcher, run_reader, run_stderr_pump, run_writer_observed,
    AdmissionError, ConnectionId, ConnectionInbound, ConnectionOutbound, ReaderEnd, WriterEnd,
    DEFAULT_QUEUE_CAPACITY,
};
use crate::ncp::runner::{self, ExecutorIo};
use crate::ncp::transport::{ExitOutcome, Transport};
use crate::ncp::{spawn_plugin, BrokerError, PluginKind, PluginSpec, TerminalMode};

/// State the broker and the [`BrokerOps`] share: the engine's single source
/// of truth for the bus-wide event log and the outbound-writer handle for
/// every connected plugin.
pub struct BrokerShared {
    /// In-memory log of every message the engine has seen this run, inbound
    /// (`Origin::Plugin`) and outbound (`Origin::Step`), in routing order.
    /// Passed to the Lua dispatch hook as `current_log`.
    pub event_log: Vec<LogEntry>,
    replay_declared: bool,
    /// Unbounded sender onto each connected plugin's writer queue, keyed by
    /// plugin name. Populated by [`Broker::attach_transport`] and cleared
    /// when the connection tears down.
    conns: HashMap<PluginName, ConnectedWriter>,
    /// `nefor.engine.shutdown` sink. Set by the broker once it knows its
    /// shutdown handle + exit-code slot. None before the broker starts (in
    /// which case the binding still records a value for the next caller).
    pub shutdown_request: Option<ShutdownRequestSink>,
}

struct ConnectedWriter {
    connection: ConnectionId,
    sender: mpsc::UnboundedSender<ConnectionOutbound>,
}

impl BrokerShared {
    fn remove_writer(
        &mut self,
        peer: &PluginName,
        connection: ConnectionId,
    ) -> Option<ConnectedWriter> {
        if self.conns.get(peer)?.connection != connection {
            return None;
        }
        self.conns.remove(peer)
    }
}

/// Routing sink for `nefor.engine.shutdown`. Holds a clone of the shutdown
/// handle and a shared exit-code slot. The broker installs one of these
/// on its `BrokerShared` before entering the run loop; the binding fires
/// it whenever Lua calls `nefor.engine.shutdown { code, reason, grace_ms }`.
#[derive(Clone)]
pub struct ShutdownRequestSink {
    pub shutdown: ShutdownHandle,
    pub code: Arc<std::sync::atomic::AtomicI32>,
    pub fired: Arc<std::sync::atomic::AtomicBool>,
}

impl ShutdownRequestSink {
    /// Idempotent: first call wins, subsequent calls log + ignore so a
    /// faulty cli that calls exit twice with different codes doesn't
    /// produce surprising behaviour.
    ///
    /// Uses `try_send` directly on the shutdown channel rather than
    /// `tokio::spawn(shutdown.shutdown(...).await)`. The async-spawn
    /// path required a tokio runtime context (failing in unit tests
    /// outside `#[tokio::main]`) and risked the spawned future never
    /// running if the runtime was already winding down. The shutdown
    /// channel has capacity 4 with a single sender, so `try_send`
    /// always succeeds for the first call (the only one that matters
    /// — subsequent calls are gated by the `fired` latch above).
    pub fn request(&self, request: ShutdownRequest) {
        use std::sync::atomic::Ordering;
        if self
            .fired
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            self.code.store(request.code, Ordering::SeqCst);
            if let Err(error) = self
                .shutdown
                .0
                .try_send(ShutdownSignal::Local(request.clone()))
            {
                tracing::warn!(?request, %error, "engine shutdown channel rejected request");
            }
        } else {
            tracing::warn!(
                ?request,
                "engine shutdown requested more than once; first request wins"
            );
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShutdownRequest {
    pub code: i32,
    pub reason: String,
    pub grace_ms: u64,
}

#[derive(Debug)]
enum ShutdownSignal {
    Local(ShutdownRequest),
    Executor {
        connection: ConnectionId,
        request_id: NonZeroU64,
        request: ShutdownRequest,
        finalize_session: bool,
    },
}

impl BrokerShared {
    /// Build the shared state. The broker owns no on-disk persistence;
    /// any session-log / replay concerns live in Lua.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self {
            event_log: Vec::new(),
            replay_declared: false,
            conns: HashMap::new(),
            shutdown_request: None,
        }
    }
}

impl Default for BrokerShared {
    fn default() -> Self {
        Self::new()
    }
}

/// Publication and directed delivery against the broker's shared state.
pub struct BrokerOps {
    shared: Arc<Mutex<BrokerShared>>,
}

impl BrokerOps {
    /// Wrap a shared-state handle as an engine-ops sink.
    pub fn new(shared: Arc<Mutex<BrokerShared>>) -> Self {
        Self { shared }
    }
}

fn register_boot_peer(
    registry: &mut super::PluginRegistry,
    executor_name: &PluginName,
    request: RegisterRequest,
    allow_foreground: bool,
) -> Result<(), String> {
    let name = PluginName::new(request.name).map_err(|error| error.to_string())?;
    if &name == executor_name {
        return Err("plugin name is the owned executor identity".into());
    }
    if request.command.iter().any(String::is_empty) {
        return Err("nefor.plugins.spawn: 'command' entries must be non-empty strings".into());
    }
    let terminal = if request.foreground {
        if !allow_foreground {
            return Err("config boot accepts only detached command peers on this transport".into());
        }
        TerminalMode::Foreground
    } else {
        TerminalMode::Detached
    };
    registry
        .register(PluginSpec {
            name,
            terminal,
            kind: PluginKind::Command(request.command),
        })
        .map_err(|error| {
            let reason = error.to_string();
            // A rejected name can be nearly as large as the framed request.
            if reason.len() <= 1024 {
                reason
            } else {
                "plugin registration refused".into()
            }
        })
}

fn seed_empty_log(log: &mut Vec<LogEntry>, entries: Vec<LogEntry>) -> bool {
    if !log.is_empty() {
        return false;
    }
    *log = entries;
    true
}

impl BrokerOps {
    pub(super) fn try_seed_log(&self, entries: Vec<LogEntry>) -> bool {
        let mut guard = lock_shared(&self.shared);
        !guard.replay_declared && seed_empty_log(&mut guard.event_log, entries)
    }

    pub(super) fn bus_log_len(&self) -> usize {
        lock_shared(&self.shared).event_log.len()
    }

    pub(super) fn request_shutdown(&self, code: i32, reason: String, grace_ms: u64) {
        let sink = {
            let guard = match self.shared.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.shutdown_request.clone()
        };
        match sink {
            Some(s) => s.request(ShutdownRequest {
                code,
                reason,
                grace_ms,
            }),
            None => {
                tracing::warn!(code, %reason, grace_ms, "engine shutdown called before broker installed a sink; ignoring");
            }
        }
    }

    pub(super) fn plugins(&self) -> Vec<PluginName> {
        // Snapshot the connected set under the lock, then drop it. Callers
        // (Lua `nefor.engine.plugins()`) iterate the snapshot without holding
        // the lock — a plugin joining or leaving mid-iteration is fine since
        // any subsequent `send` re-checks the live map.
        let guard = match self.shared.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.conns.keys().cloned().collect()
    }

    pub(super) fn append(
        &self,
        target: Option<PluginName>,
        payload: String,
    ) -> Result<usize, AdmissionError> {
        append_step(&self.shared, target, payload, &Timestamp::now())
    }

    pub(super) fn deliver(
        &self,
        target: PluginName,
        payload: String,
    ) -> Result<(), AdmissionError> {
        let payload = admit_frame(payload)?;
        // Per-peer delivery — write the line to one peer's stdin without
        // appending a LogEntry. The original emission already produced its
        // canonical Plugin/Step entry at ingress; delivery is a routing
        // action, not a bus event. See the engine binding's module
        // docstring for the broader rationale.
        let guard = match self.shared.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let conn = match guard.conns.get(&target) {
            Some(c) => c,
            None => {
                // Surface upward as a typed error so the Lua caller can
                // log + drop without crashing dispatch. Symmetric with
                // `send`'s warn-and-drop on the Targeted branch, except
                // here the caller asked for a guarantee — they enumerated
                // `nefor.engine.plugins()` to pick this peer — so the
                // explicit error gives them the chance to react to a
                // TOCTOU disconnect.
                return Err(AdmissionError::Unavailable(target.to_string()));
            }
        };
        let line = with_trailing_newline(payload);
        conn.sender
            .send(ConnectionOutbound::Send(line))
            .map_err(|_| AdmissionError::WriterClosed(target.to_string()))
    }

    pub(super) fn deliver_batch(
        &self,
        target: PluginName,
        payloads: Vec<String>,
    ) -> Result<(), AdmissionError> {
        let payloads = payloads
            .into_iter()
            .map(admit_frame)
            .collect::<Result<Vec<_>, _>>()?;
        let guard = match self.shared.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let conn = guard
            .conns
            .get(&target)
            .ok_or_else(|| AdmissionError::Unavailable(target.to_string()))?;
        let lines = payloads.into_iter().map(with_trailing_newline).collect();
        conn.sender
            .send(ConnectionOutbound::SendLosslessBatch(lines))
            .map_err(|_| AdmissionError::WriterClosed(target.to_string()))
    }
}

// The in-process send and owned executor append have the same commit point.
fn append_step(
    shared: &Mutex<BrokerShared>,
    target: Option<PluginName>,
    payload: String,
    ts: &Timestamp,
) -> Result<usize, AdmissionError> {
    let payload = admit_frame(payload)?;
    let mut guard = lock_shared(shared);
    guard.event_log.push(LogEntry {
        historical: false,
        ts: ts.to_iso8601(),
        origin: Origin::Step,
        target,
        payload,
    });
    Ok(guard.event_log.len())
}

fn with_trailing_newline(mut s: String) -> String {
    if !s.ends_with('\n') {
        s.push('\n');
    }
    s
}

/// Per-connection bookkeeping the broker keeps outside the shared state
/// (the shared `conns` map is the routing index; this tracks lifecycle).
struct ConnectionRecord {
    name: PluginName,
    closing: bool,
    transport_failure: Option<Instant>,
    close_deadline: Option<Instant>,
    has_watcher: bool,
    pending_exit: Option<ExitOutcome>,
    reader: tokio::task::JoinHandle<()>,
    writer: tokio::task::JoinHandle<()>,
    writer_failure: oneshot::Receiver<WriterEnd>,
    stderr: Option<tokio::task::JoinHandle<()>>,
    terminate: Option<tokio::sync::oneshot::Sender<()>>,
}

/// Read access to the broker's canonical history. Never hold the lock while
/// dispatching: an embedded handler can append to the same log.
#[derive(Clone, Copy)]
pub(super) struct DispatchLog<'a>(&'a Mutex<BrokerShared>);

impl DispatchLog<'_> {
    pub(super) fn len(self) -> usize {
        lock_shared(self.0).event_log.len()
    }

    pub(super) fn read(
        self,
        range: impl std::slice::SliceIndex<[LogEntry], Output = [LogEntry]>,
    ) -> Vec<LogEntry> {
        lock_shared(self.0).event_log[range].to_vec()
    }
}

/// Work the shared broker may drive in-process. Detached routing uses no hooks.
/// Implementations must not block waiting for external work during a turn.
pub(super) trait EmbeddedDispatch: Send + Sync {
    fn peer_batch(&self, name: &PluginName, lines: &[String]);
    fn dispatch_pending(&self, log: DispatchLog<'_>) -> bool;
    fn drain_dispatch(&mut self, log: DispatchLog<'_>);
    // Pending must not consume work; Ready means one bounded callback turn ran.
    fn poll_callback_turn(&mut self, cx: &mut Context<'_>) -> Poll<()>;
    fn has_deferred_work(&self) -> bool;
    fn run_deferred_work(&self);
    fn has_runtime_processes(&self) -> bool;
    fn notify_shutdown(&self);
    fn terminate_runtime_processes(&self);
    // Used only by the embedded CLI entry point, before the loop starts.
    fn cli_shutdown_request(&self, name: &str, args: &[String]) -> Option<ShutdownRequest>;
}

/// The broker's single event loop.
pub struct Broker {
    shared: Arc<Mutex<BrokerShared>>,
    pub(super) embedded: Option<Box<dyn EmbeddedDispatch>>,
    conns_by_id: HashMap<ConnectionId, ConnectionRecord>,
    executor: Option<OwnedExecutor>,
    #[cfg(all(unix, feature = "private-broker"))]
    classifier: Option<classifier::Service>,
    // Once loss is observed, only this fixed FIFO prefix may reach dispatch.
    accepted_ingress_remaining: Option<usize>,
    /// Shared channel all per-connection readers drop messages onto.
    inbound_tx: mpsc::Sender<(ConnectionId, ConnectionInbound)>,
    inbound_rx: mpsc::Receiver<(ConnectionId, ConnectionInbound)>,
    /// Shared channel all per-connection exit watchers drop outcomes onto.
    exit_tx: mpsc::Sender<(ConnectionId, ExitOutcome)>,
    exit_rx: mpsc::Receiver<(ConnectionId, ExitOutcome)>,
    writer_tx: mpsc::Sender<ConnectionId>,
    writer_rx: mpsc::Receiver<ConnectionId>,
    /// Triggered only after Lua composition has completed its shutdown policy.
    shutdown_rx: mpsc::Receiver<ShutdownSignal>,
    shutdown_tx: mpsc::Sender<ShutdownSignal>,
    /// External interrupt observations are facts, not teardown authority. The
    /// broker reports them to Lua while every surviving plugin remains live.
    interrupt_rx: mpsc::Receiver<()>,
    interrupt_tx: mpsc::Sender<()>,
    /// Engine-originated process lifecycle facts
    /// queued by callers outside the inbound path. Drained into the event
    /// log + dispatch pipeline before the main `select!` on each tick so
    /// they route alongside real plugin lines. See
    /// [`Broker::queue_engine_envelope`].
    pending_engine_envelopes: Vec<LogEntry>,
    /// Exit-code slot updated by `nefor.engine.shutdown { code, reason, grace_ms }` via
    /// [`ShutdownRequestSink`]. Shared through [`Broker::requested_exit_code_handle`]
    /// so the dispatch path can propagate the code after `run()` returns.
    exit_code_slot: Arc<std::sync::atomic::AtomicI32>,
    /// Latch: true once `nefor.engine.shutdown` fired at least once.
    exit_fired: Arc<std::sync::atomic::AtomicBool>,
    /// Plugins that exited abnormally (crash / unobservable exit), in exit
    /// order. Shared out via [`Broker::abnormal_exits_handle`] so the CLI
    /// can print a terminal-visible summary after `run()` consumes the
    /// broker — ERROR log lines emitted during the run may be erased by a
    /// TUI plugin's alternate-screen teardown.
    abnormal_exits: Arc<std::sync::Mutex<Vec<(String, &'static str)>>>,
}

fn raw_append_outcome(shared: &Mutex<BrokerShared>, raw: RawAppend, ts: &Timestamp) -> Value {
    match raw.target.map(PluginName::new).transpose() {
        Ok(target) => match append_step(shared, target, raw.payload, ts) {
            Ok(position) => json!({"kind": "appended", "position": position}),
            Err(error) => json!({"kind": "raw_rejected", "error": error}),
        },
        Err(_) => json!({"kind": "rejected", "reason": "invalid_request"}),
    }
}

fn append_receipt(id: NonZeroU64, ts: Timestamp, outcome: Value) -> String {
    Envelope::event(
        PluginName::engine(),
        ts,
        serde_json::Map::from_iter([
            ("kind".into(), EXECUTOR_APPEND_OUTCOME.into()),
            ("request_id".into(), id.get().into()),
            ("outcome".into(), outcome),
        ]),
    )
    .to_line()
}

fn decode_action_settlement(line: &str) -> Option<(NonZeroU64, ActionSettlement)> {
    let Body::Event(mut body) = PluginOutgoing::parse_line(line).ok()?.body else {
        return None;
    };
    if body.len() != 3 || body.remove("kind")?.as_str()? != ACTION_SETTLE {
        return None;
    }
    Some((
        serde_json::from_value(body.remove("request_id")?).ok()?,
        serde_json::from_value(body.remove("settlement")?).ok()?,
    ))
}

fn decode_executor_append(line: &str) -> Option<(NonZeroU64, AppendOperation)> {
    let Body::Event(mut request) = PluginOutgoing::parse_line(line).ok()?.body else {
        return None;
    };
    if request.len() != 3 || request.get("kind")?.as_str()? != EXECUTOR_APPEND {
        return None;
    }
    let id = NonZeroU64::new(request.get("request_id")?.as_u64()?)?;
    if let Some(raw) = request.remove("raw") {
        return Some((id, AppendOperation::Raw(serde_json::from_value(raw).ok()?)));
    }
    let Value::Object(event) = request.remove("event")? else {
        return None;
    };
    match event.get("kind").and_then(Value::as_str) {
        Some(
            EXECUTOR_APPEND
            | EXECUTOR_APPEND_OUTCOME
            | EXECUTOR_LOG
            | ACTION_SETTLE
            | BOOT_READY
            | BOOT_ACCEPTED
            | SEED_LOG
            | SEED_OUTCOME
            | REGISTER_PEER
            | REGISTER_OUTCOME
            | executor_boot::LOG_TAIL
            | executor_boot::LOG_TAIL_RECEIPT
            | executor_boot::LOG_TAIL_OUTCOME
            | executor_boot::LOCAL_SPAWN
            | executor_boot::LOCAL_SPAWN_ACK,
        ) => None,
        _ => Some((id, AppendOperation::Event(event))),
    }
}

#[derive(Default)]
enum VoluntaryShutdown {
    #[default]
    Unrequested,
    Awaiting {
        request_id: NonZeroU64,
        through: usize,
        deadline: Instant,
        actions: ActionDrain,
        finalize_session: bool,
    },
    Finished(Persistence),
}

impl VoluntaryShutdown {
    fn persistence(&self) -> Persistence {
        match self {
            Self::Unrequested
            | Self::Awaiting {
                finalize_session: false,
                ..
            } => Persistence::NotRequested,
            Self::Awaiting {
                finalize_session: true,
                ..
            } => Persistence::RequestedUnconfirmed,
            Self::Finished(persistence) => *persistence,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ActionDrain {
    None,
    Waiting { receipt_through: usize },
    AwaitingReceiptConsumption(NonZeroU64),
    EndSent,
    FinalizeOffered { after: usize },
    FinalizeUnconfirmed,
    AwaitingSessionSync(executor_shutdown::SessionEndSynced),
}

struct OwnedExecutor {
    local_spawn_unproven: bool,
    shutdown: VoluntaryShutdown,

    connection: ConnectionId,
    outcome: Option<ExitOutcome>,
    // Strictly rising positive IDs on this connection only. No receipt cache
    // and no re-execution for a repeated ID, including after a lost reply.
    last_append_id: Option<NonZeroU64>,
    config_runtime: Option<ConfigRuntime>,
    writer: mpsc::UnboundedSender<ConnectionOutbound>,
    replay: Option<ExecutorReplay>,
}

#[derive(Default)]
struct ConfigRuntime {
    last_id: Option<NonZeroU64>,
    actions: ActionRegistrations,
    prepared_writes: PreparedWrites,
    settlement_incomplete: bool,
    settlement_unresolved_on_stop: bool,
}

impl ConfigRuntime {
    fn has_unresolved_settlement(&self, shutdown: &VoluntaryShutdown) -> bool {
        self.settlement_unresolved_on_stop
            || self.drain_incomplete()
            // Every accepted registration still waiting is unsettled work.
            || !self.actions.pending.is_empty()
            || !self.actions.ready.is_empty()
            || self.actions.offered.is_some()
            || !self.prepared_writes.pending.is_empty()
            || !self.prepared_writes.offered.is_empty()
            || !self.prepared_writes.authored.is_empty()
            || self.prepared_writes.recording.is_some()
            || matches!(
                shutdown,
                VoluntaryShutdown::Awaiting {
                    actions: ActionDrain::AwaitingReceiptConsumption(_),
                    ..
                }
            )
    }

    fn drain_incomplete(&self) -> bool {
        self.settlement_incomplete || self.actions.incomplete || self.prepared_writes.incomplete
    }
}

#[derive(Default)]
struct PreparedWrites {
    incomplete: bool,
    last_dispatched: Option<NonZeroU64>,
    pending: HashMap<AssessmentId, RegisteredWrite>,
    preparing: HashMap<AssessmentId, WriteRoute>,
    offered: HashMap<String, RegisteredWrite>,
    draining_until: Option<write_drain::Deadline>,
    authored: VecDeque<AuthoredWrite>,
    recording: Option<AuthoredWrite>,
}

struct AuthoredWrite {
    sequence: NonZeroU64,
    session_id: String,
    diagnostic: serde_json::Map<String, Value>,
}

struct RegisteredWrite {
    scope: PreparedScope,
    route: WriteRoute,
    ready: Option<String>,
    live_offered: bool,
}

impl RegisteredWrite {
    fn matches_capability(&self, id: &str) -> bool {
        self.scope
            .invocation
            .get("capability_id")
            .and_then(Value::as_str)
            == Some(id)
    }
}

#[derive(Clone, Copy)]
struct WriteRoute {
    backend: ConnectionId,
    owner: ConnectionId,
}

impl PreparedWrites {
    fn prepare(
        &mut self,
        shared: &Mutex<BrokerShared>,
        target: PluginName,
        prepare: PrepareWrite,
    ) -> DeliveryAdmission {
        if target.as_str() != prepared::BACKEND
            || !prepare.assessment.valid()
            || self.preparing.contains_key(&prepare.assessment)
            || self.pending.contains_key(&prepare.assessment)
            || self.preparing.len() >= DEFAULT_QUEUE_CAPACITY
        {
            return DeliveryAdmission::InvalidRequest;
        }
        let payload = match prepare.assessment.payload(
            &target,
            "prepare",
            [
                ("args".into(), prepare.args.into()),
                ("cwd".into(), prepare.cwd.into()),
            ],
        ) {
            Ok(payload) => payload,
            Err(error) => return DeliveryAdmission::NotAdmitted { error },
        };
        let guard = lock_shared(shared);
        let Some(backend) = guard.conns.get(&target) else {
            return DeliveryAdmission::NotAdmitted {
                error: AdmissionError::Unavailable(target.to_string()),
            };
        };
        let Some(owner) = guard
            .conns
            .iter()
            .find_map(|(name, writer)| (name.as_str() == prepared::OWNER).then_some(writer))
        else {
            return DeliveryAdmission::NotAdmitted {
                error: AdmissionError::Unavailable(prepared::OWNER.into()),
            };
        };
        let route = WriteRoute {
            backend: backend.connection,
            owner: owner.connection,
        };
        self.preparing.insert(prepare.assessment.clone(), route);
        let result = Self::enqueue(&target, backend, payload);
        if !matches!(result, DeliveryAdmission::Delivered) {
            self.preparing.remove(&prepare.assessment);
        }
        result
    }

    fn discard(
        &mut self,
        shared: &Mutex<BrokerShared>,
        target: PluginName,
        assessment: AssessmentId,
    ) -> DeliveryAdmission {
        if target.as_str() != prepared::BACKEND || !assessment.valid() {
            return DeliveryAdmission::InvalidRequest;
        }
        let Some(route) = self.preparing.remove(&assessment) else {
            return DeliveryAdmission::Delivered;
        };
        let guard = lock_shared(shared);
        let Some(backend) = guard
            .conns
            .get(&target)
            .filter(|writer| writer.connection == route.backend)
        else {
            return DeliveryAdmission::Delivered;
        };
        match assessment.payload(&target, "discard", []) {
            Ok(payload) => Self::enqueue(&target, backend, payload),
            Err(error) => DeliveryAdmission::NotAdmitted { error },
        }
    }

    fn enqueue(
        target: &PluginName,
        writer: &ConnectedWriter,
        payload: String,
    ) -> DeliveryAdmission {
        match writer
            .sender
            .send(ConnectionOutbound::Send(with_trailing_newline(payload)))
        {
            Ok(()) => DeliveryAdmission::Delivered,
            Err(_) => DeliveryAdmission::NotAdmitted {
                error: AdmissionError::WriterClosed(target.to_string()),
            },
        }
    }

    fn deliver(
        &mut self,
        shared: &Mutex<BrokerShared>,
        target: PluginName,
        execute: PreparedExecute,
    ) -> DeliveryAdmission {
        let subscribed = execute.subscribed;
        let (scope, payload) = match execute.into_native(&target) {
            Ok(Some(native)) => native,
            Ok(None) => return DeliveryAdmission::InvalidRequest,
            Err(error) => return DeliveryAdmission::NotAdmitted { error },
        };
        if Some(scope.sequence) <= self.last_dispatched
            || self.pending.contains_key(&scope.assessment)
            || self.pending.len() >= DEFAULT_QUEUE_CAPACITY
        {
            return DeliveryAdmission::InvalidRequest;
        }
        self.last_dispatched = Some(scope.sequence);
        let Some(route) = self.preparing.get(&scope.assessment).copied() else {
            return DeliveryAdmission::InvalidRequest;
        };
        let guard = lock_shared(shared);
        let Some(backend) = guard
            .conns
            .get(&target)
            .filter(|writer| writer.connection == route.backend)
        else {
            return DeliveryAdmission::NotAdmitted {
                error: AdmissionError::Unavailable(target.to_string()),
            };
        };
        if !guard.conns.iter().any(|(name, writer)| {
            name.as_str() == prepared::OWNER && writer.connection == route.owner
        }) {
            return DeliveryAdmission::NotAdmitted {
                error: AdmissionError::Unavailable(prepared::OWNER.into()),
            };
        }
        let assessment = scope.assessment.clone();
        self.preparing.remove(&assessment);
        if subscribed {
            // Install the scope before publication, against these exact routes.
            self.pending.insert(
                assessment.clone(),
                RegisteredWrite {
                    scope,
                    route,
                    ready: None,
                    live_offered: false,
                },
            );
        }
        let result = Self::enqueue(&target, backend, payload);
        if !matches!(result, DeliveryAdmission::Delivered) {
            self.pending.remove(&assessment);
        }
        result
    }

    fn take_terminal(
        &mut self,
        peer: ConnectionId,
        line: &str,
    ) -> Option<(RegisteredWrite, PreparedTerminal)> {
        if !self
            .pending
            .values()
            .any(|entry| entry.route.backend == peer)
        {
            return None;
        }
        let (id, terminal) = prepared::native_terminal(line)?;
        let entry = self.pending.get(&id)?;
        (entry.route.backend == peer && entry.ready.is_none()).then_some(())?;

        Some((self.pending.remove(&id)?, terminal))
    }

    fn observe(&mut self, peer: ConnectionId, line: &str) {
        let Some((mut entry, terminal)) = self.take_terminal(peer, line) else {
            return;
        };
        // Native writes return a short path summary, never file contents.
        match terminal {
            PreparedTerminal::Success(output) if output.len() <= 16 * 1024 => {
                entry.ready = Some(output);
                self.pending.insert(entry.scope.assessment.clone(), entry);
            }
            _ => self.incomplete = true,
        }
    }

    fn offer_live_delivery(&mut self, peer: ConnectionId, line: &str) {
        let Ok(env) = Envelope::parse_line(line.trim()) else {
            return;
        };
        let Body::Event(body) = env.body else { return };
        // MAG consumes ordinary results by correlation ID and its configured
        // source, not by write name or output shape. The broker does not know
        // that configuration; count any correlated result to the pinned owner.
        if body.get("kind").and_then(Value::as_str) != Some("tool.result") {
            return;
        }
        let Some(id) = body.get("id").and_then(Value::as_str) else {
            return;
        };
        let strict_live_result = env.from.as_str() == prepared::BACKEND
            && body.get("name").and_then(Value::as_str) == Some("write_file")
            && !body.contains_key("error");
        let incomplete = &mut self.incomplete;
        self.pending.retain(|_, entry| {
            if entry.route.owner != peer || !entry.matches_capability(id) {
                return true;
            }
            // Enqueue rules out private re-delivery, but only a strict result
            // can be retired by a matching positive acknowledgement.
            if strict_live_result
                && entry.ready.as_deref().is_some_and(|output| {
                    Some(output) == body.get("output").and_then(Value::as_str)
                })
            {
                entry.live_offered = true;
                true
            } else {
                *incomplete = true;
                false
            }
        });
    }

    fn acknowledge_live(
        &mut self,
        shared: &Mutex<BrokerShared>,
        peer: ConnectionId,
        ack: write_drain::LiveAccepted,
    ) {
        let assessment = ack.assessment.as_str();
        if self.pending.get(assessment).is_some_and(|entry| {
            entry.live_offered
                && entry.route.owner == peer
                && entry.matches_capability(&ack.capability_id)
                && entry.ready.as_deref() == Some(ack.output.as_str())
                && Self::current_route(&lock_shared(shared), prepared::OWNER, peer)
        }) {
            self.pending.remove(assessment);
            tracing::debug!("MAG acknowledged live prepared write acceptance");
        }
    }

    fn begin_drain(&mut self, deadline: Option<write_drain::Deadline>) {
        // Ordinary ingress is now closed. A live offer cannot be acknowledged
        // here, and sending it again could advance the same slot twice.
        self.pending.retain(|_, entry| {
            self.incomplete |= entry.live_offered;
            !entry.live_offered
        });
        if !self.pending.is_empty() {
            self.draining_until = deadline;
        }
    }

    fn active(&self) -> bool {
        self.draining_until.is_some_and(write_drain::Deadline::open)
            && (!self.pending.is_empty() || !self.offered.is_empty())
    }

    fn holds(&self, id: ConnectionId) -> bool {
        self.active()
            && (self
                .pending
                .values()
                .any(|entry| entry.route.backend == id || entry.route.owner == id)
                || self.offered.values().any(|entry| entry.route.owner == id))
    }

    fn current_route(guard: &BrokerShared, role: &str, peer: ConnectionId) -> bool {
        guard.conns.iter().any(|(name, writer)| {
            name.as_str() == role && writer.connection == peer && !writer.sender.is_closed()
        })
    }

    fn forward_ready(&mut self, shared: &Mutex<BrokerShared>) {
        let Some(deadline) = self.draining_until.filter(|deadline| deadline.open()) else {
            return;
        };
        let guard = lock_shared(shared);
        let incomplete = &mut self.incomplete;
        self.offered.retain(|_, entry| {
            let keep = Self::current_route(&guard, prepared::OWNER, entry.route.owner);
            *incomplete |= !keep;
            keep
        });
        self.pending.retain(|_, entry| {
            let owner = guard.conns.iter().find_map(|(name, writer)| {
                (name.as_str() == prepared::OWNER
                    && writer.connection == entry.route.owner
                    && !writer.sender.is_closed())
                .then_some(writer)
            });
            let Some(owner) = owner else {
                *incomplete = true;
                return false;
            };
            let Some(output) = entry.ready.take() else {
                let keep = Self::current_route(&guard, prepared::BACKEND, entry.route.backend);
                *incomplete |= !keep;
                return keep;
            };
            // A captured native success no longer needs its native writer;
            // only the pinned MAG owner can finish recording it.
            let assessment = entry.scope.assessment.as_str().to_owned();
            let queued = write_drain::body(
                write_drain::TERMINAL,
                write_drain::Terminal {
                    sequence: entry.scope.sequence,
                    assessment: assessment.clone(),
                    invocation: entry.scope.invocation.clone(),
                    output,
                    deadline,
                },
            )
            .and_then(|body| {
                super::executor_append::executor_line(
                    Envelope::event(PluginName::engine(), Timestamp::now(), body).to_line(),
                )
                .ok()
            })
            .is_some_and(|line| {
                deadline.open()
                    && owner
                        .sender
                        .send(ConnectionOutbound::SendLosslessBatch(vec![line]))
                        .is_ok()
            });
            if queued {
                self.offered.insert(
                    assessment,
                    RegisteredWrite {
                        scope: entry.scope.clone(),
                        route: entry.route,
                        ready: None,
                        live_offered: false,
                    },
                );
            } else {
                *incomplete = true;
            }
            false
        });
    }

    fn acknowledge(
        &mut self,
        shared: &Mutex<BrokerShared>,
        peer: ConnectionId,
        ack: write_drain::Recorded,
    ) {
        if !self.active() {
            return;
        }
        let Some(entry) = self.offered.get(&ack.assessment) else {
            return;
        };
        let event = &ack.diagnostic;
        if entry.route.owner == peer
            && Self::current_route(&lock_shared(shared), prepared::OWNER, peer)
            && entry.scope.sequence == ack.sequence
            && event.get("kind").and_then(Value::as_str) == Some("mag.diagnostic")
            && event.get("run_id") == entry.scope.invocation.get("run_id")
            && event.get("from") == entry.scope.invocation.get("actor_id")
            && event
                .get("diagnostic")
                .and_then(|d| d.get("reason"))
                .and_then(Value::as_str)
                == Some("prepared_write_cutoff")
        {
            let Some(entry) = self.offered.remove(&ack.assessment) else {
                return;
            };
            tracing::debug!(dispatch = %ack.sequence, "MAG acknowledged prepared write recording");
            if let Some(session_id) = prepared::eligible_diagnostic(&entry.scope, event) {
                self.authored.push_back(AuthoredWrite {
                    sequence: ack.sequence,
                    session_id: session_id.to_owned(),
                    diagnostic: ack.diagnostic,
                });
            } else if entry.scope.invocation.contains_key("session_id") {
                // Acknowledging a session-scoped write without its usable
                // artifact does not prove a recordable settlement.
                self.incomplete = true;
            }
        }
    }

    fn forget_peer(&mut self, peer: ConnectionId) {
        let incomplete = &mut self.incomplete;
        self.pending.retain(|_, entry| {
            let keep =
                entry.route.owner != peer && (entry.route.backend != peer || entry.ready.is_some());
            *incomplete |= !keep;
            keep
        });
        self.preparing
            .retain(|_, route| route.backend != peer && route.owner != peer);
        self.offered.retain(|_, entry| {
            let keep = entry.route.owner != peer;
            *incomplete |= !keep;
            keep
        });
    }
}

/// Lua-declared reply registrations. The broker binds each to the connection
/// it was delivered on and compares replies only by the declared predicates.
#[derive(Default)]
struct ActionRegistrations {
    /// A registration that was outstanding at cutoff ended without a settled
    /// reply. Work settled or abandoned before cutoff is Lua's own concern.
    incomplete: bool,
    cut_off: bool,
    pending: Vec<RegisteredAction>,
    ready: VecDeque<(SettlementId, String, Captured)>,
    offered: Option<Captured>,
    ready_bytes: usize,
}

struct RegisteredAction {
    scope: SettlementScope,
    peer: ConnectionId,
    name: PluginName,
    captured: bool,
}

/// A reply captured verbatim on its registered connection.
struct Captured {
    id: SettlementId,
    peer: PluginName,
    body: Map<String, Value>,
}

impl ActionRegistrations {
    fn deliver(
        &mut self,
        shared: &Mutex<BrokerShared>,
        target: PluginName,
        scope: SettlementScope,
        payload: String,
    ) -> DeliveryAdmission {
        let payload = match admit_frame(payload) {
            Ok(payload) => payload,
            Err(error) => return DeliveryAdmission::NotAdmitted { error },
        };
        if !scope.valid() {
            return DeliveryAdmission::InvalidRequest;
        }
        if self.cut_off
            || self.pending.len() >= DEFAULT_QUEUE_CAPACITY
            || self.pending.iter().any(|entry| entry.scope.id == scope.id)
        {
            return DeliveryAdmission::NotAdmitted {
                error: AdmissionError::ActionRegistrationRefused,
            };
        }
        let guard = lock_shared(shared);
        let Some(writer) = guard.conns.get(&target) else {
            return DeliveryAdmission::NotAdmitted {
                error: AdmissionError::Unavailable(target.to_string()),
            };
        };
        // Same route supplies the identity and the writer. Install the slot
        // before publication, and roll it back if the writer refuses enqueue.
        let id = scope.id.clone();
        self.pending.push(RegisteredAction {
            scope,
            peer: writer.connection,
            name: target.clone(),
            captured: false,
        });
        if writer
            .sender
            .send(ConnectionOutbound::Send(with_trailing_newline(payload)))
            .is_err()
        {
            self.pending.retain(|entry| entry.scope.id != id);
            return DeliveryAdmission::NotAdmitted {
                error: AdmissionError::WriterClosed(target.to_string()),
            };
        }
        DeliveryAdmission::Delivered
    }

    fn retire(&mut self, target: &PluginName, id: &SettlementId) {
        let Some(index) = self
            .pending
            .iter()
            .position(|entry| &entry.scope.id == id && &entry.name == target)
        else {
            return;
        };
        let entry = self.pending.remove(index);
        self.incomplete |= self.cut_off && entry.scope.drain && !entry.captured;
        if let Some(index) = self.ready.iter().position(|(ready, _, _)| ready == id) {
            if let Some((_, line, _)) = self.ready.remove(index) {
                self.ready_bytes -= line.len();
            }
        }
    }

    /// At cutoff only drain registrations can still settle. Any other accepted
    /// registration stays unsettled, which the caller reports as unresolved.
    fn begin_drain(&mut self) -> bool {
        self.cut_off = true;
        let before = self.pending.len();
        self.pending.retain(|entry| entry.scope.drain);
        before != self.pending.len()
    }

    fn forget_peer(&mut self, connection: ConnectionId) {
        // Closing a peer cannot prove an accepted operation finished. Leave
        // captured results available, and retain only the fact of any loss.
        let cut_off = self.cut_off;
        let incomplete = &mut self.incomplete;
        self.pending.retain(|entry| {
            let keep = entry.peer != connection || entry.captured;
            *incomplete |= !keep && cut_off && entry.scope.drain;
            keep
        });
    }

    fn observe(&mut self, connection: ConnectionId, line: &str) {
        if !self
            .pending
            .iter()
            .any(|entry| entry.peer == connection && entry.scope.drain && !entry.captured)
        {
            return;
        }
        let Some(body) = peer_event_body(line) else {
            return;
        };
        let value = Value::Object(body);
        let Some(entry) = self.pending.iter_mut().find(|entry| {
            entry.peer == connection
                && entry.scope.drain
                && !entry.captured
                && entry.scope.matches(&value)
        }) else {
            return;
        };
        let Value::Object(body) = value else {
            unreachable!("built from an object")
        };
        let frame = ActionDrainFrame::Captured {
            owner: entry.scope.owner.clone(),
            id: entry.scope.id.clone(),
            peer: entry.name.clone(),
            line: line.to_owned(),
        };
        let id = entry.scope.id.clone();
        let frame = match frame.encode() {
            Ok(frame)
                if self.ready_bytes.saturating_add(frame.len())
                    <= crate::ncp::connection::MAX_LINE_BYTES =>
            {
                frame
            }
            _ => {
                // The first matching reply exhausted our bounded buffer. It
                // stays unknown; a smaller later duplicate cannot replace it.
                self.incomplete = true;
                self.pending.retain(|entry| entry.scope.id != id);
                return;
            }
        };
        entry.captured = true;
        let peer = entry.name.clone();
        self.ready_bytes += frame.len();
        self.ready
            .push_back((id.clone(), frame, Captured { id, peer, body }));
    }

    fn take_terminal(&mut self) -> Option<String> {
        let (id, line, captured) = self.ready.pop_front()?;
        self.offered = Some(captured);
        self.ready_bytes -= line.len();
        self.pending.retain(|entry| entry.scope.id != id);
        Some(line)
    }
}

struct ExecutorReplay {
    through: usize,
    sent: usize,
    marker_sent: bool,
    in_flight: Option<ReplayWrite>,
    input: VecDeque<(usize, PeerInput)>,
    input_bytes: usize,
}

struct ReplayWrite {
    deadline: Instant,
    flushed: oneshot::Receiver<()>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ConfigBootFailure {
    Deadline,
    WrongFrame,
    Disconnected,
    AcceptanceWrite,
    Shutdown,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("executor {connection:?} config boot failed: {reason:?} (OS wait: {outcome:?})")]
pub struct ConfigBootError {
    pub connection: ConnectionId,
    pub reason: ConfigBootFailure,
    pub outcome: Option<ExitOutcome>,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigBootRunError {
    #[error("config boot requires an unattached broker and distinct detached command peers")]
    InvalidPlan,
    #[error(transparent)]
    Spawn(#[from] BrokerError),
    #[error(transparent)]
    Boot(#[from] ConfigBootError),
}

/// The executor wait observation and the independent result of draining peers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutorRunOutcome {
    /// A local spawn was authorized without descendant teardown proof.
    pub local_spawn_unproven: bool,
    #[cfg(all(unix, feature = "private-broker"))]
    pub classifier_wait_unconfirmed: bool,
    /// A matching completion report from the owned host before the deadline.
    /// Neither a zero exit nor EOF supplies this evidence.
    pub host_finished: bool,
    pub persistence: Persistence,
    pub settlement: Settlement,

    /// Identity of this launch's stdio connection, assigned by the broker.
    pub connection: ConnectionId,
    /// From the owned child's watcher only. `None` means no wait observation
    /// arrived before the broker stopped; it is not an exit code or signal.
    pub outcome: Option<ExitOutcome>,
    /// Whether teardown required deadline escalation.
    pub forced: bool,
}

/// Outcome of the broker's run loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrokerStopReason {
    /// Shutdown completed without deadline escalation.
    Shutdown,
    /// A shutdown deadline required forced teardown. Process exit facts
    /// still report the wait outcome separately.
    ForcedShutdown,
    /// All connections exited and no shutdown was requested.
    AllPluginsGone,
    /// The broker ended an explicitly declared executor run.
    ExecutorEnded(ExecutorRunOutcome),
}

impl Broker {
    /// Broker-only construction for the explicitly declared config executor.
    /// Use `run_with_config_boot` to launch it.
    pub fn new_detached(shared: Arc<Mutex<BrokerShared>>) -> Self {
        Self::with_dispatch(shared, None)
    }

    pub(super) fn with_dispatch(
        shared: Arc<Mutex<BrokerShared>>,
        embedded: Option<Box<dyn EmbeddedDispatch>>,
    ) -> Self {
        // Shared inbound/exit channels sized to tolerate brief bursts from
        // many plugins. 1024 each matches §6's per-connection default.
        let (inbound_tx, inbound_rx) = mpsc::channel(1024);
        let (exit_tx, exit_rx) = mpsc::channel(64);
        let (writer_tx, writer_rx) = mpsc::channel(64);
        let (shutdown_tx, shutdown_rx) = mpsc::channel::<ShutdownSignal>(4);
        let (interrupt_tx, interrupt_rx) = mpsc::channel::<()>(4);

        // Install the shutdown-request sink so `nefor.engine.shutdown { code, reason, grace_ms }` can
        // signal cooperative shutdown. The shutdown handle is the same
        // mpsc the broker's run loop watches.
        let exit_code_slot = Arc::new(std::sync::atomic::AtomicI32::new(0));
        let exit_fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let mut guard = lock_shared(&shared);
            guard.shutdown_request = Some(ShutdownRequestSink {
                shutdown: ShutdownHandle(shutdown_tx.clone()),
                code: Arc::clone(&exit_code_slot),
                fired: Arc::clone(&exit_fired),
            });
        }

        Self {
            shared,
            embedded,
            conns_by_id: HashMap::new(),
            executor: None,
            #[cfg(all(unix, feature = "private-broker"))]
            classifier: None,
            accepted_ingress_remaining: None,
            inbound_tx,
            inbound_rx,
            exit_tx,
            exit_rx,
            writer_tx,
            writer_rx,
            shutdown_rx,
            shutdown_tx,
            interrupt_rx,
            interrupt_tx,
            pending_engine_envelopes: Vec::new(),
            exit_code_slot,
            exit_fired,
            abnormal_exits: Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    /// Handle to the abnormal-exit record. Clone before `run()` — the run
    /// loop consumes the broker — and read after it returns.
    pub fn abnormal_exits_handle(&self) -> Arc<std::sync::Mutex<Vec<(String, &'static str)>>> {
        Arc::clone(&self.abnormal_exits)
    }

    pub fn requested_exit_code_handle(
        &self,
    ) -> (
        Arc<std::sync::atomic::AtomicI32>,
        Arc<std::sync::atomic::AtomicBool>,
    ) {
        (
            Arc::clone(&self.exit_code_slot),
            Arc::clone(&self.exit_fired),
        )
    }

    pub fn queue_process_fact(&mut self, plugin: PluginName, outcome: ExitOutcome) {
        self.queue_engine_envelope(process_fact_body(plugin.as_str().to_owned(), outcome));
    }

    /// Enqueue an engine-originated synthetic envelope for routing through
    /// the `dispatch` hook. The envelope is built as
    /// `{"type":"event","from":"engine","ts":<now>,"body":<body>}` and stamped
    /// with `Origin::Plugin(PluginName::engine())` so the hook sees it as a
    /// normal log entry. Drained on the next tick of [`Broker::run`] (or
    /// synchronously by callers that need ordering with shutdown — see
    /// [`Broker::handle_exit`]).
    ///
    /// Used to surface engine-level events (spawn-time and runtime plugin
    /// failures) to the Lua dispatch layer, which translates them into
    /// plugin-targeted notifications (e.g. `chat.popup` to nefor-chat).
    pub fn queue_engine_envelope(&mut self, body: serde_json::Value) {
        let ts = Timestamp::now();
        let envelope = serde_json::json!({
            "type": "event",
            "from": "engine",
            "ts": ts.to_iso8601(),
            "body": body,
        });
        let payload = match serde_json::to_string(&envelope) {
            Ok(s) => s,
            Err(e) => {
                tracing::error!(error = %e, "failed to serialize engine envelope; dropping");
                return;
            }
        };
        let entry = LogEntry {
            historical: false,
            ts: ts.to_iso8601(),
            origin: Origin::Plugin(PluginName::engine()),
            target: None,
            payload,
        };
        self.pending_engine_envelopes.push(entry);
    }

    /// Drain `pending_engine_envelopes` into the shared event log, then
    /// invoke dispatch on the appended tail. No-op when the queue is
    /// empty. Called both from the main loop tick and synchronously from
    /// `handle_exit` so the process fact reaches Lua before any shutdown it requests.
    fn drain_engine_envelopes(&mut self) {
        if self.pending_engine_envelopes.is_empty() {
            return;
        }
        let drained = std::mem::take(&mut self.pending_engine_envelopes);

        {
            let mut guard = lock_shared(&self.shared);
            for entry in &drained {
                guard.event_log.push(entry.clone());
            }
        }

        // Use the shared drain so wrapper `to_plugin` callbacks fire on the
        // synthetic engine envelope (and any envelopes they publish in
        // turn).
        self.drain_pending_dispatch();
    }

    /// Clone a handle the caller can hold to request shutdown from outside
    /// the broker loop (e.g. a `ctrl_c` watcher).
    pub fn shutdown_handle(&self) -> ShutdownHandle {
        ShutdownHandle(self.shutdown_tx.clone())
    }

    /// Clone a handle that reports an external interrupt to the composition.
    /// Unlike shutdown, this keeps the broker and surviving plugins live so
    /// accepted work can reach its authoritative terminal result.
    pub fn interrupt_handle(&self) -> InterruptHandle {
        InterruptHandle(self.interrupt_tx.clone())
    }

    /// Attach an arbitrary transport to the broker under a pre-assigned
    /// plugin name. Returns the assigned [`ConnectionId`]. The broker
    /// does not wait for a ready handshake — the first inbound line flows
    /// directly into the `dispatch` hook. Attach ordinary peers before
    /// declaring the Lua executor.
    pub fn attach_transport(&mut self, transport: Transport, name: PluginName) -> ConnectionId {
        assert!(
            self.executor.is_none(),
            "attach ordinary peers before declaring the executor"
        );
        self.attach_managed_transport(transport, name, false).0
    }

    fn attach_managed_transport(
        &mut self,
        transport: Transport,
        name: PluginName,
        typed_stdio: bool,
    ) -> (ConnectionId, mpsc::UnboundedSender<ConnectionOutbound>) {
        let id = ConnectionId::next();
        let log_label = name.as_str().to_owned();
        let (send_tx, send_rx) = mpsc::unbounded_channel::<ConnectionOutbound>();
        let (failure_tx, writer_failure) = oneshot::channel();
        let writer = tokio::spawn(run_writer_observed(
            id,
            transport.writer,
            send_rx,
            DEFAULT_QUEUE_CAPACITY,
            failure_tx,
            self.writer_tx.clone(),
        ));
        let reader = if typed_stdio {
            tokio::spawn(run_framed_reader(
                id,
                transport.reader,
                self.inbound_tx.clone(),
            ))
        } else {
            tokio::spawn(run_reader(id, transport.reader, self.inbound_tx.clone()))
        };
        let stderr = transport
            .stderr
            .map(|stderr| tokio::spawn(run_stderr_pump(log_label, stderr)));
        let has_watcher = transport.exit.is_some();
        tokio::spawn(run_exit_watcher(id, transport.exit, self.exit_tx.clone()));

        {
            let mut guard = lock_shared(&self.shared);
            guard.conns.insert(
                name.clone(),
                ConnectedWriter {
                    connection: id,
                    sender: send_tx.clone(),
                },
            );
        }
        self.conns_by_id.insert(
            id,
            ConnectionRecord {
                name,
                closing: false,
                transport_failure: None,
                close_deadline: None,
                has_watcher,
                pending_exit: None,
                reader,
                writer,
                writer_failure,
                stderr,
                terminate: transport.terminate,
            },
        );
        (id, send_tx)
    }

    pub(super) fn request_local_shutdown_if_unset(&self, request: ShutdownRequest) {
        if !self.exit_fired.load(std::sync::atomic::Ordering::SeqCst) {
            if let Some(sink) = lock_shared(&self.shared).shutdown_request.clone() {
                sink.request(request);
            }
        }
    }

    #[cfg(all(unix, feature = "private-broker"))]
    pub(super) fn select_classifier(&mut self, artifact: classifier::VerifiedDa) {
        self.classifier = Some(classifier::Service::new(artifact, Duration::from_secs(5)));
    }

    /// Drive the broker until either all connections have left or a
    /// shutdown completes.
    pub async fn run(mut self) -> BrokerStopReason {
        let stop = self.run_loop().await;
        if let Some(VoluntaryShutdown::Awaiting {
            finalize_session: true,
            actions,
            ..
        }) = self.executor.as_ref().map(|executor| &executor.shutdown)
        {
            tracing::warn!(
                ?actions,
                "scoped Sessions shutdown incomplete: finalization not confirmed"
            );
        }
        #[cfg(all(unix, feature = "private-broker"))]
        let classifier_wait_unconfirmed = match &mut self.classifier {
            Some(service) => !service.finish().await,
            None => false,
        };
        match self.executor.take() {
            Some(executor) => BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                connection: executor.connection,
                local_spawn_unproven: executor.local_spawn_unproven,
                #[cfg(all(unix, feature = "private-broker"))]
                classifier_wait_unconfirmed,
                outcome: executor.outcome,
                host_finished: matches!(executor.shutdown, VoluntaryShutdown::Finished(_)),
                persistence: executor.shutdown.persistence(),
                settlement: match executor.config_runtime {
                    Some(state) if state.has_unresolved_settlement(&executor.shutdown) => {
                        Settlement::Unresolved
                    }
                    Some(_) => Settlement::NoOutstanding,
                    // The embedded executor test/ownership path has no scoped broker registrations.
                    None => Settlement::NoOutstanding,
                },
                forced: stop == BrokerStopReason::ForcedShutdown,
            }),
            None => stop,
        }
    }

    /// One-shot private config boot. Init may seed the existing log before readiness;
    /// It may also register detached command peers in launch order and read
    /// the broker's append frontier for subscriptions.
    /// Nothing runs the normal broker loop until the boot exchange completes.
    pub async fn run_with_config_boot(
        self,
        name: PluginName,
        argv: Vec<String>,
        peers: Vec<PluginSpec>,
        budget: Duration,
    ) -> Result<BrokerStopReason, ConfigBootRunError> {
        self.run_config_boot(name, argv, peers, budget, ExecutorIo::ProtocolStdio)
            .await
    }

    /// Private launch. The child takes NCP from the socket at
    /// fd 0 before giving Lua an empty stdin. Stdout and stderr are inherited;
    /// the broker does not read, forward, or drain application output.
    #[cfg(unix)]
    #[doc(hidden)]
    pub async fn run_with_config_boot_inheriting_output(
        self,
        name: PluginName,
        argv: Vec<String>,
        peers: Vec<PluginSpec>,
        budget: Duration,
    ) -> Result<BrokerStopReason, ConfigBootRunError> {
        self.run_config_boot(name, argv, peers, budget, ExecutorIo::InheritOutput)
            .await
    }

    async fn run_config_boot(
        mut self,
        name: PluginName,
        argv: Vec<String>,
        peers: Vec<PluginSpec>,
        budget: Duration,
        io: ExecutorIo,
    ) -> Result<BrokerStopReason, ConfigBootRunError> {
        let mut registry = super::PluginRegistry::new();
        if self.executor.is_some() || !self.conns_by_id.is_empty() {
            return Err(ConfigBootRunError::InvalidPlan);
        }
        for spec in peers {
            if spec.terminal != TerminalMode::Detached
                || spec.command().is_none()
                || spec.name == name
                || registry.register(spec).is_err()
            {
                return Err(ConfigBootRunError::InvalidPlan);
            }
        }
        let deadline = tokio::time::Instant::now() + budget;
        let allow_foreground = match io {
            ExecutorIo::ProtocolStdio => false,
            #[cfg(unix)]
            ExecutorIo::InheritOutput => true,
        };
        let connection = self.declare_executor(name.clone(), argv, true, io)?;
        let ready = tokio::time::timeout_at(
            deadline,
            self.config_boot_exchange(connection, deadline, &name, &mut registry, allow_foreground),
        )
        .await
        .unwrap_or(Err(ConfigBootFailure::Deadline));
        let ready = ready.and_then(|()| {
            if tokio::time::Instant::now() >= deadline {
                Err(ConfigBootFailure::Deadline)
            } else {
                Ok(())
            }
        });
        if let Err(reason) = ready {
            // EOF can precede a natural nonzero wait. Give that status a
            // bounded chance to arrive before asking the runner to kill.
            let mut outcome = if reason == ConfigBootFailure::Disconnected {
                self.wait_for_boot_exit(connection, Duration::from_millis(250))
                    .await
            } else {
                None
            };
            if outcome.is_none() {
                self.force_terminate_all().await;
                outcome = self
                    .wait_for_boot_exit(connection, Duration::from_secs(2))
                    .await;
            }
            return Err(ConfigBootError {
                connection,
                reason,
                outcome,
            }
            .into());
        }
        if let Some(executor) = &mut self.executor {
            executor.config_runtime = Some(ConfigRuntime::default());
        }
        for spec in registry.drain() {
            // Match embedded serve: a participating spawn failure is logged,
            // and does not undo a successful boot or retry the command.
            match spawn_plugin(&spec) {
                Ok(transport) => {
                    self.attach_managed_transport(transport, spec.name, false);
                }
                Err(error) => {
                    tracing::error!(plugin = %spec.name, %error, "failed to spawn plugin")
                }
            }
        }
        Ok(self.run().await)
    }

    async fn config_boot_exchange(
        &mut self,
        connection: ConnectionId,
        deadline: tokio::time::Instant,
        executor_name: &PluginName,
        registry: &mut super::PluginRegistry,
        allow_foreground: bool,
    ) -> Result<(), ConfigBootFailure> {
        let mut last_request = None;
        loop {
            let line = tokio::select! {
                biased;
                _ = self.shutdown_rx.recv() => return Err(ConfigBootFailure::Shutdown),
                frame = self.inbound_rx.recv() => match frame {
                    Some((id, ConnectionInbound::Line(line))) if id == connection => line,
                    Some((id, ConnectionInbound::Closed { reason: ReaderEnd::Eof })) if id == connection => return Err(ConfigBootFailure::Disconnected),
                    None => return Err(ConfigBootFailure::Disconnected),
                    _ => return Err(ConfigBootFailure::WrongFrame),
                },
            };
            if executor_boot::is_ready(&line) {
                break;
            }
            let local_spawn = executor_boot::decode_local_spawn(&line);
            let seed = SeedRequest::decode(&line);
            let registration = if seed.is_none() {
                RegisterRequest::decode(&line)
            } else {
                None
            };
            let log_tail = if seed.is_none() && registration.is_none() {
                LogTailRequest::decode(&line)
            } else {
                None
            };
            let append = if seed.is_none() && registration.is_none() && log_tail.is_none() {
                match decode_executor_append(&line) {
                    Some((id, AppendOperation::Raw(raw))) => Some((id, raw)),
                    _ => None,
                }
            } else {
                None
            };
            let id = seed
                .as_ref()
                .map(|request| request.request_id)
                .or_else(|| registration.as_ref().map(|request| request.request_id))
                .or_else(|| log_tail.as_ref().map(|request| request.request_id))
                .or_else(|| append.as_ref().map(|(id, _)| *id))
                .or(local_spawn)
                .ok_or(ConfigBootFailure::WrongFrame)?;
            if last_request.is_some_and(|last| id <= last) {
                return Err(ConfigBootFailure::WrongFrame);
            }
            last_request = Some(id);
            if tokio::time::Instant::now() >= deadline {
                return Err(ConfigBootFailure::Deadline);
            }
            let receipt = if local_spawn.is_some() {
                let executor = self
                    .executor
                    .as_mut()
                    .ok_or(ConfigBootFailure::WrongFrame)?;
                executor.local_spawn_unproven = true;
                executor_boot::local_spawn_ack(id)
            } else if let Some((_, raw)) = append {
                let ts = Timestamp::now();
                let outcome = raw_append_outcome(&self.shared, raw, &ts);
                append_receipt(id, ts, outcome)
            } else if let Some(mut request) = seed {
                for row in &mut request.rows {
                    row.historical = true;
                }
                let mut guard = lock_shared(&self.shared);
                if tokio::time::Instant::now() >= deadline {
                    return Err(ConfigBootFailure::Deadline);
                }
                let outcome = if seed_empty_log(&mut guard.event_log, request.rows) {
                    SeedOutcome::Seeded {
                        through: guard.event_log.len(),
                    }
                } else {
                    SeedOutcome::Unavailable
                };
                SeedReceipt {
                    request_id: id,
                    outcome,
                }
                .encode()
            } else if let Some(request) = registration {
                let outcome =
                    match register_boot_peer(registry, executor_name, request, allow_foreground) {
                        Ok(()) => RegisterOutcome::Registered,
                        Err(reason) => RegisterOutcome::Refused { reason },
                    };
                RegisterReceipt {
                    request_id: id,
                    outcome,
                }
                .encode()
            } else {
                // Same append frontier as the embedded subscription binding, not
                // the replay watermark. Nothing about this read seals config boot.
                let guard = lock_shared(&self.shared);
                if tokio::time::Instant::now() >= deadline {
                    return Err(ConfigBootFailure::Deadline);
                }
                LogTailReceipt {
                    request_id: id,
                    through: guard.event_log.len(),
                }
                .encode()
            };
            let flushed = self.write_boot_frame(connection, receipt)?;
            tokio::select! {
                biased;
                _ = self.shutdown_rx.recv() => return Err(ConfigBootFailure::Shutdown),
                result = flushed => result.map_err(|_| ConfigBootFailure::AcceptanceWrite)?,
            }
        }
        let through = lock_shared(&self.shared).event_log.len();
        let replay = self
            .executor
            .as_mut()
            .and_then(|executor| executor.replay.as_mut())
            .ok_or(ConfigBootFailure::Disconnected)?;
        replay.through = through;
        let flushed = self.write_boot_frame(connection, executor_boot::accepted_line())?;
        tokio::select! {
            biased;
            _ = self.shutdown_rx.recv() => Err(ConfigBootFailure::Shutdown),
            // The compliant child cannot send another frame before replay.
            frame = self.inbound_rx.recv() => match frame {
                Some((_, ConnectionInbound::Closed { reason: ReaderEnd::Eof })) | None => Err(ConfigBootFailure::Disconnected),
                _ => Err(ConfigBootFailure::WrongFrame),
            },
            result = flushed => result.map_err(|_| ConfigBootFailure::AcceptanceWrite),
        }
    }

    fn write_boot_frame(
        &self,
        connection: ConnectionId,
        line: String,
    ) -> Result<oneshot::Receiver<()>, ConfigBootFailure> {
        let executor = self
            .executor
            .as_ref()
            .filter(|exec| exec.connection == connection)
            .ok_or(ConfigBootFailure::Disconnected)?;
        let (credit, flushed) = oneshot::channel();
        executor
            .writer
            .send(ConnectionOutbound::SendTracked(
                with_trailing_newline(line),
                credit,
            ))
            .map_err(|_| ConfigBootFailure::AcceptanceWrite)?;
        Ok(flushed)
    }

    async fn wait_for_boot_exit(
        &mut self,
        connection: ConnectionId,
        budget: Duration,
    ) -> Option<ExitOutcome> {
        tokio::time::timeout(budget, async {
            while let Some((id, outcome)) = self.exit_rx.recv().await {
                if id == connection {
                    return Some(outcome);
                }
            }
            None
        })
        .await
        .ok()
        .flatten()
    }

    /// Launch one explicitly declared, detached Lua executor on managed NCP
    /// stdio. Declare it after the other peers, then call [`Self::run`].
    /// Its role is assigned here, never inferred from a name or a frame.
    /// A failed spawn does not change the broker or declare an executor.
    pub fn declare_lua_executor(
        &mut self,
        name: PluginName,
        argv: Vec<String>,
    ) -> Result<ConnectionId, BrokerError> {
        self.declare_executor(name, argv, false, ExecutorIo::ProtocolStdio)
    }

    /// Declare an executor that receives only the private ordered log and
    /// append outcomes. Seed the log before this call; its current length is
    /// the fixed historical watermark, including any pre-launch rows.
    pub fn declare_lua_executor_with_replay(
        &mut self,
        name: PluginName,
        argv: Vec<String>,
    ) -> Result<ConnectionId, BrokerError> {
        self.declare_executor(name, argv, true, ExecutorIo::ProtocolStdio)
    }

    fn declare_executor(
        &mut self,
        name: PluginName,
        argv: Vec<String>,
        with_replay: bool,
        io: ExecutorIo,
    ) -> Result<ConnectionId, BrokerError> {
        if self.executor.is_some() || self.conns_by_id.values().any(|record| record.name == name) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("executor already declared or endpoint {name} already attached"),
            )
            .into());
        }
        let spec = PluginSpec {
            name,
            terminal: TerminalMode::Detached,
            kind: PluginKind::Command(argv),
        };
        let transport = runner::spawn(&spec, io)?;
        let (connection, writer) =
            self.attach_managed_transport(transport, spec.name.clone(), with_replay);
        let replay = with_replay.then(|| {
            let mut guard = lock_shared(&self.shared);
            guard.replay_declared = true;
            // Legacy name-addressed deliveries cannot impersonate log control
            // frames or duplicate the canonical stream on this connection.
            guard.remove_writer(&spec.name, connection);
            ExecutorReplay {
                through: guard.event_log.len(),
                sent: 0,
                marker_sent: false,
                in_flight: None,
                input: VecDeque::new(),
                input_bytes: 0,
            }
        });
        self.executor = Some(OwnedExecutor {
            local_spawn_unproven: false,
            shutdown: VoluntaryShutdown::Unrequested,
            connection,
            outcome: None,
            last_append_id: None,
            config_runtime: None,
            writer,
            replay,
        });
        Ok(connection)
    }

    fn stop_replay(&mut self, kind: &str) {
        if let Some(executor) = &mut self.executor {
            if let Some(replay) = &mut executor.replay {
                replay.in_flight = None;
            }
            let id = executor.connection;
            if let Some(record) = self.conns_by_id.get(&id) {
                record.writer.abort();
            }
            self.transport_failed(id, "executor_log", kind);
        }
    }

    fn pump_replay(&mut self) {
        let Some(executor) = &mut self.executor else {
            return;
        };
        let cutoff = match executor.shutdown {
            VoluntaryShutdown::Awaiting { through, .. } => Some(through),
            VoluntaryShutdown::Unrequested if self.accepted_ingress_remaining.is_none() => None,
            _ => return,
        };
        let Some(replay) = &mut executor.replay else {
            return;
        };
        if !self
            .conns_by_id
            .get(&executor.connection)
            .is_some_and(|record| !record.closing)
        {
            return;
        }
        if let Some(write) = &replay.in_flight {
            if Instant::now() >= write.deadline {
                self.stop_replay("write_deadline");
            }
            return;
        }
        // Interleave with the canonical log without logging raw ingress.
        // A pipe flush frees the writer slot; it does not mean Lua ran a callback.
        let input = cutoff.is_none()
            && replay.marker_sent
            && replay
                .input
                .front()
                .is_some_and(|(_, input)| input.through == replay.sent);
        let (line, frame) = if input {
            let (bytes, input) = replay.input.pop_front().expect("checked front");
            replay.input_bytes -= bytes;
            (input.encode(), None)
        } else if cutoff.is_some_and(|through| replay.marker_sent && replay.sent >= through) {
            let VoluntaryShutdown::Awaiting {
                request_id,
                through,
                deadline,
                ref mut actions,
                finalize_session,
            } = executor.shutdown
            else {
                return;
            };
            let ActionDrain::Waiting { receipt_through } = *actions else {
                return;
            };
            if Instant::now() >= deadline {
                return;
            }
            let Some(state) = executor.config_runtime.as_mut() else {
                return;
            };
            if state.actions.offered.is_some() || state.prepared_writes.recording.is_some() {
                return;
            }
            let line = match state.prepared_writes.authored.pop_front() {
                Some(authored) => {
                    let frame = ActionDrainFrame::PreparedWrite {
                        sequence: authored.sequence,
                        session_id: authored.session_id.clone(),
                    };
                    state.prepared_writes.recording = Some(authored);
                    frame.encode()
                }
                None => match state.actions.take_terminal() {
                    Some(line) => Ok(line),
                    None if !state.drain_incomplete()
                        && state.actions.pending.is_empty()
                        && state.prepared_writes.pending.is_empty()
                        && state.prepared_writes.offered.is_empty() =>
                    {
                        if finalize_session {
                            *actions = ActionDrain::FinalizeOffered {
                                after: receipt_through,
                            };
                            ActionDrainFrame::FinalizeSession {
                                request_id,
                                through,
                                after: receipt_through,
                            }
                            .encode()
                        } else {
                            *actions = ActionDrain::EndSent;
                            ActionDrainFrame::End {
                                request_id,
                                through,
                            }
                            .encode()
                        }
                    }
                    None => return,
                },
            };
            (line, None)
        } else {
            let frame = if replay.sent == replay.through && !replay.marker_sent {
                LogFrame::SnapshotEnd {
                    through: replay.through,
                }
            } else {
                let Some(row) = lock_shared(&self.shared)
                    .event_log
                    .get(replay.sent)
                    .cloned()
                else {
                    return;
                };
                let Some(position) = replay.sent.checked_add(1).and_then(NonZeroUsize::new) else {
                    return;
                };
                if replay.marker_sent {
                    LogFrame::Live { position, row }
                } else {
                    LogFrame::Historical {
                        position,
                        seeded: row.historical,
                        row,
                    }
                }
            };
            (frame.encode(), Some(frame))
        };
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                self.stop_replay(error.kind());
                return;
            }
        };
        let (credit, flushed) = oneshot::channel();
        if executor
            .writer
            .send(ConnectionOutbound::SendTracked(line, credit))
            .is_err()
        {
            self.stop_replay("writer_closed");
            return;
        }
        // Bound broker-side replay to one encoded row, even when the child
        // stops reading and other peers keep appending to the canonical log.
        replay.in_flight = Some(ReplayWrite {
            deadline: Instant::now() + Duration::from_secs(2),
            flushed,
        });
        match frame {
            Some(LogFrame::SnapshotEnd { .. }) => replay.marker_sent = true,
            Some(LogFrame::Historical { position, .. } | LogFrame::Live { position, .. }) => {
                replay.sent = position.get()
            }
            None => {}
        }
    }

    fn observe_executor_loss(&mut self, id: ConnectionId) -> Option<&mut OwnedExecutor> {
        let executor = self
            .executor
            .as_mut()
            .filter(|executor| executor.connection == id)?;
        #[cfg(all(unix, feature = "private-broker"))]
        if let Some(service) = &mut self.classifier {
            service.close();
        }
        self.accepted_ingress_remaining
            .get_or_insert_with(|| self.inbound_rx.len());
        if let Some(state) = executor.config_runtime.as_mut() {
            state.prepared_writes.draining_until = None;
        }
        Some(executor)
    }

    async fn run_loop(&mut self) -> BrokerStopReason {
        let mut shutdown_grace: Option<u64> = None;
        let mut shutdown_deadline: Option<Instant> = None;
        let mut forced_exit_deadline: Option<Instant> = None;
        let mut escalated = false;
        let mut executor_drain_started = false;

        loop {
            if let Some(accepted) = self
                .accepted_ingress_remaining
                .filter(|_| !executor_drain_started)
            {
                // The queue prefix is the transport's accepted input at the
                // point of loss observation. Finish this prefix, then keep
                // pumping the pipes for teardown without dispatching new work.
                let closed = self.dispatch_inbound_batch(None, accepted);
                executor_drain_started = true;
                self.handle_reader_closes(closed).await;
                if shutdown_grace.is_none() {
                    let grace = nefor_protocol::private_executor::LOSS_TEARDOWN_GRACE;
                    shutdown_grace = Some(grace.as_millis() as u64);
                    shutdown_deadline = Some(Instant::now() + grace);
                    self.begin_shutdown();
                }
            }
            // Synthetic engine envelopes (queued via `queue_engine_envelope`)
            // are flushed at the top of every tick so they route alongside
            // real inbound lines. Doing this before the `tokio::select!`
            // guarantees they reach dispatch before any pending shutdown
            // arm fires this iteration.
            let finished_exits = self.finished_exits();
            // A task can finish while notices are draining. Account only the exits
            // already eligible before this drain, so their notices cannot be overtaken.
            if self
                .conns_by_id
                .values()
                .any(|record| record.pending_exit.is_some())
            {
                let closed = self.dispatch_inbound_batch(None, self.inbound_rx.len());
                self.handle_reader_closes(closed).await;
                while let Ok(id) = self.writer_rx.try_recv() {
                    self.settle_writer_failure(id).await;
                }
            }
            if self.observe_local_deadlines().await && shutdown_grace.is_some() {
                escalated = true;
            }
            for id in finished_exits {
                self.account_exit(id).await;
            }
            self.drain_engine_envelopes();
            if self.has_pending_dispatch() {
                self.drain_pending_dispatch();
            }

            // Cooperative close gets one grace window. After it expires,
            // terminate every still-owned process tree and keep consuming exit
            // watchers so teardown cannot turn children into unaccounted work.
            if shutdown_deadline.is_some_and(|deadline| Instant::now() >= deadline)
                && (!self.conns_by_id.is_empty()
                    || self
                        .embedded
                        .as_ref()
                        .is_some_and(|host| host.has_runtime_processes()))
            {
                escalated = true;
                self.force_terminate_all().await;
                shutdown_deadline = None;
                forced_exit_deadline =
                    Some(Instant::now() + nefor_protocol::private_executor::FORCED_EXIT);
            }
            if forced_exit_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                while let Ok((id, outcome)) = self.exit_rx.try_recv() {
                    self.handle_exit(id, outcome).await;
                }
                self.account_unreaped_processes().await;
                return BrokerStopReason::ForcedShutdown;
            }

            // Run one deferred Lua continuation per broker turn while live.
            // Each continuation may publish one bounded replay chunk;
            // draining its tail now makes progress visible before the next
            // chunk runs.
            if let Some(host) = self
                .embedded
                .as_ref()
                .filter(|host| shutdown_grace.is_none() && host.has_deferred_work())
            {
                host.run_deferred_work();
                self.drain_pending_dispatch();
            }

            if shutdown_grace.is_some() && self.accepted_ingress_remaining.is_some() {
                self.close_unneeded_drain_writers();
            }
            self.pump_replay();

            let dispatch_pending = self.has_pending_dispatch();
            // Close and process accounting keep their existing deadlines;
            // only pending log delivery can defer this early return.
            if shutdown_grace.is_some()
                && self.conns_by_id.is_empty()
                && !self
                    .embedded
                    .as_ref()
                    .is_some_and(|host| host.has_runtime_processes())
                && !dispatch_pending
            {
                return if escalated {
                    BrokerStopReason::ForcedShutdown
                } else {
                    BrokerStopReason::Shutdown
                };
            }

            // If no shutdown in flight and all connections have quietly
            // left, return. This handles the "empty config" case (no
            // plugins spawned) and the "last plugin exited" case.
            if shutdown_grace.is_none() && self.conns_by_id.is_empty() && !dispatch_pending {
                return BrokerStopReason::AllPluginsGone;
            }

            let mut sleep_dur = if dispatch_pending
                || (shutdown_grace.is_none()
                    && self
                        .embedded
                        .as_ref()
                        .is_some_and(|host| host.has_deferred_work()))
            {
                Duration::ZERO
            } else if forced_exit_deadline.is_some() {
                Duration::from_millis(10)
            } else if let Some(deadline) = shutdown_deadline {
                deadline.saturating_duration_since(Instant::now())
            } else {
                Duration::from_millis(500)
            };

            for record in self.conns_by_id.values() {
                if let Some(deadline) = record.close_deadline {
                    sleep_dur = sleep_dur.min(deadline.saturating_duration_since(Instant::now()));
                }
                if record.pending_exit.is_some() {
                    sleep_dur = sleep_dur.min(Duration::from_millis(10));
                }
            }

            // Replay writer progress wakes the broker without keeping the
            // actor scheduler or lifecycle branches waiting on a pipe.
            let replay_active = self.executor.as_ref().is_some_and(|executor| {
                matches!(executor.shutdown, VoluntaryShutdown::Awaiting { .. })
                    || (shutdown_grace.is_none() && self.accepted_ingress_remaining.is_none())
            });
            let replay_write = self
                .executor
                .as_mut()
                .and_then(|executor| executor.replay.as_mut())
                .and_then(|replay| replay.in_flight.as_mut());
            if let Some(write) = &replay_write {
                if replay_active {
                    sleep_dur =
                        sleep_dur.min(write.deadline.saturating_duration_since(Instant::now()));
                }
            }
            let classifier = async {
                #[cfg(all(unix, feature = "private-broker"))]
                if let Some(service) = &mut self.classifier {
                    let (id, outcome) = service.next().await;
                    return (id, json!(outcome));
                }
                std::future::pending::<(NonZeroU64, serde_json::Value)>().await
            };
            tokio::select! {
            (request_id, outcome) = classifier => {
                #[cfg(all(unix, feature = "private-broker"))]
                self.reply_classifier(request_id, outcome);
                #[cfg(not(all(unix, feature = "private-broker")))]
                let _ = (request_id, outcome);
            }
            result = async { match replay_write {
                Some(write) if replay_active => (&mut write.flushed).await,
                _ => std::future::pending().await,
            } } => {
                if result.is_err() { self.stop_replay("writer_closed"); }
                else if let Some(replay) = self.executor.as_mut().and_then(|executor| executor.replay.as_mut()) { replay.in_flight = None; }
            }
            () = std::future::poll_fn(|cx| self.embedded.as_mut().map_or(Poll::Pending, |host| host.poll_callback_turn(cx))),
                if shutdown_grace.is_none() && self.embedded.is_some() => {
                            self.drain_pending_dispatch();
                        }
                        Some((conn_id, msg)) = self.inbound_rx.recv() => {
                            self.handle_inbound_tick(conn_id, msg).await;
                        }
                        Some(conn_id) = self.writer_rx.recv() => {
                            self.settle_writer_failure(conn_id).await;
                        }
                        Some((conn_id, outcome)) = self.exit_rx.recv() => {
                            self.handle_exit(conn_id, outcome).await;
                        }
                        Some(()) = self.interrupt_rx.recv(), if shutdown_grace.is_none() => {
                            tracing::info!("external interrupt received; reporting to composition");
                            self.queue_engine_envelope(serde_json::json!({
                                "kind": "engine.interrupt_requested",
                                "signal": "SIGINT",
                            }));
                            self.drain_engine_envelopes();
                        }
                        Some(signal) = self.shutdown_rx.recv(), if shutdown_grace.is_none() => {
                            if let Some((request, deadline)) = self.accept_shutdown(signal) {
                                tracing::info!(code = request.code, reason = %request.reason, grace_ms = request.grace_ms, "engine shutdown requested");
                                shutdown_grace = Some(request.grace_ms);
                                shutdown_deadline = Some(deadline);
                                self.begin_shutdown();
                            }
                        }
                        _ = tokio::time::sleep(sleep_dur) => {
                            // Loop iteration to re-check shutdown or advance a deferred task.
                        }
                    }
        }
    }

    // ---- inbound dispatch -------------------------------------------------

    /// Drive one inbound dispatch tick. The first message comes in via the
    /// `select!` arm; we drain any further immediately-available inbound
    /// messages (across all peers) before flushing, group lines by peer,
    /// and call `invoke_from_plugin_batch(peer, lines)` once per peer.
    /// Empty batches skip the wrapper call entirely.
    ///
    /// The "tick" boundary mirrors Phase A's outbound `to_plugin(envs)`
    /// shape: a single-line burst is a 1-element batch (identical to the
    /// pre-batching behaviour); a multi-line burst from one peer reaches
    /// the wrapper as one `from_plugin(envs)` invocation so wrappers can
    /// amortise translation work the same way `to_plugin` already does.
    ///
    /// Closed-connection messages still fire one-by-one — at most one per
    /// connection id, and the teardown path is order-sensitive so it stays
    /// outside the batched line group.
    ///
    /// Bus-tail dispatch (`drain_pending_dispatch`) runs ONCE at the end
    /// of the tick after every wrapper has had its `from_plugin(envs)`
    /// invocation. Pre-refactor it ran per-line, so an N-line burst paid
    /// N drains; now N lines burst → 1 drain → 1 dispatch tick walks
    /// whatever was published across the whole batch.
    async fn handle_inbound_tick(&mut self, first_id: ConnectionId, first_msg: ConnectionInbound) {
        // Keep ordinary turns bounded so a busy producer cannot starve lifecycle work.
        const MAX_INBOUND_PER_TURN: usize = 256;
        let closed =
            self.dispatch_inbound_batch(Some((first_id, first_msg)), MAX_INBOUND_PER_TURN - 1);
        self.handle_reader_closes(closed).await;
    }

    fn dispatch_inbound_batch(
        &mut self,
        first: Option<(ConnectionId, ConnectionInbound)>,
        queued: usize,
    ) -> Vec<(ConnectionId, ReaderEnd)> {
        // Per-peer accumulators for this tick. Lines stay in stdin order
        // within a peer (we push in arrival order); cross-peer ordering
        // does not affect correctness because each peer's wrapper fires
        // independently.
        let mut batched_lines: Vec<(ConnectionId, PluginName, Vec<String>)> = Vec::new();
        // Closed messages dispatched after line batches flush. Each
        // connection id appears at most once — it's a teardown notice.
        let mut closed_msgs: Vec<(ConnectionId, ReaderEnd)> = Vec::new();

        // Closing outbound delivery does not invalidate lines accepted from the reader.
        let detached = self.embedded.is_none();
        let owned_connection = self.executor.as_ref().map(|executor| executor.connection);
        let accepted = &mut self.accepted_ingress_remaining;
        // Mirror only registered terminals before the cutoff: an ordinary
        // peer batch already queued to Lua may be suppressed by shutdown.
        let mut drain_input = self.executor.as_mut().and_then(|executor| {
            if !self
                .conns_by_id
                .get(&executor.connection)
                .is_some_and(|record| !record.closing)
            {
                return None;
            }
            let deadline = match executor.shutdown {
                VoluntaryShutdown::Unrequested if accepted.is_none() => None,
                VoluntaryShutdown::Awaiting { deadline, .. } => Some(deadline),
                _ => return None,
            };
            Some((executor.config_runtime.as_mut()?, deadline))
        });
        let mut sort = |conns: &HashMap<ConnectionId, ConnectionRecord>,
                        batched: &mut Vec<(ConnectionId, PluginName, Vec<String>)>,
                        closed: &mut Vec<(ConnectionId, ReaderEnd)>,
                        id: ConnectionId,
                        msg: ConnectionInbound| {
            let admit = match accepted {
                None => true,
                Some(0) => false,
                Some(remaining) => {
                    *remaining -= 1;
                    true
                }
            };
            let Some(record) = conns.get(&id) else {
                return;
            };
            if let ConnectionInbound::Line(line) = &msg {
                if owned_connection != Some(id) {
                    if let Some((state, deadline)) = &mut drain_input {
                        if deadline.is_none_or(|at| Instant::now() < at) {
                            state.actions.observe(id, line);
                            if let Some(ack) = prepared::recorded(line) {
                                state.prepared_writes.acknowledge(&self.shared, id, ack);
                                return;
                            }
                            if deadline.is_none() && record.name.as_str() == prepared::OWNER {
                                if let Some(ack) = prepared::live_accepted(line) {
                                    state
                                        .prepared_writes
                                        .acknowledge_live(&self.shared, id, ack);
                                    return;
                                }
                            }
                            state.prepared_writes.observe(id, line);
                        }
                    }
                }
            }
            if (detached || record.name.as_str() == prepared::OWNER)
                && matches!(&msg, ConnectionInbound::Line(line) if prepared::private_line(line))
            {
                return;
            }
            match msg {
                ConnectionInbound::Line(line)
                    if admit
                        || (owned_connection == Some(id)
                            && (executor_shutdown::ShutdownFinished::decode(&line).is_some()
                                || decode_action_settlement(&line).is_some())) =>
                {
                    let name = record.name.clone();
                    if let Some((_, _, lines)) =
                        batched
                            .iter_mut()
                            .find(|(peer, n, _)| if detached { *peer == id } else { n == &name })
                    {
                        lines.push(line);
                    } else {
                        batched.push((id, name, vec![line]));
                    }
                }
                ConnectionInbound::Line(_) => {}
                ConnectionInbound::Closed { reason } => {
                    closed.push((id, reason));
                }
            }
        };

        if let Some((id, msg)) = first {
            sort(
                &self.conns_by_id,
                &mut batched_lines,
                &mut closed_msgs,
                id,
                msg,
            );
        }
        for _ in 0..queued {
            let Ok((id, msg)) = self.inbound_rx.try_recv() else {
                break;
            };
            sort(
                &self.conns_by_id,
                &mut batched_lines,
                &mut closed_msgs,
                id,
                msg,
            );
        }

        // Inbound plugin lines are NOT auto-logged: the broker invokes
        // Lua's `invoke_from_plugin_batch(source, lines)` hook; the
        // wrapper's `from_plugin(envs)` callback (or the framework
        // default) decides whether to publish onto the bus via
        // `nefor.engine.send`. Only published emissions land in the
        // event log — symmetric for plugin-emitted and Lua-emitted bus
        // events.
        for (id, name, lines) in batched_lines {
            if !self
                .executor
                .as_ref()
                .is_some_and(|exec| exec.connection == id)
            {
                if self.embedded.is_some() {
                    self.dispatch_plugin_lines(&name, &lines);
                } else {
                    self.queue_executor_input(name, lines);
                }
                continue;
            }
            // Legacy executor traffic (e.g. ready) keeps its place relative
            // to private requests, without splitting any ordinary peer batch.
            let mut raw = Vec::new();
            for line in lines {
                let parsed = serde_json::from_str::<Value>(&line).ok();
                let body = parsed.as_ref().and_then(|env| env.get("body"));
                match body
                    .and_then(|body| body.get("kind"))
                    .and_then(Value::as_str)
                {
                    Some(executor_shutdown::SHUTDOWN_FINISHED) => {
                        if let Some(finished) = executor_shutdown::ShutdownFinished::decode(&line) {
                            if let Some(executor) =
                                self.executor.as_mut().filter(|exec| exec.connection == id)
                            {
                                if let VoluntaryShutdown::Awaiting {
                                    request_id,
                                    deadline,
                                    actions,
                                    ..
                                } = &executor.shutdown
                                {
                                    let persistence = match actions {
                                        ActionDrain::None | ActionDrain::EndSent
                                            if finished.session_end_synced.is_none()
                                                && finished.no_session_journal_after.is_none() =>
                                        {
                                            Some(Persistence::NotRequested)
                                        }
                                        ActionDrain::FinalizeOffered { after }
                                            if finished.no_session_journal_after
                                                == Some(*after)
                                                && finished.session_end_synced.is_none() =>
                                        {
                                            Some(Persistence::ConfirmedNoJournal)
                                        }
                                        ActionDrain::AwaitingSessionSync(expected)
                                            if finished.session_end_synced.as_ref()
                                                == Some(expected)
                                                && finished.no_session_journal_after.is_none() =>
                                        {
                                            Some(Persistence::ConfirmedSynced)
                                        }
                                        _ => None,
                                    };
                                    if let Some(persistence) = persistence.filter(|_| {
                                        *request_id == finished.request_id
                                            && Instant::now() < *deadline
                                    }) {
                                        if let Some(synced) = &finished.session_end_synced {
                                            tracing::debug!(?synced, "Sessions end sync confirmed");
                                        } else if finished.no_session_journal_after.is_some() {
                                            tracing::debug!("Sessions shutdown confirmed without a committed journal");
                                        }
                                        executor.shutdown =
                                            VoluntaryShutdown::Finished(persistence);
                                    }
                                }
                            }
                        }
                    }
                    Some(ACTION_SETTLE) => {
                        if let Some((request_id, decision)) = decode_action_settlement(&line) {
                            self.handle_action_settlement(id, request_id, decision);
                        }
                    }
                    Some(EXECUTOR_APPEND) => {
                        self.dispatch_plugin_lines(&name, &raw);
                        raw.clear();
                        if let Some(request_id) = body
                            .and_then(|b| b.get("request_id"))
                            .and_then(Value::as_u64)
                            .and_then(NonZeroU64::new)
                        {
                            self.handle_executor_append(id, request_id, &line);
                        }
                    }
                    #[cfg(all(unix, feature = "private-broker"))]
                    Some(kind @ (classifier::CLASSIFY | classifier::CANCEL)) => {
                        if let Some(body) = body.filter(|_| {
                            parsed
                                .as_ref()
                                .and_then(|frame| frame.get("type"))
                                .and_then(Value::as_str)
                                == Some("event")
                        }) {
                            self.handle_classifier(id, kind, body);
                        }
                    }
                    #[cfg(all(unix, feature = "private-broker"))]
                    Some(classifier::OUTCOME) => {}
                    Some(
                        kind @ (DELIVER
                        | PLUGINS
                        | executor_shutdown::SHUTDOWN
                        | executor_boot::LOG_TAIL
                        | executor_boot::LOCAL_SPAWN),
                    ) if self
                        .executor
                        .as_ref()
                        .is_some_and(|exec| exec.config_runtime.is_some()) =>
                    {
                        if let Some(request_id) = body
                            .and_then(|b| b.get("request_id"))
                            .and_then(Value::as_u64)
                            .and_then(NonZeroU64::new)
                        {
                            self.handle_executor_runtime(id, request_id, &line, kind);
                        }
                    }
                    Some(
                        DELIVERY_OUTCOME | PLUGINS_OUTCOME | executor_shutdown::SHUTDOWN_OUTCOME,
                    ) if self
                        .executor
                        .as_ref()
                        .is_some_and(|exec| exec.config_runtime.is_some()) => {}
                    // A child never supplies its own append outcome.
                    Some(
                        EXECUTOR_APPEND_OUTCOME
                        | EXECUTOR_LOG
                        | PEER_INPUT
                        | ACTION_DRAIN
                        | BOOT_READY
                        | BOOT_ACCEPTED
                        | SEED_LOG
                        | SEED_OUTCOME
                        | REGISTER_PEER
                        | REGISTER_OUTCOME
                        | executor_boot::LOG_TAIL
                        | executor_boot::LOG_TAIL_RECEIPT
                        | executor_boot::LOG_TAIL_OUTCOME,
                    ) => {}
                    _ if self
                        .executor
                        .as_ref()
                        .is_some_and(|exec| exec.replay.is_some()) => {}
                    _ => raw.push(line),
                }
            }
            self.dispatch_plugin_lines(&name, &raw);
        }

        // After every peer's batch has fired, drain any new tail entries
        // through dispatch + subscriptions ONCE so wrapper `to_plugin`
        // callbacks (and any `nefor.bus.on_event` listeners) fire on
        // whatever was published this tick.
        self.drain_pending_dispatch();

        closed_msgs
    }

    fn queue_executor_input(&mut self, source: PluginName, lines: Vec<String>) {
        if self.accepted_ingress_remaining.is_some() {
            return;
        }
        let Some(replay) = self
            .executor
            .as_mut()
            .filter(|exec| exec.config_runtime.is_some())
            .and_then(|exec| exec.replay.as_mut())
        else {
            return;
        };
        const MAX_BATCHES: usize = 32;
        const MAX_BYTES: usize = crate::ncp::connection::MAX_LINE_BYTES;
        let bytes = lines.iter().fold(0usize, |total, line| {
            total
                .saturating_add(line.len())
                .saturating_add(std::mem::size_of::<String>())
        });
        if replay.input.len() >= MAX_BATCHES || replay.input_bytes.saturating_add(bytes) > MAX_BYTES
        {
            self.stop_replay("peer_input_overflow");
            return;
        }
        let through = lock_shared(&self.shared).event_log.len();
        replay.input_bytes += bytes;
        replay.input.push_back((
            bytes,
            PeerInput {
                source,
                through,
                lines,
            },
        ));
    }

    fn dispatch_plugin_lines(&self, name: &PluginName, lines: &[String]) {
        if let Some(host) = &self.embedded {
            if !lines.is_empty() {
                host.peer_batch(name, lines);
            }
        }
    }

    #[cfg(all(unix, feature = "private-broker"))]
    fn handle_classifier(&mut self, connection: ConnectionId, kind: &str, body: &Value) {
        use classifier::Outcome;
        let Some(id) = body
            .get("request_id")
            .and_then(Value::as_u64)
            .and_then(NonZeroU64::new)
        else {
            return;
        };
        let Some(executor) = self
            .executor
            .as_mut()
            .filter(|exec| exec.connection == connection)
        else {
            return;
        };
        let Some(state) = executor.config_runtime.as_mut() else {
            return;
        };
        if Some(id) <= state.last_id
            || self.accepted_ingress_remaining.is_some()
            || self
                .conns_by_id
                .get(&connection)
                .is_none_or(|record| record.closing)
        {
            return;
        }
        state.last_id = Some(id);
        let live = executor
            .replay
            .as_ref()
            .is_some_and(|replay| replay.marker_sent);
        let result = match (live, &mut self.classifier) {
            (false, _) | (_, None) => Err(Outcome::unavailable("classifier is not available")),
            (true, Some(service)) if kind == classifier::CANCEL => {
                if let Some(target) = classifier::cancellation(body) {
                    service.cancel(target);
                }
                return;
            }
            (true, Some(service)) => {
                classifier::Request::decode(id, body).and_then(|request| service.admit(request))
            }
        };
        if let Err(outcome) = result {
            self.reply_classifier(id, json!(outcome));
        }
    }

    #[cfg(all(unix, feature = "private-broker"))]
    fn reply_classifier(&self, id: NonZeroU64, outcome: Value) {
        if self.accepted_ingress_remaining.is_some() {
            return;
        }
        if let Some(executor) = self.executor.as_ref().filter(|exec| {
            self.conns_by_id
                .get(&exec.connection)
                .is_some_and(|record| !record.closing)
        }) {
            let line = Envelope::event(
                PluginName::engine(),
                Timestamp::now(),
                serde_json::Map::from_iter([
                    ("kind".into(), classifier::OUTCOME.into()),
                    ("request_id".into(), id.get().into()),
                    ("outcome".into(), outcome),
                ]),
            )
            .to_line();
            let _ = executor
                .writer
                .send(ConnectionOutbound::SendLosslessBatch(vec![format!(
                    "{line}\n"
                )]));
        }
    }

    fn handle_executor_runtime(
        &mut self,
        id: ConnectionId,
        request_id: NonZeroU64,
        line: &str,
        kind: &str,
    ) {
        let Some(executor) = self.executor.as_mut().filter(|exec| exec.connection == id) else {
            return;
        };
        if self.accepted_ingress_remaining.is_some()
            || !self
                .conns_by_id
                .get(&id)
                .is_some_and(|record| !record.closing)
        {
            return;
        }
        let Some(state) = executor.config_runtime.as_mut() else {
            return;
        };
        if Some(request_id) <= state.last_id {
            return;
        }
        state.last_id = Some(request_id);
        let live = executor
            .replay
            .as_ref()
            .is_some_and(|replay| replay.marker_sent);
        if kind == executor_boot::LOCAL_SPAWN {
            if live && executor_boot::decode_local_spawn(line) == Some(request_id) {
                executor.local_spawn_unproven = true;
                let _ = executor
                    .writer
                    .send(ConnectionOutbound::SendLosslessBatch(vec![format!(
                        "{}\n",
                        executor_boot::local_spawn_ack(request_id)
                    )]));
            }
            return;
        }
        if kind == executor_shutdown::SHUTDOWN {
            let admission = if !live {
                ShutdownAdmission::ReplayIncomplete
            } else if let Some(request) = executor_shutdown::ShutdownRequest::decode(line)
                .filter(|request| !request.reason.is_empty())
            {
                let finalize_session = request.finalize_session;
                let request = ShutdownRequest {
                    code: request.code,
                    reason: request.reason,
                    grace_ms: request.grace_ms,
                };
                if self
                    .shutdown_tx
                    .try_send(ShutdownSignal::Executor {
                        connection: id,
                        request_id,
                        request,
                        finalize_session,
                    })
                    .is_ok()
                {
                    // Enqueue is not acceptance. The lifecycle loop arbitrates
                    // first request vs. cutoff, and sends the reply if selected.
                    return;
                }
                ShutdownAdmission::Unavailable
            } else {
                ShutdownAdmission::InvalidRequest
            };
            self.reply_executor_shutdown(id, request_id, admission);
            return;
        }
        if kind == executor_boot::LOG_TAIL {
            use executor_boot::{LogTailAdmission, LogTailOutcome};
            let admission = if !live {
                LogTailAdmission::ReplayIncomplete
            } else if LogTailRequest::decode(line).is_some() {
                LogTailAdmission::Attached {
                    through: lock_shared(&self.shared).event_log.len(),
                }
            } else {
                LogTailAdmission::InvalidRequest
            };
            if let Ok(line) = (LogTailOutcome {
                request_id,
                admission,
            })
            .encode()
            {
                let _ = executor
                    .writer
                    .send(ConnectionOutbound::SendLosslessBatch(vec![line]));
            }
            return;
        }
        if kind == PLUGINS {
            if live && PluginsRequest::decode(line).is_some() {
                let names = BrokerOps::new(Arc::clone(&self.shared)).plugins();
                if let Ok(line) = (PluginsResponse { request_id, names }).encode() {
                    let _ = executor
                        .writer
                        .send(ConnectionOutbound::SendLosslessBatch(vec![line]));
                }
            }
            return;
        }
        let admission = if !live {
            DeliveryAdmission::ReplayIncomplete
        } else if let Some((target, delivery)) = DeliveryRequest::decode(line)
            .and_then(|request| Some((PluginName::new(request.target).ok()?, request.delivery)))
        {
            let ordinary = BrokerOps::new(Arc::clone(&self.shared));
            let admission = |result| match result {
                Ok(()) => DeliveryAdmission::Delivered,
                Err(error) => DeliveryAdmission::NotAdmitted { error },
            };
            match delivery {
                DirectedDelivery::Single { payload } => {
                    if target.as_str() == prepared::OWNER
                        && !state.prepared_writes.pending.is_empty()
                    {
                        let peer = lock_shared(&self.shared)
                            .conns
                            .get(&target)
                            .map(|writer| writer.connection);
                        let result = ordinary.deliver(target, payload.clone());
                        if let (Ok(()), Some(peer)) = (&result, peer) {
                            state.prepared_writes.offer_live_delivery(peer, &payload);
                        }
                        admission(result)
                    } else {
                        admission(ordinary.deliver(target, payload))
                    }
                }
                DirectedDelivery::Batch { payloads } => {
                    if target.as_str() == prepared::OWNER
                        && !state.prepared_writes.pending.is_empty()
                    {
                        let peer = lock_shared(&self.shared)
                            .conns
                            .get(&target)
                            .map(|writer| writer.connection);
                        let result = ordinary.deliver_batch(target, payloads.clone());
                        if let (Ok(()), Some(peer)) = (&result, peer) {
                            for payload in &payloads {
                                state.prepared_writes.offer_live_delivery(peer, payload);
                            }
                        }
                        admission(result)
                    } else {
                        admission(ordinary.deliver_batch(target, payloads))
                    }
                }

                DirectedDelivery::Registered {
                    settlement,
                    payload,
                } => state
                    .actions
                    .deliver(&self.shared, target, settlement, payload),
                DirectedDelivery::PrepareWrite { prepare } => {
                    state.prepared_writes.prepare(&self.shared, target, prepare)
                }
                DirectedDelivery::DiscardWrite { assessment } => {
                    state
                        .prepared_writes
                        .discard(&self.shared, target, assessment)
                }
                DirectedDelivery::PreparedWrite { execute } => {
                    state.prepared_writes.deliver(&self.shared, target, execute)
                }
                DirectedDelivery::Retire { id } => {
                    state.actions.retire(&target, &id);
                    DeliveryAdmission::Delivered
                }
            }
        } else {
            DeliveryAdmission::InvalidRequest
        };
        Self::reply_executor_delivery(executor, request_id, admission);
    }

    fn reply_executor_delivery(
        executor: &OwnedExecutor,
        request_id: NonZeroU64,
        admission: DeliveryAdmission,
    ) {
        if let Ok(line) = (DeliveryResponse {
            request_id,
            admission,
        })
        .encode()
        {
            // This response reports local admission only. A lost response
            // never retracts the enqueue or causes another delivery.
            let _ = executor
                .writer
                .send(ConnectionOutbound::SendLosslessBatch(vec![line]));
        }
    }

    fn handle_action_settlement(
        &mut self,
        id: ConnectionId,
        request_id: NonZeroU64,
        decision: ActionSettlement,
    ) {
        let decision = match decision {
            ActionSettlement {
                shutdown_id,
                subject:
                    DrainSubject::SessionEnd {
                        after,
                        opening,
                        body,
                    },
                record,
                ..
            } => {
                if record {
                    self.handle_session_end(id, request_id, shutdown_id, after, opening, body);
                }
                return;
            }
            ActionSettlement {
                shutdown_id,
                subject: DrainSubject::ReceiptConsumed(through),
                record,
                ..
            } => {
                if record {
                    self.confirm_drain_receipt_consumed(id, request_id, shutdown_id, through);
                }
                return;
            }
            other => other,
        };
        let Some(executor) = self.executor.as_mut().filter(|exec| exec.connection == id) else {
            return;
        };
        if !self
            .conns_by_id
            .get(&id)
            .is_some_and(|record| !record.closing)
            || Some(request_id) <= executor.last_append_id
        {
            return;
        }
        let VoluntaryShutdown::Awaiting {
            request_id: shutdown_id,
            deadline,
            ref mut actions,
            finalize_session,
            ..
        } = executor.shutdown
        else {
            return;
        };
        let ActionDrain::Waiting { receipt_through } = *actions else {
            return;
        };
        if shutdown_id != decision.shutdown_id || Instant::now() >= deadline {
            return;
        }
        let Some(state) = executor.config_runtime.as_mut() else {
            return;
        };
        let ts = Timestamp::now();
        let payload = match &decision.subject {
            DrainSubject::Settlement(id) => {
                let offered = &mut state.actions.offered;
                if !offered.as_ref().is_some_and(|captured| &captured.id == id) {
                    return;
                }
                // Lua authors a row as its own actor; otherwise the captured
                // peer reply is stored verbatim under that peer's stamp.
                offered.take().map(|captured| match decision.row.clone() {
                    Some(row) => row,
                    None => Envelope::event(captured.peer, ts.clone(), captured.body).to_line(),
                })
            }
            DrainSubject::PreparedWrite(sequence) => {
                let offered = &mut state.prepared_writes.recording;
                if !offered
                    .as_ref()
                    .is_some_and(|authored| authored.sequence == *sequence)
                {
                    return;
                }
                offered.take().and_then(|authored| {
                    let owner = PluginName::new(prepared::OWNER).ok()?;
                    Some(Envelope::event(owner, ts.clone(), authored.diagnostic).to_line())
                })
            }
            DrainSubject::SessionEnd { .. } | DrainSubject::ReceiptConsumed(_) => return,
        };
        let Some(payload) = payload else {
            state.settlement_incomplete = true;
            return;
        };
        if finalize_session && !decision.record {
            // A missing waiter/writer is not confirmation that the known
            // terminal was settled. Let other terminals use the same prefix.
            state.settlement_incomplete = true;
        }
        executor.last_append_id = Some(request_id);
        let outcome = if decision.record {
            if Instant::now() >= deadline {
                state.settlement_unresolved_on_stop = true;
                return;
            }
            match append_step(&self.shared, None, payload, &ts) {
                Ok(position) => {
                    let guard = lock_shared(&self.shared);
                    let Some(range) = super::executor_append::DrainRange::from_log(
                        &guard.event_log,
                        receipt_through,
                        position,
                    ) else {
                        // Append already happened. Withhold confirmation; the owner must not retry.
                        state.settlement_incomplete = true;
                        return;
                    };
                    *actions = if finalize_session {
                        ActionDrain::AwaitingReceiptConsumption(range.through)
                    } else {
                        ActionDrain::Waiting {
                            receipt_through: position,
                        }
                    };
                    json!({"kind": "action_recorded", "range": range})
                }
                Err(_) => {
                    state.settlement_incomplete = true;
                    json!({"kind": "rejected", "reason": "invalid_frame"})
                }
            }
        } else {
            json!({"kind": "rejected", "reason": "declined"})
        };
        if !super::executor_append::executor_line(append_receipt(request_id, ts, outcome))
            .ok()
            .is_some_and(|receipt| {
                executor
                    .writer
                    .send(ConnectionOutbound::SendLosslessBatch(vec![receipt]))
                    .is_ok()
            })
        {
            state.settlement_incomplete = true;
        }
    }

    fn confirm_drain_receipt_consumed(
        &mut self,
        id: ConnectionId,
        request_id: NonZeroU64,
        shutdown_id: NonZeroU64,
        position: NonZeroU64,
    ) {
        let Some(executor) = self.executor.as_mut().filter(|exec| exec.connection == id) else {
            return;
        };
        let VoluntaryShutdown::Awaiting {
            request_id: expected,
            deadline,
            ref mut actions,
            ..
        } = executor.shutdown
        else {
            return;
        };
        if shutdown_id != expected
            || *actions != ActionDrain::AwaitingReceiptConsumption(position)
            || Some(request_id) <= executor.last_append_id
            || Instant::now() >= deadline
            || !self
                .conns_by_id
                .get(&id)
                .is_some_and(|record| !record.closing)
        {
            return;
        }
        let Ok(receipt_through) = usize::try_from(position.get()) else {
            return;
        };
        let Ok(receipt) = super::executor_append::executor_line(append_receipt(
            request_id,
            Timestamp::now(),
            json!({"kind": "drain_receipt_consumed"}),
        )) else {
            return;
        };
        executor.last_append_id = Some(request_id);
        if executor
            .writer
            .send(ConnectionOutbound::SendLosslessBatch(vec![receipt]))
            .is_ok()
        {
            *actions = ActionDrain::Waiting { receipt_through };
        }
    }

    fn handle_session_end(
        &mut self,
        id: ConnectionId,
        request_id: NonZeroU64,
        shutdown_id: NonZeroU64,
        after: usize,
        opening: executor_shutdown::SessionOpening,
        body: serde_json::Map<String, Value>,
    ) {
        let Some(executor) = self.executor.as_mut().filter(|exec| exec.connection == id) else {
            return;
        };
        let VoluntaryShutdown::Awaiting {
            request_id: expected,
            through,
            deadline,
            ref mut actions,
            ..
        } = executor.shutdown
        else {
            return;
        };
        if shutdown_id != expected
            || Some(request_id) <= executor.last_append_id
            || *actions != (ActionDrain::FinalizeOffered { after })
            || Instant::now() >= deadline
            || !self
                .conns_by_id
                .get(&id)
                .is_some_and(|record| !record.closing)
        {
            return;
        }
        // Consume the offer before attempting the append. Lost receipts never
        // reopen it, even if the row reached the in-memory log or the disk.
        *actions = ActionDrain::FinalizeUnconfirmed;
        executor.last_append_id = Some(request_id);
        {
            let shared = lock_shared(&self.shared);
            let log = &shared.event_log;
            if !log
                .get(..through)
                .is_some_and(|prefix| opening.in_prefix(prefix, deadline))
                || !log
                    .get(after..)
                    .is_some_and(|tail| tail.iter().all(super::executor_append::is_process_fact))
            {
                return;
            }
        }
        let ts = Timestamp::now();
        let Ok(owner) = PluginName::new("sessions".to_owned()) else {
            return;
        };
        if body != opening.end_body() {
            return;
        }
        let payload = Envelope::event(owner, ts.clone(), body).to_line();
        if Instant::now() >= deadline {
            return;
        }
        let Ok(position) = append_step(&self.shared, None, payload, &ts) else {
            return;
        };
        let Some(range) = super::executor_append::DrainRange::from_log(
            &lock_shared(&self.shared).event_log,
            after,
            position,
        ) else {
            return;
        };
        let Ok(receipt) = super::executor_append::executor_line(append_receipt(
            request_id,
            ts,
            json!({"kind": "action_recorded", "range": range}),
        )) else {
            return;
        };
        if Instant::now() >= deadline {
            return;
        }
        *actions = ActionDrain::AwaitingSessionSync(executor_shutdown::SessionEndSynced {
            position: range.through,
            opening,
        });
        let _ = executor
            .writer
            .send(ConnectionOutbound::SendLosslessBatch(vec![receipt]));
    }

    /// Private NCP event: {kind: engine.executor.append, request_id, event},
    /// with `event` the application body, not a peer-stamped envelope.
    /// The requester waits for the engine's append_outcome on the same
    /// connection and ID. EOF or deadline without it is unknown: don't
    /// resubmit or infer success from a delivery or a pipe write.
    fn handle_executor_append(&mut self, id: ConnectionId, request_id: NonZeroU64, line: &str) {
        let Some(executor) = self.executor.as_mut().filter(|exec| exec.connection == id) else {
            return;
        };
        let Some(record) = self.conns_by_id.get(&id) else {
            return;
        };
        if self.accepted_ingress_remaining.is_some() || record.closing {
            return;
        }
        // Do not reply to a stale ID: that reply could be mistaken for the
        // still-pending original. Invalid fresh requests also consume their ID.
        if Some(request_id) <= executor.last_append_id {
            return;
        }
        executor.last_append_id = Some(request_id);
        let ts = Timestamp::now();
        let outcome = match decode_executor_append(line).map(|(_, operation)| operation) {
            _ if executor
                .replay
                .as_ref()
                .is_some_and(|replay| !replay.marker_sent) =>
            {
                json!({"kind": "rejected", "reason": "replay_incomplete"})
            }
            Some(AppendOperation::Event(event)) => {
                let payload = Envelope::event(record.name.clone(), ts.clone(), event).to_line();
                match append_step(&self.shared, None, payload, &ts) {
                    Ok(position) => json!({"kind": "appended", "position": position}),
                    Err(_) => json!({"kind": "rejected", "reason": "invalid_frame"}),
                }
            }
            Some(AppendOperation::Raw(raw)) if executor.replay.is_some() => {
                raw_append_outcome(&self.shared, raw, &ts)
            }
            _ => json!({"kind": "rejected", "reason": "invalid_request"}),
        };
        let reply = append_receipt(request_id, ts, outcome);
        // Reply on this launch's writer, not a name-based route. Failure
        // never rolls back the append or triggers another send.
        let _ = executor
            .writer
            .send(ConnectionOutbound::Send(with_trailing_newline(reply)));
    }

    async fn handle_reader_closes(&mut self, closed_msgs: Vec<(ConnectionId, ReaderEnd)>) {
        // Closed-connection notices teardown last so any in-flight
        // batched lines from a peer that just closed still flushed above.
        for (id, reason) in closed_msgs {
            self.handle_reader_closed(id, reason).await;
        }
    }

    fn has_pending_dispatch(&self) -> bool {
        self.embedded
            .as_ref()
            .is_some_and(|host| host.dispatch_pending(DispatchLog(&self.shared)))
    }

    fn drain_pending_dispatch(&mut self) {
        if let Some(host) = &mut self.embedded {
            host.drain_dispatch(DispatchLog(&self.shared));
        }
    }

    fn forget_action_peer(&mut self, id: ConnectionId) {
        if let Some(executor) = self.executor.as_mut() {
            let Some(state) = executor.config_runtime.as_mut() else {
                return;
            };
            if executor.connection == id {
                // The admitted prefix has been handled. Preserve what is still
                // outstanding before releasing peer-bound scopes; never deliver it again.
                state.settlement_unresolved_on_stop |=
                    state.has_unresolved_settlement(&executor.shutdown);
            }
            state.actions.forget_peer(id);
            state.prepared_writes.forget_peer(id);
        }
    }

    async fn handle_reader_closed(&mut self, id: ConnectionId, reason: ReaderEnd) {
        self.observe_executor_loss(id);
        self.forget_action_peer(id);
        let kind = match reason {
            ReaderEnd::Eof => {
                self.force_close(id);
                if self
                    .conns_by_id
                    .get(&id)
                    .is_some_and(|record| !record.has_watcher)
                {
                    if let Some(reason) = self.take_writer_failure(id).await {
                        self.transport_failed(id, reason.phase(), reason.kind());
                    }
                    if let Some(record) = self.conns_by_id.remove(&id) {
                        record.reader.abort();
                        if let Some(stderr) = record.stderr {
                            stderr.abort();
                        }
                    }
                }
                return;
            }
            ReaderEnd::IoError => "read_io",
            ReaderEnd::InvalidUtf8 => "invalid_utf8",
            ReaderEnd::LineTooLong => "frame_too_large",
        };
        // Reader notices follow their lines in the same FIFO, so this path
        // can report the fault without another inbound drain.
        if let Some(reason) = self.take_writer_failure(id).await {
            self.transport_failed(id, reason.phase(), reason.kind());
        } else {
            self.transport_failed(id, "read", kind);
        }
    }

    async fn take_writer_failure(&mut self, id: ConnectionId) -> Option<WriterEnd> {
        let record = self.conns_by_id.get_mut(&id)?;
        // Abort cancels a pending write, not a poll already running on another
        // thread. Let that poll publish its result before draining the one-shot.
        if !record.writer.is_finished() {
            record.writer.abort();
            let _ = (&mut record.writer).await;
        }
        record.writer_failure.try_recv().ok()
    }

    async fn settle_writer_failure(&mut self, id: ConnectionId) -> bool {
        let Some(reason) = self.take_writer_failure(id).await else {
            return false;
        };
        self.observe_executor_loss(id);
        if let Some(record) = self.conns_by_id.get_mut(&id) {
            // Stop the reader before taking the snapshot: an in-progress poll
            // can still enqueue a line after abort is requested.
            if !record.reader.is_finished() {
                record.reader.abort();
                let _ = (&mut record.reader).await;
            }
        }
        let closed = self.dispatch_inbound_batch(None, self.inbound_rx.len());
        self.transport_failed(id, reason.phase(), reason.kind());
        self.handle_reader_closes(closed).await;
        true
    }

    fn transport_failed(&mut self, id: ConnectionId, phase: &str, kind: &str) {
        self.observe_executor_loss(id);
        self.forget_action_peer(id);
        let Some(record) = self.conns_by_id.get_mut(&id) else {
            return;
        };
        if record.transport_failure.is_some() {
            return;
        }
        let now = Instant::now();
        record.transport_failure = Some(now);
        record.closing = true;
        record.close_deadline = Some(now + Duration::from_millis(2000));
        record.reader.abort();
        if let Some(stderr) = &record.stderr {
            stderr.abort();
        }
        let name = record.name.clone();
        let has_watcher = record.has_watcher;
        lock_shared(&self.shared).remove_writer(&name, id);
        let mut reason = serde_json::json!({ "kind": kind });
        if kind == "frame_too_large" {
            reason["limit_bytes"] = crate::ncp::connection::MAX_LINE_BYTES.into();
        }
        self.queue_engine_envelope(serde_json::json!({
            "kind": "engine.plugin_transport_failed", "plugin": name.as_str(),
            "phase": phase, "reason": reason,
        }));
        // Observation reaches composition before requesting process termination.
        self.drain_engine_envelopes();
        if !has_watcher {
            self.conns_by_id.remove(&id);
        }
    }

    async fn observe_local_deadlines(&mut self) -> bool {
        let mut escalated = false;
        let now = Instant::now();
        let expired: Vec<_> = self
            .conns_by_id
            .iter()
            .filter_map(|(id, record)| {
                record
                    .close_deadline
                    .filter(|deadline| now >= *deadline)
                    .map(|_| *id)
            })
            .collect();
        for id in expired {
            self.settle_writer_failure(id).await;
            let Some(record) = self.conns_by_id.get_mut(&id) else {
                continue;
            };
            record.close_deadline = None;
            record.reader.abort();
            if let Some(stderr) = &record.stderr {
                stderr.abort();
            }
            if let Some(terminate) = record.terminate.take() {
                let requested = terminate.send(()).is_ok();
                escalated |= record.pending_exit.is_none() && requested;
            }
            if !record.has_watcher {
                self.conns_by_id.remove(&id);
                escalated = true;
            }
        }
        escalated
    }

    async fn handle_exit(&mut self, id: ConnectionId, outcome: ExitOutcome) {
        if let Some(executor) = self.observe_executor_loss(id) {
            executor.outcome = Some(outcome.clone());
        }
        let Some(record) = self.conns_by_id.get_mut(&id) else {
            return;
        };
        record.pending_exit = Some(outcome);
        self.force_close(id);
    }

    fn finished_exits(&self) -> Vec<ConnectionId> {
        self.conns_by_id
            .iter()
            .filter_map(|(id, record)| {
                (record.pending_exit.is_some()
                    && record.reader.is_finished()
                    && record.writer.is_finished())
                .then_some(*id)
            })
            .collect()
    }

    async fn account_exit(&mut self, id: ConnectionId) {
        self.settle_writer_failure(id).await;
        let Some(record) = self.conns_by_id.remove(&id) else {
            return;
        };
        let name = record.name.as_str().to_owned();
        record.reader.abort();
        if let Some(stderr) = record.stderr {
            stderr.abort();
        }
        lock_shared(&self.shared).remove_writer(&record.name, id);
        self.forget_action_peer(id);
        let Some(reported_outcome) = record.pending_exit else {
            return;
        };
        if let Some(code) = abnormal_exit_code(&reported_outcome) {
            match self.abnormal_exits.lock() {
                Ok(mut exits) => exits.push((name.clone(), code)),
                Err(poisoned) => poisoned.into_inner().push((name.clone(), code)),
            }
        }

        self.queue_engine_envelope(process_fact_body(name.clone(), reported_outcome));
        self.drain_engine_envelopes();
    }

    // ---- helpers ----------------------------------------------------------

    fn reply_executor_shutdown(
        &self,
        id: ConnectionId,
        request_id: NonZeroU64,
        admission: ShutdownAdmission,
    ) {
        if let Some(executor) = self.executor.as_ref().filter(|exec| exec.connection == id) {
            if let Ok(line) = (ShutdownResponse {
                request_id,
                admission,
            })
            .encode()
            {
                // The response is private, not a journal row, and is queued ahead
                // of Close. Losing it never replays or rolls back the request.
                let _ = executor
                    .writer
                    .send(ConnectionOutbound::SendLosslessBatch(vec![line]));
            }
        }
    }

    fn accept_shutdown(&mut self, signal: ShutdownSignal) -> Option<(ShutdownRequest, Instant)> {
        match signal {
            ShutdownSignal::Local(request) => {
                let deadline = Instant::now() + Duration::from_millis(request.grace_ms);
                Some((request, deadline))
            }
            ShutdownSignal::Executor {
                connection,
                request_id,
                request,
                finalize_session,
            } => {
                if self.accepted_ingress_remaining.is_some()
                    || !self
                        .conns_by_id
                        .get(&connection)
                        .is_some_and(|record| !record.closing)
                {
                    return None;
                }
                let grace = Duration::from_millis(request.grace_ms);
                let wire_deadline = write_drain::Deadline::after(grace);
                let Some(deadline) = Instant::now().checked_add(grace) else {
                    self.reply_executor_shutdown(
                        connection,
                        request_id,
                        ShutdownAdmission::InvalidRequest,
                    );
                    return None;
                };
                let through = lock_shared(&self.shared).event_log.len();
                let executor = self
                    .executor
                    .as_mut()
                    .filter(|exec| exec.connection == connection)?;
                let draining_actions = executor.config_runtime.as_mut().is_some_and(|state| {
                    state.settlement_unresolved_on_stop |= state.actions.begin_drain();
                    state.prepared_writes.begin_drain(wire_deadline);
                    state.drain_incomplete()
                        || !state.actions.pending.is_empty()
                        || !state.prepared_writes.pending.is_empty()
                });
                let draining_actions = draining_actions || finalize_session;
                executor.shutdown = VoluntaryShutdown::Awaiting {
                    request_id,
                    through,
                    deadline,
                    finalize_session,
                    actions: if draining_actions {
                        ActionDrain::Waiting {
                            receipt_through: through,
                        }
                    } else {
                        ActionDrain::None
                    },
                };
                self.accepted_ingress_remaining = Some(0);
                use std::sync::atomic::Ordering;
                self.exit_code_slot.store(request.code, Ordering::SeqCst);
                self.exit_fired.store(true, Ordering::SeqCst);
                tracing::debug!(?connection, %request_id, "owned Lua shutdown accepted");
                self.reply_executor_shutdown(
                    connection,
                    request_id,
                    if draining_actions {
                        ShutdownAdmission::AcceptedDrainingActions
                    } else {
                        ShutdownAdmission::Accepted
                    },
                );
                Some((request, deadline))
            }
        }
    }

    fn begin_shutdown(&mut self) {
        #[cfg(all(unix, feature = "private-broker"))]
        if let Some(service) = &mut self.classifier {
            service.close();
        }
        // Emit `shutdown` on the engine-internal lifecycle bus BEFORE closing
        // any connection. Lua subscribers (the example agent's
        // `sessions.handle_shutdown`) fire synchronously here, so they can
        // emit `sessions.session_end` onto the NCP bus while every plugin's
        // writer queue is still open. Order matters — once `force_close`
        // runs the writer tasks drain + exit and any later sessions.* event
        // would arrive after EOF.
        if let Some(host) = &self.embedded {
            host.notify_shutdown();
        }
        // Lifecycle subscribers publish through `nefor.engine.send`, which
        // only appends to the bus log. Route that tail before queuing Close
        // so peers observe final session events before EOF.
        self.drain_pending_dispatch();
        if let Some(host) = &self.embedded {
            host.terminate_runtime_processes();
        }

        self.close_unneeded_drain_writers();
    }

    fn close_unneeded_drain_writers(&mut self) {
        if let Some(state) = self
            .executor
            .as_mut()
            .and_then(|exec| exec.config_runtime.as_mut())
        {
            state.prepared_writes.forward_ready(&self.shared);
        }
        // Close every connection's writer channel. Writer tasks drain their
        // queues, flush, and exit. The shutdown-grace deadline in the run
        // loop force-closes anything still alive.
        let ids: Vec<ConnectionId> = self.conns_by_id.keys().copied().collect();
        for id in ids {
            // The owned host needs this endpoint for the bounded final log
            // prefix and completion report. Ordinary peers still close now.
            if !self.executor.as_ref().is_some_and(|exec| {
                matches!(exec.shutdown, VoluntaryShutdown::Awaiting { .. })
                    && (exec.connection == id
                        || exec
                            .config_runtime
                            .as_ref()
                            .is_some_and(|state| state.prepared_writes.holds(id)))
            }) {
                self.force_close(id);
            }
        }
    }

    async fn force_terminate_all(&mut self) {
        if let Some(host) = &self.embedded {
            host.terminate_runtime_processes();
        }
        let ids: Vec<_> = self.conns_by_id.keys().copied().collect();
        for id in ids {
            self.settle_writer_failure(id).await;
            let Some(record) = self.conns_by_id.get_mut(&id) else {
                continue;
            };
            if let Some(terminate) = record.terminate.take() {
                let _ = terminate.send(());
            }
            record.reader.abort();
            if let Some(stderr) = &record.stderr {
                stderr.abort();
            }
            // In-memory transports have no process or exit watcher to reap.
            if !record.has_watcher {
                let name = record.name.clone();
                self.conns_by_id.remove(&id);
                lock_shared(&self.shared).remove_writer(&name, id);
            }
        }
    }

    async fn account_unreaped_processes(&mut self) {
        let ids: Vec<ConnectionId> = self.conns_by_id.keys().copied().collect();
        for id in ids {
            if self
                .conns_by_id
                .get(&id)
                .is_some_and(|record| record.pending_exit.is_some())
            {
                self.account_exit(id).await;
                continue;
            }
            self.settle_writer_failure(id).await;
            let Some(record) = self.conns_by_id.remove(&id) else {
                continue;
            };
            let name = record.name.as_str().to_owned();
            lock_shared(&self.shared).remove_writer(&record.name, id);
            if let Ok(mut exits) = self.abnormal_exits.lock() {
                exits.push((name.clone(), "unknown"));
            }
            self.queue_engine_envelope(process_fact_body(
                name,
                ExitOutcome::Unknown {
                    reason: "process did not exit after forced teardown".to_owned(),
                },
            ));
        }
        self.drain_engine_envelopes();
    }

    fn force_close(&mut self, id: ConnectionId) {
        let Some(record) = self.conns_by_id.get_mut(&id) else {
            return;
        };
        if record.closing {
            return;
        }
        record.closing = true;
        record.close_deadline = Some(Instant::now() + Duration::from_millis(2000));
        let name = record.name.clone();
        let mut guard = lock_shared(&self.shared);
        if let Some(sender) = guard
            .remove_writer(&name, id)
            .map(|writer| writer.sender)
            .or_else(|| {
                self.executor
                    .as_ref()
                    .filter(|exec| exec.connection == id && exec.replay.is_some())
                    .map(|exec| exec.writer.clone())
            })
        {
            let _ = sender.send(ConnectionOutbound::Close);
        }
    }
}

fn abnormal_exit_code(outcome: &ExitOutcome) -> Option<&'static str> {
    match outcome {
        ExitOutcome::CleanExit => None,
        ExitOutcome::ExitCode(_) => Some("exit_code"),
        ExitOutcome::Signal(_) => Some("signal"),
        ExitOutcome::Crash => Some("crash"),
        ExitOutcome::SpawnFailure { .. } => Some("spawn_failure"),
        ExitOutcome::Unknown { .. } => Some("unknown"),
    }
}

fn process_fact_body(plugin: String, outcome: ExitOutcome) -> serde_json::Value {
    let outcome = match outcome {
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
    };
    serde_json::json!({
        "kind": "engine.plugin_process_terminated",
        "plugin": plugin,
        "outcome": outcome,
    })
}

fn lock_shared(m: &Mutex<BrokerShared>) -> std::sync::MutexGuard<'_, BrokerShared> {
    match m.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Handle for reporting an external interrupt without beginning teardown.
#[derive(Debug, Clone)]
pub struct InterruptHandle(mpsc::Sender<()>);

impl InterruptHandle {
    pub async fn interrupt(&self) {
        let _ = self.0.send(()).await;
    }
}

/// Handle for requesting shutdown from outside the loop.
#[derive(Debug, Clone)]
pub struct ShutdownHandle(mpsc::Sender<ShutdownSignal>);

impl ShutdownHandle {
    /// Request shutdown with a grace window in milliseconds.
    pub async fn shutdown(&self, grace_ms: u64) {
        let _ = self
            .0
            .send(ShutdownSignal::Local(ShutdownRequest {
                code: 0,
                reason: "external shutdown".into(),
                grace_ms,
            }))
            .await;
    }
}

#[cfg(all(test, feature = "embedded-lua"))]
mod tests {
    #[cfg(all(unix, feature = "private-broker"))]
    include!("classifier_tests.rs");
    use super::*;
    use crate::events::EventBus;
    use crate::lua::bindings::{EngineOps, SendTarget};
    use crate::lua::LuaHost;
    use crate::ncp::transport::Transport;
    use crate::ncp::PluginRegistry;

    #[test]
    fn boot_registration_keeps_caller_then_acceptance_order() {
        let mut registry = PluginRegistry::new();
        let executor = pn("executor");
        registry
            .register(PluginSpec {
                name: pn("caller"),
                terminal: TerminalMode::Detached,
                kind: PluginKind::Command(vec!["fixture".into()]),
            })
            .unwrap();
        let register = |registry: &mut PluginRegistry, name: &str, command: Vec<String>| {
            register_boot_peer(
                registry,
                &executor,
                RegisterRequest {
                    request_id: NonZeroU64::MIN,
                    name: name.into(),
                    command,
                    foreground: false,
                },
                false,
            )
        };
        let command = || vec!["fixture".into()];
        register(&mut registry, "z-first", command()).unwrap();
        for name in ["caller", "executor", "z-first", "engine", "step"] {
            assert!(register(&mut registry, name, command()).is_err());
        }
        assert!(register(&mut registry, "bad", vec![]).is_err());
        assert!(register(&mut registry, "bad", vec![String::new()]).is_err());
        register(&mut registry, "a-second", command()).unwrap();
        let launch = registry.drain();
        assert_eq!(
            launch
                .iter()
                .map(|spec| spec.name.as_str())
                .collect::<Vec<_>>(),
            ["caller", "z-first", "a-second"]
        );
    }

    use std::pin::Pin;
    use std::sync::Mutex as StdMutex;
    use tokio::io::{duplex, AsyncBufReadExt, AsyncWriteExt, BufReader};

    /// A mock plugin transport pair. Returns the plugin half for tests to
    /// drive, and the broker-side [`Transport`] for attachment.
    struct MockPlugin {
        writer: tokio::io::WriteHalf<tokio::io::DuplexStream>,
        reader: BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>,
    }

    fn make_transport() -> (MockPlugin, Transport) {
        make_transport_buf(64 * 1024)
    }

    fn make_transport_buf(buf: usize) -> (MockPlugin, Transport) {
        let (plugin_side, broker_side) = duplex(buf);
        let (broker_read, broker_write) = tokio::io::split(broker_side);
        let (plugin_read, plugin_write) = tokio::io::split(plugin_side);
        let transport = Transport {
            reader: Box::pin(broker_read),
            writer: Box::pin(broker_write),
            stderr: None,
            terminate: None,
            exit: None,
        };
        (
            MockPlugin {
                writer: plugin_write,
                reader: BufReader::new(plugin_read),
            },
            transport,
        )
    }

    async fn send_line(p: &mut MockPlugin, line: &str) {
        p.writer.write_all(line.as_bytes()).await.unwrap();
        if !line.ends_with('\n') {
            p.writer.write_all(b"\n").await.unwrap();
        }
    }

    async fn recv_line(p: &mut MockPlugin) -> Option<String> {
        let mut line = String::new();
        let n = p.reader.read_line(&mut line).await.ok()?;
        if n == 0 {
            return None;
        }
        Some(line.trim_end_matches(['\n', '\r']).to_owned())
    }

    fn pn(s: &str) -> PluginName {
        PluginName::new(s).expect("valid plugin name")
    }

    fn build_host(shared: &Arc<StdMutex<BrokerShared>>, init_src: &str) -> LuaHost {
        let bus = Arc::new(EventBus::new());
        let plugins = Arc::new(StdMutex::new(PluginRegistry::new()));
        let ops: Arc<dyn EngineOps> = Arc::new(BrokerOps::new(Arc::clone(shared)));
        let data_dir =
            crate::paths::DataDir::new(std::path::PathBuf::from("/var/empty/broker-test"));
        let mut host = LuaHost::new(bus, plugins, ops, data_dir).expect("host ok");
        host.exec_str("init.lua", init_src).expect("exec init");
        host.cache_dispatch().expect("cache dispatch");
        host
    }

    fn shared_state() -> Arc<StdMutex<BrokerShared>> {
        Arc::new(StdMutex::new(BrokerShared::new()))
    }

    #[cfg(unix)]
    fn shell_argv(script: &str) -> Vec<String> {
        vec!["/bin/sh".into(), "-c".into(), script.into()]
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn owned_executor_append_receipt_names_the_authoritative_row() {
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            function dispatch(log) end
            function invoke_from_plugin(source, payload)
                if source == 'lua-executor' then
                    nefor.engine.send('{"body":{"kind":"fixture.prior"}}')
                    nefor.engine.deliver(source, 'legacy')
                    nefor.engine.deliver('declared-worker', 'start')
                end
            end
            "#,
        );
        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (mut peer, transport) = make_transport();
        broker.attach_transport(transport, pn("lua-executor"));
        let connection = broker
            .declare_lua_executor(
                pn("declared-worker"),
                shell_argv(
                    r#"
            IFS= read -r line && [ "$line" = start ] || exit 91
            request='{"type":"event","body":{"kind":"engine.executor.append","request_id":7,"event":{"kind":"fixture.effect"}}}'
            printf '%s\n' "$request"
            IFS= read -r line || exit 92
            for field in '"type":"event"' '"from":"engine"' '"kind":"engine.executor.append_outcome"' '"request_id":7' '"kind":"appended"' '"position":2'; do
                case "$line" in *"$field"*) ;; *) exit 93 ;; esac
            done
            # A stale ID is ignored, not resent or answered as if it were new.
            printf '%s\n' "$request"
            printf '%s\n' '{"type":"event","from":"other","body":{"kind":"engine.executor.append","request_id":8,"event":{"kind":"fixture.denied"}}}'
            IFS= read -r line || exit 94
            for field in '"request_id":8' '"kind":"rejected"' '"reason":"invalid_request"'; do
                case "$line" in *"$field"*) ;; *) exit 95 ;; esac
            done
            case "$line" in *'"position"'*) exit 96 ;; esac
            exit 0
            "#,
                ),
            )
            .unwrap();
        let peer = async {
            // Same request and ID, but only the declared connection can append.
            send_line(&mut peer, r#"{"type":"event","body":{"kind":"engine.executor.append","request_id":7,"event":{"kind":"fixture.effect"}}}"#).await;
            assert_eq!(recv_line(&mut peer).await.as_deref(), Some("legacy"));
            assert_eq!(recv_line(&mut peer).await, None);
            peer.writer.shutdown().await.unwrap();
        };
        let (stop, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(broker.run(), peer)
        })
        .await
        .unwrap();
        assert_eq!(
            stop,
            BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                local_spawn_unproven: false,
                #[cfg(all(unix, feature = "private-broker"))]
                classifier_wait_unconfirmed: false,
                connection,
                host_finished: false,
                persistence: Persistence::NotRequested,
                settlement: Settlement::NoOutstanding,
                outcome: Some(ExitOutcome::CleanExit),
                forced: false,
            })
        );
        let state = lock_shared(&shared);
        let rows: Vec<_> = state
            .event_log
            .iter()
            .filter(|row| row.origin == Origin::Step)
            .collect();
        assert_eq!(rows.len(), 2);
        let row = &state.event_log[1];
        let envelope = Envelope::parse_line(&row.payload).unwrap();
        assert_eq!(envelope.from, pn("declared-worker"));
        assert_eq!(envelope.ts.to_iso8601(), row.ts);
        assert!(matches!(envelope.body, Body::Event(ref body) if body["kind"] == "fixture.effect"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn owned_executor_append_lost_reply_leaves_one_row_and_unknown() {
        let shared = shared_state();
        let host = build_host(&shared, "function dispatch(log) end");
        let mut broker = Broker::new(Arc::clone(&shared), host);
        let connection = broker
            .declare_lua_executor(
                pn("worker"),
                shell_argv(
                    r#"
            # Lose the reader before submission so the reply cannot arrive.
            exec 0</dev/null
            printf '%s\n' '{"type":"event","body":{"kind":"engine.executor.append","request_id":1,"event":{"kind":"fixture.effect"}}}'
            IFS= read -r line && exit 97
            # Stay alive until the managed writer failure leads to owned reap.
            # Do not send a witness frame: writer failure can cut off later
            # ingress before that frame is read.
            exec /bin/sleep 30
            "#,
                ),
            )
            .unwrap();
        let stop = tokio::time::timeout(Duration::from_secs(6), broker.run())
            .await
            .unwrap();
        assert_eq!(
            stop,
            BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                local_spawn_unproven: false,
                #[cfg(all(unix, feature = "private-broker"))]
                classifier_wait_unconfirmed: false,
                connection,
                host_finished: false,
                persistence: Persistence::NotRequested,
                settlement: Settlement::NoOutstanding,
                outcome: Some(ExitOutcome::Signal(libc::SIGKILL)),
                forced: true,
            })
        );
        let facts = engine_facts(&shared);
        assert!(facts.iter().any(
            |fact| fact["kind"] == "engine.plugin_transport_failed" && fact["phase"] == "write"
        ));
        let state = lock_shared(&shared);
        let rows: Vec<_> = state
            .event_log
            .iter()
            .filter(|row| row.origin == Origin::Step)
            .collect();
        assert_eq!(rows.len(), 1);
        let envelope = Envelope::parse_line(&rows[0].payload).unwrap();
        assert!(matches!(envelope.body, Body::Event(ref body) if body["kind"] == "fixture.effect"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn owned_executor_loss_drains_accepted_delivery_but_drops_post_cutoff_input() {
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            function dispatch(log) end
            function invoke_from_plugin(source, payload)
                local body = nefor.json.decode(payload).body
                nefor.engine.send(payload)
                if source == 'executor' and body.kind == 'fixture.accepted' then
                    nefor.engine.deliver('survivor', payload)
                elseif source == 'survivor' and body.kind == 'fixture.go' then
                    nefor.engine.deliver('executor', payload)
                end
            end
        "#,
        );
        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (mut survivor, transport) = make_transport();
        let peer_id = broker.attach_transport(transport, pn("survivor"));
        let connection = broker
            .declare_lua_executor(
                pn("executor"),
                shell_argv(
                    r#"
            printf '%s\n' '{"body":{"kind":"fixture.accepted"}}'
            IFS= read -r line || exit 99
            kill -KILL "$$"
        "#,
                ),
            )
            .unwrap();
        assert_ne!(peer_id, connection);
        let peer = async {
            assert_eq!(
                recv_line(&mut survivor).await.as_deref(),
                Some(r#"{"body":{"kind":"fixture.accepted"}}"#)
            );
            send_line(&mut survivor, r#"{"body":{"kind":"fixture.go"}}"#).await;
            // EOF marks the cutoff without relying on process/timer scheduling.
            assert_eq!(recv_line(&mut survivor).await, None);
            send_line(&mut survivor, r#"{"body":{"kind":"fixture.new_work"}}"#).await;
            survivor.writer.shutdown().await.unwrap();
        };
        let (stop, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(broker.run(), peer)
        })
        .await
        .unwrap();
        assert_eq!(
            stop,
            BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                local_spawn_unproven: false,
                #[cfg(all(unix, feature = "private-broker"))]
                classifier_wait_unconfirmed: false,
                connection,
                host_finished: false,
                persistence: Persistence::NotRequested,
                settlement: Settlement::NoOutstanding,
                outcome: Some(ExitOutcome::Signal(libc::SIGKILL)),
                forced: false,
            })
        );
        let kinds: Vec<_> = lock_shared(&shared)
            .event_log
            .iter()
            .map(|row| {
                serde_json::from_str::<serde_json::Value>(&row.payload).unwrap()["body"]["kind"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "fixture.accepted",
                "fixture.go",
                "engine.plugin_process_terminated"
            ]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn owned_executor_keeps_real_exit_code_when_survivor_needs_force() {
        let shared = shared_state();
        let host = build_host(&shared, "function dispatch(log) end");
        let mut broker = Broker::new(Arc::clone(&shared), host);
        let spec = PluginSpec {
            name: pn("survivor"),
            terminal: TerminalMode::Detached,
            kind: PluginKind::Command(shell_argv("kill -STOP $$")),
        };
        let transport = spawn_plugin(&spec).unwrap();
        broker.attach_transport(transport, spec.name);
        let connection = broker
            .declare_lua_executor(pn("executor"), shell_argv("exit 23"))
            .unwrap();
        let stop = tokio::time::timeout(Duration::from_secs(5), broker.run())
            .await
            .unwrap();
        assert_eq!(
            stop,
            BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                local_spawn_unproven: false,
                #[cfg(all(unix, feature = "private-broker"))]
                classifier_wait_unconfirmed: false,
                connection,
                host_finished: false,
                persistence: Persistence::NotRequested,
                settlement: Settlement::NoOutstanding,
                outcome: Some(ExitOutcome::ExitCode(23)),
                forced: true,
            })
        );
        let facts = engine_facts(&shared);
        assert_eq!(facts.len(), 2);
        for (name, outcome) in [
            (
                "executor",
                serde_json::json!({"kind": "exit_code", "code": 23}),
            ),
            (
                "survivor",
                serde_json::json!({"kind": "signal", "signal": libc::SIGKILL}),
            ),
        ] {
            let fact = facts.iter().find(|fact| fact["plugin"] == name).unwrap();
            assert_eq!(fact["outcome"], outcome);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn owned_executor_runner_cleans_up_its_own_group() {
        let shared = shared_state();
        let host = build_host(&shared, "function dispatch(log) end");
        let mut broker = Broker::new(shared, host);
        // The helper inherits stdout. The ordinary runner must close that
        // pipe by cleaning up the owned group, not by broker grace expiry.
        let connection = broker
            .declare_lua_executor(pn("executor"), shell_argv("/bin/sleep 30 & exit 17"))
            .unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), broker.run())
                .await
                .unwrap(),
            BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                local_spawn_unproven: false,
                #[cfg(all(unix, feature = "private-broker"))]
                classifier_wait_unconfirmed: false,
                connection,
                host_finished: false,
                persistence: Persistence::NotRequested,
                settlement: Settlement::NoOutstanding,
                outcome: Some(ExitOutcome::ExitCode(17)),
                forced: false,
            })
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn owned_executor_eof_is_not_an_exit_status() {
        let shared = shared_state();
        let host = build_host(&shared, "function dispatch(log) end");
        let mut broker = Broker::new(shared, host);
        let connection = broker
            .declare_lua_executor(
                pn("executor"),
                shell_argv("exec 1>&-; while read -r line; do :; done; exit 31"),
            )
            .unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), broker.run())
                .await
                .unwrap(),
            BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                local_spawn_unproven: false,
                #[cfg(all(unix, feature = "private-broker"))]
                classifier_wait_unconfirmed: false,
                connection,
                host_finished: false,
                persistence: Persistence::NotRequested,
                settlement: Settlement::NoOutstanding,
                outcome: Some(ExitOutcome::ExitCode(31)),
                forced: false,
            })
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn owned_executor_declaration_rejects_reuse_and_failed_spawn_is_not_wait() {
        let shared = shared_state();
        let host = build_host(&shared, "function dispatch(log) end");
        let mut broker = Broker::new(shared, host);
        let (peer, transport) = make_transport();
        broker.attach_transport(transport, pn("lua-executor"));
        assert!(
            matches!(broker.declare_lua_executor(pn("lua-executor"), shell_argv("exit 9")), Err(BrokerError::Io(error)) if error.kind() == std::io::ErrorKind::AlreadyExists)
        );
        assert!(matches!(
            broker.declare_lua_executor(pn("other"), vec![]),
            Err(BrokerError::Spawn { .. })
        ));
        // Merely using the executor-like name doesn't give a regular peer the role.
        drop(peer);
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), broker.run())
                .await
                .unwrap(),
            BrokerStopReason::AllPluginsGone
        );
    }

    // --- tests ---------------------------------------------------------

    #[test]
    fn bus_subscriber_replays_an_already_delivered_log_then_follows_live() {
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            local dispatch_count = 0
            function dispatch(log)
                dispatch_count = dispatch_count + 1
                -- Subscription history comes from the canonical log, not this Lua table.
                log[1].payload = "changed by dispatch"
            end
            function publish(n)
                nefor.engine.send(string.format([[{"body":{"kind":"test.event","seq":%d}}]], n))
            end
            function record(list, entry)
                assert(entry.origin == "step")
                list[#list + 1] = tonumber(entry.payload:match([["seq":(%d+)]]))
            end
            early, late = {}, {}
            nefor.bus.on_event("test.*", function(entry) record(early, entry) end)
            function check(n, late_n, dispatches)
                assert(#early == n and #late == late_n)
                for i = 1, n do assert(early[i] == i) end
                for i = 1, late_n do assert(late[i] == i) end
                assert(dispatch_count == dispatches)
            end
            for i = 1, 10 do publish(i) end
        "#,
        );
        let lua = host.lua().clone();
        let mut broker = Broker::new(shared, host);
        broker.drain_pending_dispatch();
        lua.load("check(10, 0, 1)")
            .set_name("check.lua")
            .exec()
            .unwrap();
        lua.load(
            r#"
            nefor.bus.on_event("test.event", function(entry) record(late, entry) end)
        "#,
        )
        .set_name("register.lua")
        .exec()
        .unwrap();
        broker.drain_pending_dispatch();
        broker.drain_pending_dispatch();
        lua.load("check(10, 10, 1); publish(11)")
            .set_name("check.lua")
            .exec()
            .unwrap();
        broker.drain_pending_dispatch();
        broker.drain_pending_dispatch();
        lua.load("check(11, 11, 2)")
            .set_name("check.lua")
            .exec()
            .unwrap();
    }

    #[test]
    fn append_receipts_match_the_ordered_fold_and_mirrored_log() {
        let shared = shared_state();
        let host = build_host(
            &shared,
            r##"
            local engine, bus = nefor.engine, nefor.bus
            local payload = [[{"type":"event","body":{"kind":"same"}}]]
            local saved_ts = "2026-04-23T12:00:00+00:00"
            engine.seed_log({{ts = saved_ts, origin = "step", payload = payload}})
            local early, late, arities = {}, {}, {}
            local function observe(list)
                bus.on_fold(function(entry, attached, index)
                    list[#list + 1] = {entry, attached, index}
                end, true)
            end
            observe(early)
            bus.on_fold(function(...) arities[#arities + 1] = select("#", ...) end)
            local mirror
            function dispatch(log) mirror = log end
            local first, first_err = engine.try_send_indexed(payload .. "\n")
            assert(first == 2 and first_err == nil)
            assert(select("#", engine.send(payload)) == 0)
            local legacy = table.pack(engine.try_send("other"))
            assert(legacy.n == 2 and legacy[1] == true and legacy[2] == nil)
            local bad, err = engine.try_send_indexed("two\nlines", "peer")
            assert(bad == nil and err.code == "invalid_framing")
            assert(not pcall(engine.try_send_indexed, payload, false))
            local last, last_err = engine.try_send_indexed(payload, "peer")
            assert(last == 5 and last_err == nil)
            function attach()
                observe(late)
                assert(engine.try_send_indexed(payload) == 6)
            end
            function check()
                assert(#mirror == 6 and #early == 6 and #late == 6 and #arities == 6)
                for i = 1, 6 do
                    assert(arities[i] == 2)
                    for _, list in ipairs({early, late}) do
                        local entry, attached, index = table.unpack(list[i])
                        local row = mirror[i]
                        assert(index == i and entry.historical == row.historical)
                        assert(attached == (i <= (list == early and 1 or 5)))
                        for k, v in pairs(entry) do assert(row[k] == v) end
                        for k, v in pairs(row) do assert(entry[k] == v) end
                        assert(entry.index == nil and row.index == nil)
                    end
                    assert(mirror[i].payload == (i == 4 and "other" or payload))
                end
                assert(mirror[first].target == nil and mirror[last].target == "peer")
            end
            "##,
        );
        let lua = host.lua().clone();
        let mut broker = Broker::new(Arc::clone(&shared), host);
        broker.drain_pending_dispatch();
        lua.load("attach()").set_name("attach.lua").exec().unwrap();
        broker.drain_pending_dispatch();
        lua.load("check()").set_name("check.lua").exec().unwrap();

        let log = &lock_shared(&shared).event_log;
        for (offset, row) in log.iter().enumerate() {
            let expected = serde_json::json!({
                "ts": row.ts,
                "origin": "step",
                "payload": row.payload,
            });
            let mut expected = expected;
            if offset == 4 {
                expected["target"] = serde_json::json!("peer");
            }
            assert_eq!(serde_json::to_value(row).unwrap(), expected);
        }
    }

    #[test]
    fn seeded_rows_keep_original_fields_and_have_a_separate_effect_path() {
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            local saved = {
                ts = "2026-04-23T12:00:00+00:00", origin = "engine", target = "old-peer",
                payload = [[ {"body":{"kind":"effect"}} ]],
            }
            local raw = { ts = saved.ts, origin = "old-peer", payload = " opaque " }
            assert(not pcall(nefor.engine.seed_log, {saved, {payload = "invalid"}}))
            nefor.engine.seed_log({saved, raw})
            assert(not pcall(nefor.engine.seed_log, {saved}))
            local function observe(list)
                nefor.bus.on_fold(function(entry, attached)
                    list[#list + 1] = { entry = entry, attached = attached }
                end)
            end
            early, late, effects, live_entries = {}, {}, 0, 0
            observe(early)
            nefor.bus.on_event("effect", function() effects = effects + 1 end)
            nefor.bus.on_entry(function() live_entries = live_entries + 1 end)
            function dispatch(log)
                assert(log[1].historical and log[2].historical and not log[3].historical)
                observe(late)
            end
            nefor.engine.send(saved.payload)
            function check()
                assert(effects == 1 and live_entries == 1)
                assert(#early == 3 and #late == 3)
                for _, list in ipairs({early, late}) do
                    for i, original in ipairs({saved, raw}) do
                        local entry = list[i].entry
                        assert(entry.historical and list[i].attached)
                        for _, field in ipairs({"ts", "origin", "target", "payload"}) do
                            assert(entry[field] == original[field], field)
                        end
                    end
                    assert(not list[3].entry.historical and list[3].entry.payload == saved.payload)
                end
                assert(not early[3].attached and late[3].attached)
            end
            "#,
        );
        let lua = host.lua().clone();
        let mut broker = Broker::new(Arc::clone(&shared), host);
        broker.drain_pending_dispatch();
        lua.load("check()").set_name("check.lua").exec().unwrap();
        let log = &lock_shared(&shared).event_log;
        assert_eq!(log.len(), 3);
        assert!(log[0].historical);
        let recorded = serde_json::to_value(&log[0]).unwrap();
        assert!(recorded.get("historical").is_none());
    }

    #[test]
    fn bus_subscriber_registered_inside_handler_catches_up_without_an_append() {
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            function dispatch(_) end
            order = {}
            local function record(label, entry)
                local n = entry.payload:match([["seq":(%d+)]])
                order[#order + 1] = label .. n
                return n
            end
            function publish(n)
                nefor.engine.send(string.format([[{"body":{"kind":"k","seq":%d}}]], n))
            end
            nefor.bus.on_event("k", function(entry)
                if record("a", entry) == "2" then
                    nefor.bus.on_event("k", function(e) record("c", e) end)
                    error("registration survives a raising handler")
                end
            end)
            nefor.bus.on_event("k", function(entry) record("b", entry) end)
            publish(1)
        "#,
        );
        let lua = host.lua().clone();
        let mut broker = Broker::new(shared, host);
        broker.drain_pending_dispatch();
        lua.load("publish(2); publish(3)")
            .set_name("publish.lua")
            .exec()
            .unwrap();
        broker.drain_pending_dispatch();
        broker.drain_pending_dispatch();
        lua.load(
            r#"
            assert(table.concat(order, " ") == "a1 b1 a2 b2 a3 b3 c1 c2 c3")
            publish(4)
        "#,
        )
        .set_name("check.lua")
        .exec()
        .unwrap();
        broker.drain_pending_dispatch();
        lua.load(
            r#"
            assert(table.concat(order, " ") == "a1 b1 a2 b2 a3 b3 c1 c2 c3 a4 b4 c4")
        "#,
        )
        .set_name("check.lua")
        .exec()
        .unwrap();
    }

    fn cascade_host(shared: &Arc<StdMutex<BrokerShared>>) -> LuaHost {
        build_host(
            shared,
            r#"
            local function publish(n)
                nefor.engine.send(string.format([[{"body":{"kind":"test.cascade","seq":%d}}]], n))
            end
            function start_cascade(kind)
                nefor.bus.on_event(kind, function() publish(1) end)
                local seen = {}
                nefor.bus.on_event("test.cascade", function(entry)
                    local n = tonumber(entry.payload:match([["seq":(%d+)]]))
                    seen[#seen + 1] = n
                    if n == 6 then
                        -- The late subscriber catches up on pass eight and appends
                        -- after all cursors have reached the mirrored tail.
                        nefor.bus.on_event(kind, function() publish(7) end)
                    elseif n < 20 then
                        publish(n + 1)
                    elseif report_completion then
                        nefor.engine.deliver("peer", "done")
                    end
                end)
                function check_cascade()
                    assert(#seen == 20, "delivered " .. #seen .. " of 20 cascade entries")
                    for i = 1, 20 do assert(seen[i] == i) end
                    assert(#mirrored == 21 and mirrored[21].payload:find([["seq":20]], 1, true))
                end
            end
            function dispatch(current) mirrored = current end
        "#,
        )
    }

    #[tokio::test]
    async fn bus_cascade_resumes_without_more_traffic() {
        let shared = shared_state();
        let host = cascade_host(&shared);
        let lua = host.lua().clone();
        lua.load("report_completion = true; start_cascade('test.start')")
            .exec()
            .unwrap();
        let mut broker = Broker::new(shared, host);
        let (mut peer, transport) = make_transport();
        broker.attach_transport(transport, pn("peer"));
        broker.queue_engine_envelope(serde_json::json!({"kind": "test.start"}));
        let shutdown = broker.shutdown_handle();
        let run = tokio::spawn(broker.run());

        let line = tokio::time::timeout(Duration::from_secs(1), recv_line(&mut peer))
            .await
            .expect("cascade must finish without more traffic");
        assert_eq!(line.as_deref(), Some("done"));
        lua.load("check_cascade()").exec().unwrap();
        shutdown.shutdown(0).await;
        run.await.unwrap();
    }

    #[tokio::test]
    async fn bus_cascade_completes_after_last_plugin_exit() {
        let shared = shared_state();
        let host = cascade_host(&shared);
        let lua = host.lua().clone();
        lua.load("start_cascade('engine.plugin_process_terminated')")
            .exec()
            .unwrap();
        let mut broker = Broker::new(shared, host);
        let (peer, transport, exit) = make_transport_with_exit();
        broker.attach_transport(transport, pn("peer"));
        drop(peer);
        exit.send(ExitOutcome::CleanExit).unwrap();

        let outcome = tokio::time::timeout(Duration::from_secs(1), broker.run())
            .await
            .unwrap();
        assert_eq!(outcome, BrokerStopReason::AllPluginsGone);
        lua.load("check_cascade()").exec().unwrap();
    }

    #[tokio::test]
    async fn bus_cascade_completes_on_normal_shutdown() {
        let shared = shared_state();
        let host = cascade_host(&shared);
        let lua = host.lua().clone();
        lua.load("start_cascade('engine.plugin_process_terminated')")
            .exec()
            .unwrap();
        let mut broker = Broker::new(shared, host);
        let (mut peer, transport, exit) = make_transport_with_exit();
        broker.attach_transport(transport, pn("peer"));
        broker.shutdown_handle().shutdown(500).await;

        let outcome = tokio::time::timeout(Duration::from_secs(1), async {
            let (outcome, ()) = tokio::join!(broker.run(), async {
                assert_eq!(recv_line(&mut peer).await, None);
                drop(peer);
                exit.send(ExitOutcome::CleanExit).unwrap();
            });
            outcome
        })
        .await
        .unwrap();
        assert_eq!(outcome, BrokerStopReason::Shutdown);
        lua.load("check_cascade()").exec().unwrap();
    }

    #[tokio::test]
    async fn prepared_write_registration_pins_both_connections_and_consumes_one_terminal() {
        let shared = Arc::new(Mutex::new(BrokerShared::default()));
        let mut broker = Broker::new_detached(Arc::clone(&shared));
        let backend = pn("basic-tools");
        let mag = pn("mag");
        let (_, transport) = make_transport();
        let (native, _) = broker.attach_managed_transport(transport, backend.clone(), false);
        let (_, transport) = make_transport();
        let (owner, _) = broker.attach_managed_transport(transport, mag.clone(), false);
        let (_, transport) = make_transport();
        let (other, _) = broker.attach_managed_transport(transport, pn("other"), false);
        let mut writes = PreparedWrites::default();
        let prepare = |id: &str| {
            serde_json::from_value(json!({
                "assessment": format!("file-assessment/{id}"), "args": {"path":"x"}, "cwd": "/"
            }))
            .unwrap()
        };
        let execute = |sequence, id: &str| {
            serde_json::from_value(json!({
            "sequence": sequence, "subscribed": true,
            "invocation": {"capability_id":id,"actor_id":"actor","run_id":"original-run"},
            "assessment": format!("file-assessment/{id}"), "handle":"handle", "args":{"path":"x"}
        })).unwrap()
        };
        let line = |id: &str, body: Value| {
            let mut body = body.as_object().unwrap().clone();
            body.insert("id".into(), format!("file-assessment/{id}").into());
            body.insert("kind".into(), "basic-tools.write.result".into());
            PluginOutgoing::event(body).to_line()
        };
        assert!(matches!(
            writes.prepare(&shared, backend.clone(), prepare("first")),
            DeliveryAdmission::Delivered
        ));
        assert!(matches!(
            writes.deliver(&shared, backend.clone(), execute(1, "first")),
            DeliveryAdmission::Delivered
        ));
        let terminal = line("first", json!({"output":"wrote file"}));
        assert!(writes.take_terminal(other, &terminal).is_none());
        assert!(writes
            .take_terminal(native, &line("unrelated", json!({"output":"wrote file"})))
            .is_none());
        let (entry, terminal_outcome) = writes.take_terminal(native, &terminal).unwrap();
        assert_eq!(entry.route.owner, owner);
        assert_eq!(entry.scope.invocation["run_id"], "original-run");
        assert_eq!(
            terminal_outcome,
            PreparedTerminal::Success("wrote file".into())
        );
        assert!(writes.take_terminal(native, &terminal).is_none());
        assert!(matches!(
            writes.deliver(&shared, backend.clone(), execute(1, "first")),
            DeliveryAdmission::InvalidRequest
        ));
        assert!(matches!(
            writes.prepare(&shared, backend.clone(), prepare("second")),
            DeliveryAdmission::Delivered
        ));
        assert!(matches!(
            writes.deliver(&shared, backend.clone(), execute(2, "second")),
            DeliveryAdmission::Delivered
        ));
        let ambiguous = line(
            "second",
            json!({"output":"wrote file","error":"sync failed"}),
        );
        assert_eq!(
            writes.take_terminal(native, &ambiguous).unwrap().1,
            PreparedTerminal::Unknown
        );
        assert!(writes
            .take_terminal(native, &line("second", json!({"output":"wrote file"})))
            .is_none());
        assert!(matches!(
            writes.prepare(&shared, backend.clone(), prepare("owner-replaced")),
            DeliveryAdmission::Delivered
        ));
        broker.force_close(owner);
        let (_, transport) = make_transport();
        broker.attach_managed_transport(transport, mag, false);
        assert!(matches!(
            writes.deliver(&shared, backend.clone(), execute(3, "owner-replaced")),
            DeliveryAdmission::NotAdmitted { .. }
        ));
        assert!(matches!(
            writes.prepare(&shared, backend.clone(), prepare("backend-replaced")),
            DeliveryAdmission::Delivered
        ));
        broker.force_close(native);
        let (_, transport) = make_transport();
        let (replacement, _) = broker.attach_managed_transport(transport, backend.clone(), false);
        assert!(matches!(
            writes.deliver(&shared, backend, execute(4, "backend-replaced")),
            DeliveryAdmission::NotAdmitted { .. }
        ));
        assert!(writes
            .take_terminal(
                replacement,
                &line("backend-replaced", json!({"output":"wrote file"}))
            )
            .is_none());
    }

    #[tokio::test]
    async fn prepared_write_live_recognition_is_broader_than_positive_ack() {
        let shared = shared_state();
        let mut broker = Broker::new_detached(Arc::clone(&shared));
        let (mut native, transport) = make_transport();
        let (backend, _) = broker.attach_managed_transport(transport, pn("basic-tools"), false);
        let (_mag, transport) = make_transport();
        let (owner, _) = broker.attach_managed_transport(transport, pn("mag"), false);
        let (_other, transport) = make_transport();
        let (other, _) = broker.attach_managed_transport(transport, pn("other"), false);
        for (strict, cut_off) in [(false, false), (true, false), (true, true)] {
            let mut writes = PreparedWrites::default();
            let prepare = serde_json::from_value(json!({
                "assessment":"file-assessment/one", "args":{}, "cwd":"/"
            }))
            .unwrap();
            let execute = serde_json::from_value(json!({
                "sequence":1,"subscribed":true,"assessment":"file-assessment/one","handle":"fixture",
                "invocation":{"capability_id":"one","actor_id":"actor","run_id":"run"}, "args":{}
            })).unwrap();
            assert!(matches!(
                writes.prepare(&shared, pn("basic-tools"), prepare),
                DeliveryAdmission::Delivered
            ));
            assert!(matches!(
                writes.deliver(&shared, pn("basic-tools"), execute),
                DeliveryAdmission::Delivered
            ));
            assert!(recv_line(&mut native)
                .await
                .unwrap()
                .contains("basic-tools.write.prepare"));
            assert!(recv_line(&mut native)
                .await
                .unwrap()
                .contains("basic-tools.write.execute"));
            let line = |source, body: Value| {
                Envelope::event(
                    pn(source),
                    Timestamp::now(),
                    body.as_object().unwrap().clone(),
                )
                .to_line()
            };
            let terminal = json!({
                "kind":"basic-tools.write.result", "id":"file-assessment/one", "output":"wrote file"
            });
            writes.observe(
                backend,
                &PluginOutgoing::event(terminal.as_object().unwrap().clone()).to_line(),
            );
            assert_eq!(
                writes.pending.values().next().unwrap().ready.as_deref(),
                Some("wrote file")
            );
            let (source, name) = if strict {
                ("basic-tools", "write_file")
            } else {
                ("tool-source", "generic")
            };
            let result = format!(
                "{}\n",
                line(
                    source,
                    json!({
                        "kind":"tool.result","id":"one","name":name,"output":"wrote file"
                    })
                )
            );
            let ack = |output: &str| write_drain::LiveAccepted {
                assessment: "file-assessment/one".into(),
                capability_id: "one".into(),
                output: output.into(),
            };
            writes.offer_live_delivery(other, &result);
            writes.acknowledge_live(&shared, owner, ack("wrote file"));
            assert_eq!(writes.pending.len(), 1, "not offered to the pinned owner");
            assert!(!writes.incomplete);
            writes.offer_live_delivery(owner, &result);
            if strict {
                assert_eq!(writes.pending.len(), 1, "enqueue is not an ACK");
                writes.acknowledge_live(&shared, other, ack("wrote file"));
                writes.acknowledge_live(&shared, owner, ack("different"));
                assert_eq!(
                    writes.pending.len(),
                    1,
                    "ACK must match the pinned owner and output"
                );
            }
            if cut_off {
                let mut cutoff = PreparedWrites {
                    pending: std::mem::take(&mut writes.pending),
                    ..PreparedWrites::default()
                };
                let deadline = write_drain::Deadline::after(Duration::from_secs(2));
                cutoff.begin_drain(deadline);
                assert!(cutoff.incomplete);
                assert!(!cutoff.holds(owner));
                assert!(!cutoff.holds(backend));
                cutoff.acknowledge_live(&shared, owner, ack("wrote file"));
                cutoff.forward_ready(&shared);
                assert!(cutoff.incomplete, "no acceptance inferred at cutoff");
                assert!(cutoff.offered.is_empty(), "no private redelivery");
                continue;
            }
            writes.acknowledge_live(&shared, owner, ack("wrote file"));
            assert!(writes.pending.is_empty());
            assert_eq!(
                writes.incomplete, !strict,
                "ordinary consumption cannot verify settlement"
            );
            writes.draining_until = write_drain::Deadline::after(Duration::from_secs(2));
            writes.forward_ready(&shared);
            assert!(writes.offered.is_empty(), "no private redelivery");
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn prepared_write_drain_closes_only_after_the_pinned_terminal_and_ack() {
        tokio::time::timeout(Duration::from_secs(5), async {
            enum End {
                Ack,
                NativeEof,
                MagEof,
                Ambiguous,
                ArtifactFailure,
            }
            for (terminal_before_cutoff, end) in [
                (true, End::Ack), (false, End::Ack), (false, End::NativeEof),
                (false, End::MagEof), (true, End::Ambiguous), (false, End::ArtifactFailure),
            ] {
                let shared = shared_state();
                let mut broker = Broker::new_detached(Arc::clone(&shared));
                let (mut executor_peer, transport) = make_transport();
                let (connection, writer) = broker.attach_managed_transport(transport, pn("config"), true);
                lock_shared(&shared).remove_writer(&pn("config"), connection);
                let (mut native, transport) = make_transport();
                let (backend, _) = broker.attach_managed_transport(transport, pn("basic-tools"), false);
                let (mut mag, transport) = make_transport();
                let (owner, _) = broker.attach_managed_transport(transport, pn("mag"), false);
                let (mut other, transport) = make_transport();
                let (other_id, _) = broker.attach_managed_transport(transport, pn("other"), false);
                let mut runtime = ConfigRuntime::default();
                let prepare: PrepareWrite = serde_json::from_value(json!({
                    "assessment":"file-assessment/one", "args":{}, "cwd":"/"
                })).unwrap();
                let mut invocation = json!({"capability_id":"one","actor_id":"actor","run_id":"run"});
                if matches!(end, End::ArtifactFailure) {
                    invocation["session_id"] = json!("session");
                    invocation["conversation_id"] = json!("chat");
                    invocation["tool_slot"] = json!({"firing_id":"firing", "index":1});
                }
                let execute: PreparedExecute = serde_json::from_value(json!({
                    "sequence":1, "subscribed":true, "assessment":"file-assessment/one", "handle":"fixture",
                    "invocation": invocation, "args":{}
                })).unwrap();
                assert!(matches!(runtime.prepared_writes.prepare(&shared, pn("basic-tools"), prepare), DeliveryAdmission::Delivered));
                assert!(matches!(runtime.prepared_writes.deliver(&shared, pn("basic-tools"), execute), DeliveryAdmission::Delivered));
                assert!(recv_line(&mut native).await.unwrap().contains("basic-tools.write.prepare"));
                assert!(recv_line(&mut native).await.unwrap().contains("basic-tools.write.execute"));
                broker.executor = Some(OwnedExecutor {
                    local_spawn_unproven: false,
                    connection, writer, outcome: None, last_append_id: None,
                    shutdown: VoluntaryShutdown::Unrequested, config_runtime: Some(runtime),
                    replay: Some(ExecutorReplay { through:0, sent:0, marker_sent:true, in_flight:None, input:VecDeque::new(),input_bytes:0 }),
                });
                let inbound = |body: Value| ConnectionInbound::Line(PluginOutgoing::event(body.as_object().unwrap().clone()).to_line());
                let terminal = || inbound(json!({"kind":"basic-tools.write.result","id":"file-assessment/one","output":"wrote file"}));
                if matches!(end, End::Ambiguous) {
                    let failure = inbound(json!({"kind":"basic-tools.write.result",
                        "id":"file-assessment/one","error":"sync failed"}));
                    broker.dispatch_inbound_batch(Some((backend, failure)), 0);
                } else if terminal_before_cutoff {
                    broker.dispatch_inbound_batch(Some((backend, terminal())), 0);
                }
                assert!(broker.accept_shutdown(ShutdownSignal::Executor {
                    finalize_session: false,
                connection, request_id: NonZeroU64::MIN,
                    request: ShutdownRequest { code:0, reason:"test".into(), grace_ms:4000 },
                }).is_some());
                assert!(matches!(ShutdownResponse::decode(&recv_line(&mut executor_peer).await.unwrap()).unwrap().admission, ShutdownAdmission::AcceptedDrainingActions));
                broker.begin_shutdown();
                assert_eq!(recv_line(&mut other).await, None);
                let assert_incomplete = |broker: &mut Broker| {
                    broker.pump_replay();
                    let owned = broker.executor.as_ref().unwrap();
                    assert!(owned.config_runtime.as_ref().unwrap().drain_incomplete());
                    assert!(matches!(owned.shutdown, VoluntaryShutdown::Awaiting {
                        actions:ActionDrain::Waiting { .. }, ..
                    }));
                    assert!(owned.replay.as_ref().unwrap().in_flight.is_none());
                    assert!(lock_shared(&broker.shared).event_log.is_empty());
                };
                if matches!(end, End::Ambiguous) {
                    assert_incomplete(&mut broker);
                    continue;
                }
                if matches!(end, End::NativeEof) {
                    broker.handle_reader_closed(backend, ReaderEnd::Eof).await;
                    assert_incomplete(&mut broker);
                    continue;
                }
                assert!(!broker.conns_by_id[&owner].closing);
                assert_eq!(broker.conns_by_id[&backend].closing, terminal_before_cutoff);
                broker.dispatch_inbound_batch(Some((other_id, terminal())), 0);
                if !terminal_before_cutoff {
                    broker.close_unneeded_drain_writers();
                    assert!(!broker.conns_by_id[&backend].closing);
                    broker.dispatch_inbound_batch(Some((backend, terminal())), 0);
                }
                broker.close_unneeded_drain_writers();
                assert_eq!(recv_line(&mut native).await, None, "no second native call");
                let env = Envelope::parse_line(&recv_line(&mut mag).await.unwrap()).unwrap();
                let Body::Event(body) = env.body else { panic!("expected private terminal") };
                let receipt = write_drain::Terminal::decode(env.from.as_str(), &body).unwrap();
                assert_eq!(receipt.output, "wrote file");
                assert_eq!(receipt.invocation["run_id"], "run");
                if matches!(end, End::MagEof) {
                    // Without recording acknowledgement this slot remains
                    // unresolved, even if the native terminal was received.
                    broker.pump_replay();
                    assert!(broker.executor.as_ref().unwrap().replay.as_ref().unwrap().in_flight.is_none());
                    broker.handle_reader_closed(owner, ReaderEnd::Eof).await;
                    assert_incomplete(&mut broker);
                    continue;
                }
                if matches!(end, End::ArtifactFailure) {
                    broker.dispatch_inbound_batch(Some((owner, inbound(json!({
                        "kind":write_drain::RECORDED,"sequence":1,"assessment":"file-assessment/one",
                        "diagnostic":{"kind":"mag.diagnostic","run_id":"run","from":"actor",
                            "observation_seq":1,"at_ms":1,"diagnostic":{"kind":"unused_tool_results",
                            "reason":"prepared_write_cutoff","firing_id":"firing","slots":[{
                                "index":1,"id":"one","conversation_id":"chat","name":"write_file",
                                "status":"ok","artifact_error":"unavailable"
                            }]}}
                    })))), 0);
                    assert_incomplete(&mut broker);
                    continue;
                }
                let ack = |seq| inbound(json!({"kind":write_drain::RECORDED,"sequence":seq,"assessment":"file-assessment/one",
                    "diagnostic":{"kind":"mag.diagnostic","run_id":"run","from":"actor","diagnostic":{"reason":"prepared_write_cutoff"}}}));
                broker.dispatch_inbound_batch(Some((backend, terminal())), 0);
                broker.dispatch_inbound_batch(Some((other_id, ack(1))), 0);
                broker.dispatch_inbound_batch(Some((owner, ack(2))), 0);
                broker.close_unneeded_drain_writers();
                assert!(!broker.conns_by_id[&owner].closing, "neither wrong peer nor wrong sequence may settle ownership");
                broker.dispatch_inbound_batch(Some((owner, ack(1))), 0);
                broker.dispatch_inbound_batch(Some((owner, ack(1))), 0);
                broker.close_unneeded_drain_writers();
                assert_eq!(recv_line(&mut mag).await, None, "one terminal only");
                assert!(lock_shared(&shared).event_log.is_empty(), "owner ACK alone does not append or complete the run");
                broker.pump_replay();
                let end = recv_line(&mut executor_peer).await.unwrap();
                assert!(matches!(ActionDrainFrame::decode(&end), Some(ActionDrainFrame::End { through:0, .. })));
            }
        }).await.unwrap();
    }

    #[tokio::test]
    async fn registered_action_dispatch_binds_the_writer_connection() {
        registered_action_dispatch(false).await;
    }

    #[tokio::test]
    async fn registered_action_dispatch_keeps_confirmed_results_when_another_is_lost() {
        registered_action_dispatch(true).await;
    }

    async fn registered_action_dispatch(lose_third: bool) {
        let shared = shared_state();
        let mut broker = Broker::new_detached(Arc::clone(&shared));
        let (mut owner, transport) = make_transport();
        let (connection, writer) = broker.attach_managed_transport(transport, pn("config"), true);
        lock_shared(&shared).remove_writer(&pn("config"), connection);
        broker.executor = Some(OwnedExecutor {
            local_spawn_unproven: false,
            connection,
            writer,
            outcome: None,
            shutdown: VoluntaryShutdown::Unrequested,
            last_append_id: None,
            config_runtime: Some(ConfigRuntime::default()),
            replay: Some(ExecutorReplay {
                through: 0,
                sent: 0,
                marker_sent: true,
                in_flight: None,
                input: VecDeque::new(),
                input_bytes: 0,
            }),
        });
        fn slots(broker: &Broker) -> &Vec<RegisteredAction> {
            &broker
                .executor
                .as_ref()
                .unwrap()
                .config_runtime
                .as_ref()
                .unwrap()
                .actions
                .pending
        }
        // Lua's declared expectation; the broker never parses the payload.
        let scope = |n| -> SettlementScope {
            serde_json::from_value(serde_json::json!({
                "owner": "actions", "id": format!("native-action-{n}"),
                "matches": [
                    {"pointer": "/kind", "value": "capability.result"},
                    {"pointer": "/id", "value": format!("native-action-{n}")},
                ],
            }))
            .unwrap()
        };
        fn slot(broker: &Broker, n: u64) -> &RegisteredAction {
            let id = format!("native-action-{n}");
            slots(broker)
                .iter()
                .find(|entry| serde_json::json!(entry.scope.id) == id)
                .unwrap()
        }
        let request = |wire_id, native, body_id| DeliveryRequest {
            request_id: NonZeroU64::new(wire_id).unwrap(),
            target: "peer".into(),
            delivery: DirectedDelivery::Registered {
                settlement: scope(native),
                payload: Envelope::event(
                    pn("untrusted-payload-name"),
                    Timestamp::now(),
                    serde_json::Map::from_iter([
                        ("kind".into(), "peer.capability.invoke".into()),
                        ("id".into(), format!("native-action-{body_id}").into()),
                    ]),
                )
                .to_line(),
            },
        };
        let submit = |broker: &mut Broker, request: DeliveryRequest| {
            broker.handle_executor_runtime(
                connection,
                request.request_id,
                &request.encode().unwrap(),
                DELIVER,
            );
        };
        async fn receipt(peer: &mut MockPlugin) -> DeliveryAdmission {
            let line = tokio::time::timeout(Duration::from_secs(2), recv_line(peer))
                .await
                .unwrap()
                .unwrap();
            DeliveryResponse::decode(&line).unwrap().admission
        }
        submit(&mut broker, request(1, 1, 1));
        assert!(matches!(
            receipt(&mut owner).await,
            DeliveryAdmission::NotAdmitted {
                error: AdmissionError::Unavailable(_)
            }
        ));
        assert!(slots(&broker).is_empty());

        let (mut old, transport) = make_transport();
        let (original, _) = broker.attach_managed_transport(transport, pn("peer"), false);
        // A registration without predicates could match any reply.
        let mut unmatched = request(2, 1, 1);
        if let DirectedDelivery::Registered { settlement, .. } = &mut unmatched.delivery {
            settlement.matches.clear();
        }
        submit(&mut broker, unmatched);
        assert!(matches!(
            receipt(&mut owner).await,
            DeliveryAdmission::InvalidRequest
        ));
        assert!(slots(&broker).is_empty());
        submit(&mut broker, request(3, 1, 1));
        assert!(matches!(
            receipt(&mut owner).await,
            DeliveryAdmission::Delivered
        ));
        assert_eq!(slot(&broker, 1).peer, original);
        assert!(slot(&broker, 1).scope == scope(1));
        let line = tokio::time::timeout(Duration::from_secs(2), recv_line(&mut old))
            .await
            .unwrap()
            .unwrap();
        assert!(line.contains("native-action-1"));
        submit(&mut broker, request(4, 1, 1));
        assert!(matches!(
            receipt(&mut owner).await,
            DeliveryAdmission::NotAdmitted {
                error: AdmissionError::ActionRegistrationRefused
            }
        ));
        broker.handle_reader_closed(original, ReaderEnd::Eof).await;
        assert!(slots(&broker).is_empty());
        assert_eq!(
            recv_line(&mut old).await,
            None,
            "no duplicate native invocation"
        );

        // A new registration binds the replacement connection, never the old one.
        let (_new, transport) = make_transport();
        let (replacement, _) = broker.attach_managed_transport(transport, pn("peer"), false);
        submit(&mut broker, request(6, 2, 2));
        assert!(matches!(
            receipt(&mut owner).await,
            DeliveryAdmission::Delivered
        ));
        assert_eq!(slot(&broker, 2).peer, replacement);
        submit(
            &mut broker,
            DeliveryRequest {
                request_id: NonZeroU64::new(7).unwrap(),
                target: "peer".into(),
                delivery: DirectedDelivery::Retire { id: scope(2).id },
            },
        );
        assert!(matches!(
            receipt(&mut owner).await,
            DeliveryAdmission::Delivered
        ));
        assert!(slots(&broker).is_empty());

        let (sender, receiver) = mpsc::unbounded_channel();
        drop(receiver);
        lock_shared(&shared).conns.insert(
            pn("peer"),
            ConnectedWriter {
                connection: replacement,
                sender,
            },
        );
        submit(&mut broker, request(8, 3, 3));
        assert!(matches!(
            receipt(&mut owner).await,
            DeliveryAdmission::NotAdmitted {
                error: AdmissionError::WriterClosed(_)
            }
        ));
        assert!(
            slots(&broker).is_empty(),
            "enqueue refusal must roll back registration"
        );

        let (mut original_peer, transport) = make_transport();
        let (original, _) = broker.attach_managed_transport(transport, pn("peer"), false);
        let mut opted_in = request(9, 4, 4);
        if let DirectedDelivery::Registered { settlement, .. } = &mut opted_in.delivery {
            settlement.drain = true;
        }
        submit(&mut broker, opted_in);
        assert!(matches!(
            receipt(&mut owner).await,
            DeliveryAdmission::Delivered
        ));
        assert!(recv_line(&mut original_peer)
            .await
            .unwrap()
            .contains("native-action-4"));
        let mut second = request(10, 5, 5);
        if let DirectedDelivery::Registered { settlement, .. } = &mut second.delivery {
            settlement.drain = true;
        }
        submit(&mut broker, second);
        assert!(matches!(
            receipt(&mut owner).await,
            DeliveryAdmission::Delivered
        ));
        assert!(recv_line(&mut original_peer)
            .await
            .unwrap()
            .contains("native-action-5"));
        if lose_third {
            let mut third = request(11, 6, 6);
            if let DirectedDelivery::Registered { settlement, .. } = &mut third.delivery {
                settlement.drain = true;
            }
            submit(&mut broker, third);
            assert!(matches!(
                receipt(&mut owner).await,
                DeliveryAdmission::Delivered
            ));
            assert!(recv_line(&mut original_peer)
                .await
                .unwrap()
                .contains("native-action-6"));
        }
        let (_replacement_peer, transport) = make_transport();
        let (replacement, _) = broker.attach_managed_transport(transport, pn("peer"), false);
        assert_ne!(original, replacement);
        assert!(broker
            .accept_shutdown(ShutdownSignal::Executor {
                finalize_session: true,
                connection,
                request_id: NonZeroU64::new(10).unwrap(),
                request: ShutdownRequest {
                    code: 0,
                    reason: "test".into(),
                    grace_ms: 2000
                },
            })
            .is_some());
        let admission = tokio::time::timeout(Duration::from_secs(2), recv_line(&mut owner))
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            ShutdownResponse::decode(&admission).unwrap().admission,
            ShutdownAdmission::AcceptedDrainingActions
        ));
        submit(&mut broker, request(11, 6, 6));
        assert_eq!(
            slots(&broker).len(),
            2 + usize::from(lose_third),
            "cutoff must refuse fresh invocations"
        );
        let terminal_line = |id: &str, output: &str| {
            PluginOutgoing::event(
                json!({ "kind": "capability.result", "id": id, "output": output })
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .to_line()
        };
        let terminal = |id: &str, output: &str| ConnectionInbound::Line(terminal_line(id, output));
        broker.dispatch_inbound_batch(
            Some((replacement, terminal("native-action-4", "wrong connection"))),
            0,
        );
        broker.pump_replay();
        assert_eq!(slots(&broker).len(), 2 + usize::from(lose_third));
        broker.dispatch_inbound_batch(Some((original, terminal("native-action-4", "actual"))), 0);
        broker.pump_replay();
        let line = tokio::time::timeout(Duration::from_secs(2), recv_line(&mut owner))
            .await
            .unwrap()
            .unwrap();
        match ActionDrainFrame::decode(&line).unwrap() {
            ActionDrainFrame::Captured {
                owner,
                id,
                peer,
                line,
            } => {
                assert_eq!(owner, pn("actions"));
                assert!(id == scope(4).id);
                assert_eq!(peer, pn("peer"));
                assert_eq!(line, terminal_line("native-action-4", "actual"));
            }
            _ => panic!("expected a captured reply"),
        }
        assert_eq!(slots(&broker).len(), 1 + usize::from(lose_third));
        // This fixture drives the broker without its select loop. Retire the
        // tracked write as that loop would before pumping the next terminal.
        let replay = broker.executor.as_mut().unwrap().replay.as_mut().unwrap();
        replay.in_flight.take().unwrap().flushed.await.unwrap();
        // Lua's own row for the first reply; the second is stored verbatim.
        let lua_row = Envelope::event(
            pn("actions"),
            Timestamp::now(),
            json!({"kind": "action.result", "id": "logical", "output": "actual"})
                .as_object()
                .unwrap()
                .clone(),
        )
        .to_line();
        let settle = |receipt, shutdown, native, extra: Value| {
            let mut decision = json!({
                "shutdown_id": shutdown, "subject": {"settlement": native}, "record": true,
            });
            if native == "native-action-4" {
                decision["row"] = json!(lua_row);
            }
            if !extra.is_null() {
                decision["outcome"] = extra;
            }
            ConnectionInbound::Line(
                PluginOutgoing::event(
                    json!({
                        "kind": ACTION_SETTLE, "request_id": receipt, "settlement": decision,
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                )
                .to_line(),
            )
        };
        for (sender, frame) in [
            (replacement, settle(1, 10, "native-action-4", Value::Null)),
            (connection, settle(1, 9, "native-action-4", Value::Null)),
            (connection, settle(1, 10, "native-action-3", Value::Null)),
            (
                connection,
                settle(1, 10, "native-action-4", json!("invented")),
            ),
        ] {
            broker.dispatch_inbound_batch(Some((sender, frame)), 0);
        }
        assert!(lock_shared(&shared).event_log.is_empty());
        broker.dispatch_inbound_batch(
            Some((connection, settle(1, 10, "native-action-4", Value::Null))),
            0,
        );
        let receipt = tokio::time::timeout(Duration::from_secs(2), recv_line(&mut owner))
            .await
            .unwrap()
            .unwrap();
        let receipt = serde_json::from_str::<Value>(&receipt).unwrap();
        let range = &receipt["body"]["outcome"]["range"];
        assert_eq!(range["after"], 0);
        assert_eq!(range["through"], 1);
        assert_eq!(range["rows"][0]["position"], 1);
        let row = range["rows"][0]["entry"].clone();
        let stored = serde_json::from_value::<LogEntry>(row).unwrap();
        assert_eq!(stored, lock_shared(&shared).event_log[0]);
        assert_eq!(stored.payload, lua_row, "Lua's row is stored as authored");
        broker.dispatch_inbound_batch(
            Some((connection, settle(2, 10, "native-action-4", Value::Null))),
            0,
        );
        assert_eq!(lock_shared(&shared).event_log.len(), 1);

        broker
            .handle_exit(replacement, ExitOutcome::CleanExit)
            .await;
        broker.account_exit(replacement).await;
        broker.handle_exit(original, ExitOutcome::CleanExit).await;
        broker.dispatch_inbound_batch(Some((original, terminal("native-action-5", "second"))), 0);
        broker.handle_reader_closed(original, ReaderEnd::Eof).await;
        // A second authenticated result arrived while receipt 1 was waiting
        // for its consumption proof. EOF must not erase the captured result.
        assert_eq!(lock_shared(&shared).event_log.len(), 2);
        assert!(matches!(
            broker.executor.as_ref().unwrap().shutdown,
            VoluntaryShutdown::Awaiting {
                actions: ActionDrain::AwaitingReceiptConsumption(_),
                ..
            }
        ));
        broker.pump_replay();
        assert!(broker
            .executor
            .as_ref()
            .unwrap()
            .replay
            .as_ref()
            .unwrap()
            .in_flight
            .is_none());
        broker.confirm_drain_receipt_consumed(
            connection,
            NonZeroU64::new(2).unwrap(),
            NonZeroU64::new(10).unwrap(),
            NonZeroU64::MIN,
        );
        let consumed: Value = serde_json::from_str(&recv_line(&mut owner).await.unwrap()).unwrap();
        assert_eq!(
            consumed["body"]["outcome"]["kind"],
            "drain_receipt_consumed"
        );
        broker.pump_replay();
        assert!(matches!(
            ActionDrainFrame::decode(
                &tokio::time::timeout(Duration::from_secs(2), recv_line(&mut owner))
                    .await
                    .unwrap()
                    .unwrap()
            ),
            Some(ActionDrainFrame::Captured { .. })
        ));
        broker.dispatch_inbound_batch(
            Some((connection, settle(3, 10, "native-action-5", Value::Null))),
            0,
        );
        let line = tokio::time::timeout(Duration::from_secs(2), recv_line(&mut owner))
            .await
            .unwrap()
            .unwrap();
        let env: Value = serde_json::from_str(&line).unwrap();
        let mut range: super::super::executor_append::DrainRange =
            serde_json::from_value(env["body"]["outcome"]["range"].clone()).unwrap();
        assert!(range.follows(1));
        assert_eq!(range.through.get(), 3);
        let guard = lock_shared(&shared);
        assert_eq!(range.rows[0].entry, guard.event_log[1]);
        assert!(range.rows[0]
            .entry
            .payload
            .contains("engine.plugin_process_terminated"));
        assert_eq!(range.rows[1].entry, guard.event_log[2]);
        // Verbatim: the captured reply under the peer's own stamp.
        let verbatim = Envelope::parse_line(&range.rows[1].entry.payload).unwrap();
        assert_eq!(verbatim.from, pn("peer"));
        let Body::Event(body) = verbatim.body else {
            panic!("expected the captured event")
        };
        assert_eq!(
            Value::Object(body),
            json!({"kind": "capability.result", "id": "native-action-5", "output": "second"})
        );
        range.rows.remove(0);
        assert!(!range.follows(1), "a receipt cannot skip the exit fact");
        drop(guard);
        let replay = broker.executor.as_mut().unwrap().replay.as_mut().unwrap();
        replay.in_flight.take().unwrap().flushed.await.unwrap();
        broker.confirm_drain_receipt_consumed(
            connection,
            NonZeroU64::new(4).unwrap(),
            NonZeroU64::new(10).unwrap(),
            range.through,
        );
        let consumed: Value = serde_json::from_str(&recv_line(&mut owner).await.unwrap()).unwrap();
        assert_eq!(
            consumed["body"]["outcome"]["kind"],
            "drain_receipt_consumed"
        );
        broker.pump_replay();
        if lose_third {
            let owned = broker.executor.as_ref().unwrap();
            assert!(owned.config_runtime.as_ref().unwrap().drain_incomplete());
            assert!(owned.replay.as_ref().unwrap().in_flight.is_none());
            assert!(matches!(
                owned.shutdown,
                VoluntaryShutdown::Awaiting {
                    actions: ActionDrain::Waiting { receipt_through: 3 },
                    ..
                }
            ));
        } else {
            let frame = tokio::time::timeout(Duration::from_secs(2), recv_line(&mut owner))
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(
                ActionDrainFrame::decode(&frame),
                Some(ActionDrainFrame::FinalizeSession { after: 3, .. })
            ));
        }
        assert_eq!(lock_shared(&shared).event_log.len(), 3);
    }

    #[test]
    fn admission_precedes_publication_and_batch_enqueue() {
        use crate::ncp::connection::MAX_LINE_BYTES;
        let shared = shared_state();
        let ops = BrokerOps::new(Arc::clone(&shared));
        let (tx, mut rx) = mpsc::unbounded_channel();
        lock_shared(&shared).conns.insert(
            pn("peer"),
            ConnectedWriter {
                connection: ConnectionId::next(),
                sender: tx,
            },
        );
        assert!(ops
            .send(SendTarget::Broadcast, "first\nsecond".into())
            .is_err());
        assert!(ops
            .send(SendTarget::Broadcast, "x".repeat(MAX_LINE_BYTES))
            .is_err());
        assert!(lock_shared(&shared).event_log.is_empty());
        ops.send(SendTarget::Broadcast, "Ж\\n\n".into()).unwrap();
        assert_eq!(lock_shared(&shared).event_log[0].payload, "Ж\\n");
        for bad in ["bad\nmember".into(), "x".repeat(MAX_LINE_BYTES)] {
            assert!(ops
                .deliver_batch(pn("peer"), vec!["good".into(), bad])
                .is_err());
            assert!(
                rx.try_recv().is_err(),
                "no member of a rejected batch may enqueue"
            );
        }
        let exact = "x".repeat(MAX_LINE_BYTES - 1);
        ops.deliver(pn("peer"), exact).unwrap();
        assert!(
            matches!(rx.try_recv().unwrap(), ConnectionOutbound::Send(line) if line.len() == MAX_LINE_BYTES)
        );
        drop(rx);
        assert!(matches!(
            ops.deliver(pn("peer"), "x".into()),
            Err(AdmissionError::WriterClosed(_))
        ));
        assert!(matches!(
            ops.deliver(pn("missing"), "x".into()),
            Err(AdmissionError::Unavailable(_))
        ));
    }

    #[test]
    fn lua_admission_errors_have_a_stable_classifier() {
        let shared = shared_state();
        let host = build_host(&shared, "function dispatch(c) end");
        host.exec_str(
            "test",
            r#"
            local ok, err = pcall(nefor.engine.send, "a\nb")
            assert(not ok)
            assert(nefor.engine.error_kind(err) == "invalid_framing")
            local ok2, err2 = pcall(nefor.engine.deliver, "absent", "valid")
            assert(not ok2)
            assert(nefor.engine.error_kind(err2) == "unavailable")
        "#,
        )
        .unwrap();
        assert!(lock_shared(&shared).event_log.is_empty());
    }

    #[test]
    fn lua_try_send_returns_admission_errors_without_publishing() {
        let shared = shared_state();
        let host = build_host(
            &shared,
            "function dispatch(current) dispatched = current end",
        );
        host.exec_str(
            "reject.lua",
            r#"
            local ok, err = nefor.engine.try_send("a\nb", "peer")
            assert(ok == nil and type(err) == "table")
            assert(err.code == "invalid_framing")
            assert(err.message == "invalid_framing: embedded LF")

            ok, err = nefor.engine.try_send(string.rep("x", 16777216))
            assert(ok == nil and type(err) == "table")
            assert(err.code == "frame_too_large")
            assert(err.message == "frame_too_large: 16777217 wire bytes exceeds 16777216")
        "#,
        )
        .unwrap();
        assert!(lock_shared(&shared).event_log.is_empty());

        host.exec_str(
            "publish.lua",
            r#"
            local function publish(payload, target)
                nefor.engine.send(payload, target)
                local ok, err = nefor.engine.try_send(payload, target)
                assert(ok == true and err == nil)
            end
            publish("targeted\n", "peer")
            publish("broadcast\n")
        "#,
        )
        .unwrap();
        let lua = host.lua().clone();
        let mut broker = Broker::new(shared, host);
        broker.drain_pending_dispatch();
        lua.load(
            r#"
            assert(#dispatched == 4)
            for i, entry in ipairs(dispatched) do
                assert(entry.origin == "step")
                if i <= 2 then
                    assert(entry.payload == "targeted" and entry.target == "peer")
                else
                    assert(entry.payload == "broadcast" and entry.target == nil)
                end
            end
        "#,
        )
        .set_name("check.lua")
        .exec()
        .unwrap();
    }

    #[tokio::test]
    async fn overflow_reports_a_transport_failure_to_composition() {
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            function dispatch(log)
                local entry = log[#log]
                if entry.origin ~= "engine" then return end
                local env = nefor.json.decode(entry.payload)
                if env.body.plugin == "slow" then
                    nefor.engine.deliver("observer", entry.payload)
                end
            end
            "#,
        );
        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (slow, transport) = make_transport_buf(1);
        broker.attach_transport(transport, pn("slow"));
        let (mut observer, transport) = make_transport();
        broker.attach_transport(transport, pn("observer"));
        let ops = BrokerOps::new(Arc::clone(&shared));
        // Preload before the current-thread runtime can poll the writer.
        for _ in 0..=DEFAULT_QUEUE_CAPACITY {
            ops.deliver(pn("slow"), "payload".into()).unwrap();
        }
        let shutdown = broker.shutdown_handle();
        let run = tokio::spawn(broker.run());
        let line = tokio::time::timeout(Duration::from_secs(3), recv_line(&mut observer))
            .await
            .expect("composition did not report overflow")
            .expect("observer disconnected before the report");
        let report: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(report["body"]["kind"], "engine.plugin_transport_failed");
        assert_eq!(report["body"]["plugin"], "slow");
        assert_eq!(report["body"]["phase"], "write");
        assert_eq!(report["body"]["reason"]["kind"], "queue_overflow");
        assert!(matches!(
            ops.deliver(pn("slow"), "after failure".into()),
            Err(AdmissionError::Unavailable(_))
        ));
        ops.deliver(pn("observer"), "still connected".into())
            .unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(3), recv_line(&mut observer))
                .await
                .unwrap()
                .as_deref(),
            Some("still connected")
        );
        drop(slow);
        shutdown.shutdown(0).await;
        run.await.unwrap();
    }

    #[tokio::test]
    async fn accepted_terminal_reaches_composition_before_writer_failure() {
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            local runs = { finished = "pending", unsettled = "pending" }
            function invoke_from_plugin(source, line)
                local body = nefor.json.decode(line).body
                if source == "mag" and body.kind == "mag.run_result" then
                    nefor.engine.send(line)
                elseif source == "peer" then
                    nefor.engine.send(line)
                end
            end
            local cursor = 0
            function dispatch(log)
                for i = cursor + 1, #log do
                    local entry = log[i]
                    local body = nefor.json.decode(entry.payload).body
                    if body.kind == "mag.run_result" and runs[body.run_id] == "pending" then
                        runs[body.run_id] = body.status
                    elseif entry.origin == "engine" and body.kind == "engine.plugin_transport_failed" then
                        for id, status in pairs(runs) do
                            if status == "pending" then runs[id] = "unknown" end
                        end
                        nefor.engine.send(nefor.json.encode({body = {kind = "observed", runs = runs}}))
                    end
                    cursor = i
                end
            end
            "#,
        );
        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (mut mag, transport) = make_transport();
        let id = broker.attach_transport(transport, pn("mag"));
        let (mut peer, transport, peer_exit) = make_transport_with_exit();
        broker.attach_transport(transport, pn("peer"));

        let terminal = r#"{"type":"event","body":{"kind":"mag.run_result","run_id":"finished","status":"completed","duration_ms":1}}"#;
        let normal = r#"{"type":"event","body":{"kind":"peer.final"}}"#;
        send_line(&mut mag, terminal).await;
        send_line(&mut peer, normal).await;
        let ops = BrokerOps::new(Arc::clone(&shared));
        for _ in 0..=DEFAULT_QUEUE_CAPACITY {
            ops.deliver(pn("mag"), "payload".into()).unwrap();
        }
        tokio::time::timeout(Duration::from_secs(3), async {
            while broker.inbound_rx.len() < 2 || broker.writer_rx.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("both reader lines and the writer fault must be queued");

        // Take the writer arm first, without depending on select ordering.
        assert_eq!(broker.writer_rx.try_recv().unwrap(), id);
        assert!(broker.settle_writer_failure(id).await);
        peer.writer.shutdown().await.unwrap();
        peer_exit.send(ExitOutcome::CleanExit).unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(3), broker.run())
                .await
                .unwrap(),
            BrokerStopReason::AllPluginsGone
        );

        let log = &lock_shared(&shared).event_log;
        let bodies: Vec<_> = log
            .iter()
            .map(|entry| {
                serde_json::from_str::<serde_json::Value>(&entry.payload).unwrap()["body"].clone()
            })
            .collect();
        assert_eq!(log.iter().filter(|e| e.payload == terminal).count(), 1);
        let kinds: Vec<_> = bodies
            .iter()
            .map(|body| body["kind"].as_str().unwrap())
            .collect();
        assert_eq!(
            &kinds[2..],
            [
                "engine.plugin_transport_failed",
                "observed",
                "engine.plugin_process_terminated"
            ]
        );
        assert!(kinds[..2].contains(&"mag.run_result") && kinds[..2].contains(&"peer.final"));
        assert_eq!(bodies[2]["reason"]["kind"], "queue_overflow");
        assert_eq!(
            bodies[3]["runs"],
            serde_json::json!({"finished": "completed", "unsettled": "unknown"})
        );
        assert_eq!(bodies[4]["plugin"], "peer");
        assert_eq!(bodies[4]["outcome"]["kind"], "clean_exit");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn eof_waits_for_an_overflow_detected_before_publication() {
        use std::io;
        use std::sync::mpsc::{channel, Receiver, Sender};
        use tokio::io::AsyncWrite;

        struct PausedSink {
            writing: Sender<()>,
            resume_write: Receiver<()>,
            dropping: Sender<()>,
            resume_drop: Receiver<()>,
        }
        impl AsyncWrite for PausedSink {
            fn poll_write(
                self: Pin<&mut Self>,
                _: &mut Context<'_>,
                buf: &[u8],
            ) -> Poll<io::Result<usize>> {
                self.writing.send(()).unwrap();
                self.resume_write
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap();
                Poll::Ready(Ok(buf.len()))
            }
            fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
                Poll::Ready(Ok(()))
            }
            fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
                Poll::Ready(Ok(()))
            }
        }
        impl Drop for PausedSink {
            fn drop(&mut self) {
                let _ = self.dropping.send(());
                let _ = self.resume_drop.recv_timeout(Duration::from_secs(3));
            }
        }

        let shared = shared_state();
        let host = build_host(&shared, "function dispatch(log) end");
        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (_peer, mut transport) = make_transport();
        let (writing, started) = channel();
        let (finish_write, resume_write) = channel();
        let (dropping, detected) = channel();
        let (finish_drop, resume_drop) = channel();
        transport.writer = Box::pin(PausedSink {
            writing,
            resume_write,
            dropping,
            resume_drop,
        });
        let id = broker.attach_transport(transport, pn("slow"));
        let ops = BrokerOps::new(Arc::clone(&shared));
        ops.deliver(pn("slow"), "first".into()).unwrap();
        started.recv_timeout(Duration::from_secs(3)).unwrap();
        for _ in 0..=DEFAULT_QUEUE_CAPACITY {
            ops.deliver(pn("slow"), "payload".into()).unwrap();
        }
        finish_write.send(()).unwrap();
        // No IO fault or Close: the sink drops while run_writer returns overflow,
        // before its caller can send the reason on the one-shot.
        detected.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(matches!(
            broker
                .conns_by_id
                .get_mut(&id)
                .unwrap()
                .writer_failure
                .try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        let mut eof = std::pin::pin!(broker.handle_reader_closed(id, ReaderEnd::Eof));
        assert!(futures::poll!(&mut eof).is_pending());
        finish_drop.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(3), eof)
            .await
            .unwrap();
        assert_eq!(
            engine_facts(&shared),
            vec![serde_json::json!({
                "kind": "engine.plugin_transport_failed", "plugin": "slow",
                "phase": "write", "reason": {"kind": "queue_overflow"}
            })]
        );
    }

    #[tokio::test]
    async fn overflow_survives_eof_from_the_last_transport_without_a_watcher() {
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            function dispatch(log)
                local entry = log[#log]
                if entry.origin ~= "engine" then return end
                local env = nefor.json.decode(entry.payload)
                if env.body.kind == "engine.plugin_transport_failed" then
                    nefor.engine.send("overflow observed by dispatch")
                end
            end
            "#,
        );
        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (mut peer, transport) = make_transport_buf(1);
        let id = broker.attach_transport(transport, pn("slow"));
        let ops = BrokerOps::new(Arc::clone(&shared));
        for _ in 0..=DEFAULT_QUEUE_CAPACITY {
            ops.deliver(pn("slow"), "payload".into()).unwrap();
        }
        peer.writer.shutdown().await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while broker.writer_rx.is_empty() || broker.inbound_rx.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("writer notice and reader EOF must both be pending");

        // Exercise the inbound arm first without depending on select ordering.
        let (closed_id, msg) = broker.inbound_rx.try_recv().unwrap();
        assert_eq!(closed_id, id);
        assert!(matches!(
            msg,
            ConnectionInbound::Closed {
                reason: ReaderEnd::Eof
            }
        ));
        broker.handle_inbound_tick(id, msg).await;
        assert_eq!(broker.run().await, BrokerStopReason::AllPluginsGone);
        let facts = engine_facts(&shared);
        assert_eq!(
            facts,
            vec![serde_json::json!({
                "kind": "engine.plugin_transport_failed",
                "plugin": "slow", "phase": "write", "reason": {"kind": "queue_overflow"}
            })]
        );
        assert!(lock_shared(&shared)
            .event_log
            .iter()
            .any(|entry| entry.payload == "overflow observed by dispatch"));
    }

    #[tokio::test]
    async fn overflow_is_reported_before_forced_termination() {
        for global_shutdown in [false, true] {
            let shared = shared_state();
            let host = build_host(&shared, "function dispatch(log) end");
            let mut broker = Broker::new(Arc::clone(&shared), host);
            let (_peer, mut transport, exit) = make_transport_with_exit();
            let (terminate, mut termination) = oneshot::channel();
            transport.terminate = Some(terminate);
            let id = broker.attach_transport(transport, pn("slow"));
            let ops = BrokerOps::new(Arc::clone(&shared));
            for _ in 0..=DEFAULT_QUEUE_CAPACITY {
                ops.deliver(pn("slow"), "payload".into()).unwrap();
            }
            tokio::time::timeout(Duration::from_secs(3), async {
                while broker.writer_rx.is_empty() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("writer notice must be pending");

            // Take the deadline path while the broker has yet to handle the wakeup.
            if global_shutdown {
                broker.begin_shutdown();
                broker.force_terminate_all().await;
            } else {
                broker.force_close(id);
                broker.conns_by_id.get_mut(&id).unwrap().close_deadline = Some(Instant::now());
                broker.observe_local_deadlines().await;
            }
            assert_eq!(termination.try_recv(), Ok(()));
            let facts = engine_facts(&shared);
            assert_eq!(facts.len(), 1);
            assert_eq!(facts[0]["kind"], "engine.plugin_transport_failed");
            assert_eq!(facts[0]["reason"]["kind"], "queue_overflow");

            exit.send(ExitOutcome::CleanExit).unwrap();
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(3), broker.run())
                    .await
                    .unwrap(),
                BrokerStopReason::AllPluginsGone
            );
            let after_exit = engine_facts(&shared);
            assert_eq!(after_exit.len(), 2);
            assert_eq!(after_exit[0], facts[0]);
            assert_eq!(after_exit[1]["kind"], "engine.plugin_process_terminated");
        }
    }

    #[tokio::test]
    async fn lead_folds_buffered_mag_terminal_before_native_clean_exit_in_same_tail() {
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let root = manifest.parent().unwrap();
        let package_path = serde_json::to_string(&format!(
            "{0}/lua/?.lua;{0}/lua/?/init.lua;{0}/examples/nefor-agent/?.lua;",
            root.display()
        ))
        .unwrap();
        let init = format!(
            "package.path = {package_path} .. package.path\n{}",
            include_str!("../../../tests/lua/lead-workflow/native_exit_same_tail.lua")
        );
        let shared = shared_state();
        let host = build_host(&shared, &init);
        let lua = host.lua().clone();
        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (mut mag, transport, exit_tx) = make_transport_with_exit();
        let id = broker.attach_transport(transport, pn("mag"));

        tokio::time::timeout(Duration::from_secs(5), async {
            send_line(&mut mag, r#"{"type":"system","body":{"kind":"ready","protocol_version":"0.1"}}"#).await;
            let (ready_id, ready) = broker.inbound_rx.recv().await.unwrap();
            assert_eq!(ready_id, id);
            broker.handle_inbound_tick(id, ready).await;
            assert!(recv_line(&mut mag).await.unwrap().contains("ready_ok"));

            send_line(&mut mag, r#"{"type":"event","from":"mag","body":{"kind":"mag.run_result","run_id":"mag-run-finished","status":"completed","duration_ms":1,"result":{"text":"usable result"}}}"#).await;
            mag.writer.shutdown().await.unwrap();
            let (result_id, result) = broker.inbound_rx.recv().await.unwrap();
            assert_eq!(result_id, id);
            assert!(matches!(result, ConnectionInbound::Line(_)));
            assert!(broker.dispatch_inbound_batch(Some((id, result)), 0).is_empty());
            let (eof_id, eof) = broker.inbound_rx.recv().await.unwrap();
            assert_eq!(eof_id, id);
            assert!(matches!(eof, ConnectionInbound::Closed { reason: ReaderEnd::Eof }));
            broker.handle_inbound_tick(id, eof).await;

            exit_tx.send(ExitOutcome::CleanExit).unwrap();
            let (exit_id, outcome) = broker.exit_rx.recv().await.unwrap();
            assert_eq!(exit_id, id);
            assert!(matches!(outcome, ExitOutcome::CleanExit));
            broker.handle_exit(id, outcome).await;
            assert!(recv_line(&mut mag).await.is_none());
            while !broker.finished_exits().contains(&id) {
                tokio::task::yield_now().await;
            }
            assert!(broker.inbound_rx.is_empty());
            assert!(engine_facts(&shared).is_empty());
            assert!(!broker.has_pending_dispatch());
            let before = lock_shared(&shared).event_log.len();
            lua.load("release_terminal()").set_name("release terminal").exec().unwrap();
            assert_eq!(lock_shared(&shared).event_log.len(), before + 1);
            assert!(broker.has_pending_dispatch());
            // account_exit is the next broker operation, and on this clean
            // path it dispatches the buffered terminal and exit together.
            broker.account_exit(id).await;
            lua.load("verify_exit_tail()").set_name("verify exit tail").exec().unwrap();
        })
        .await
        .expect("broker did not finish the stepped MAG clean exit");
    }

    #[tokio::test]
    async fn overflow_is_reported_before_an_already_pending_process_exit() {
        let shared = shared_state();
        let host = build_host(&shared, "function dispatch(log) end");
        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (_peer, transport, _watcher) = make_transport_with_exit();
        let id = broker.attach_transport(transport, pn("slow"));
        let ops = BrokerOps::new(Arc::clone(&shared));
        for _ in 0..=DEFAULT_QUEUE_CAPACITY {
            ops.deliver(pn("slow"), "payload".into()).unwrap();
        }
        // Receive the watcher notification before the writer can be polled.
        broker.handle_exit(id, ExitOutcome::CleanExit).await;
        let stop = tokio::time::timeout(Duration::from_secs(3), broker.run())
            .await
            .expect("broker did not account for the process exit");
        assert_eq!(stop, BrokerStopReason::AllPluginsGone);

        let facts = engine_facts(&shared);
        assert_eq!(facts.len(), 2);
        assert_eq!(facts[0]["kind"], "engine.plugin_transport_failed");
        assert_eq!(facts[0]["reason"]["kind"], "queue_overflow");
        assert_eq!(facts[1]["kind"], "engine.plugin_process_terminated");
        assert_eq!(facts[1]["outcome"]["kind"], "clean_exit");
    }

    fn engine_facts(shared: &Arc<StdMutex<BrokerShared>>) -> Vec<serde_json::Value> {
        lock_shared(shared)
            .event_log
            .iter()
            .filter_map(|entry| {
                if entry.origin != Origin::Plugin(PluginName::engine()) {
                    return None;
                }
                Some(
                    serde_json::from_str::<serde_json::Value>(&entry.payload).unwrap()["body"]
                        .clone(),
                )
            })
            .collect()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stubborn_process_transport_failure_is_local_and_reaped_with_actual_os_fact() {
        use crate::ncp::spawn::{PluginKind, PluginSpec, TerminalMode};
        for (mode, script, phase, kind) in [
            (
                "giant",
                "head -c 16777217 /dev/zero; wait",
                "read",
                "frame_too_large",
            ),
            ("invalid", "printf '\\377\\n'; wait", "read", "invalid_utf8"),
            ("closed-stdin", "exec 0<&-; wait", "write", "write_io"),
            ("exit-invalid", "printf '\\377\\n'", "read", "invalid_utf8"),
        ] {
            let shared = shared_state();
            // Explicit test continuation: no process-fact shutdown hook.
            let host = build_host(
                &shared,
                r#"
                function dispatch(c) end
                function invoke_from_plugin(source, payload)
                    nefor.engine.send(source .. ":" .. payload)
                end
            "#,
            );
            let mut broker = Broker::new(Arc::clone(&shared), host);
            std::fs::create_dir_all("tmp").unwrap();
            let dir = tempfile::tempdir_in("tmp").unwrap();
            let pid_file = dir.path().join("pids");
            let script = format!("sleep 30 & echo $$ $! > \"$1\"; {script}");
            let spec = PluginSpec {
                name: pn(mode),
                terminal: TerminalMode::Detached,
                kind: PluginKind::Command(vec![
                    "/bin/sh".into(),
                    "-c".into(),
                    script,
                    "fixture".into(),
                    pid_file.to_string_lossy().into_owned(),
                ]),
            };
            let transport = crate::ncp::runner::spawn_plugin(&spec).unwrap();
            broker.attach_transport(transport, pn(mode));
            let healthy_spec = PluginSpec {
                name: pn("healthy"),
                terminal: TerminalMode::Detached,
                kind: PluginKind::Command(vec![
                    "/bin/sh".into(),
                    "-c".into(),
                    "while IFS= read -r line; do printf '%s\\n' \"$line\"; done".into(),
                ]),
            };
            let healthy_transport = crate::ncp::runner::spawn_plugin(&healthy_spec).unwrap();
            broker.attach_transport(healthy_transport, pn("healthy"));
            let ops = BrokerOps::new(Arc::clone(&shared));
            let shutdown = broker.shutdown_handle();
            let run = tokio::spawn(broker.run());
            tokio::time::timeout(Duration::from_secs(2), async {
                while !pid_file.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            if mode == "closed-stdin" {
                tokio::time::sleep(Duration::from_millis(50)).await;
                ops.deliver(pn(mode), "probe".into()).unwrap();
            } else if mode == "giant" {
                // Stall stdin writer while stdout independently crosses the cap.
                let _ = ops.deliver(pn(mode), "x".repeat(8 * 1024 * 1024));
            }
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if engine_facts(&shared)
                        .iter()
                        .any(|fact| fact["kind"] == "engine.plugin_process_terminated")
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            let facts = engine_facts(&shared);
            assert_eq!(facts.len(), 2, "{mode}: {facts:?}");
            assert_eq!(facts[0]["kind"], "engine.plugin_transport_failed");
            assert_eq!(facts[0]["plugin"], mode);
            assert_eq!(facts[0]["phase"], phase);
            assert_eq!(facts[0]["reason"]["kind"], kind);
            assert_eq!(facts[1]["kind"], "engine.plugin_process_terminated");
            if mode == "exit-invalid" {
                assert_eq!(facts[1]["outcome"]["kind"], "clean_exit");
            } else {
                assert_eq!(facts[1]["outcome"]["kind"], "signal");
                assert_eq!(facts[1]["outcome"]["signal"], libc::SIGKILL);
            }
            assert!(matches!(
                ops.deliver(pn(mode), "later".into()),
                Err(AdmissionError::Unavailable(_))
            ));
            ops.deliver(pn("healthy"), "Ж heartbeat".into()).unwrap();
            tokio::time::timeout(Duration::from_secs(1), async {
                loop {
                    if lock_shared(&shared)
                        .event_log
                        .iter()
                        .any(|entry| entry.payload == "healthy:Ж heartbeat")
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert!(
                !run.is_finished(),
                "sibling remains live under test continuation"
            );
            let pids = std::fs::read_to_string(&pid_file).unwrap();
            for pid in pids.split_whitespace() {
                let pid: i32 = pid.parse().unwrap();
                tokio::time::timeout(Duration::from_secs(1), async {
                    while unsafe { libc::kill(pid, 0) } == 0 {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .expect("owned child must not survive teardown");
            }
            shutdown.shutdown(0).await;
            run.await.unwrap();
        }
    }

    #[tokio::test]
    async fn broker_exits_when_no_plugins_configured() {
        let shared = shared_state();
        let host = build_host(&shared, "function dispatch(c) end");
        let broker = Broker::new(shared, host);
        let outcome = tokio::time::timeout(Duration::from_secs(2), broker.run())
            .await
            .expect("broker should exit quickly");
        assert_eq!(outcome, BrokerStopReason::AllPluginsGone);
    }

    #[tokio::test]
    async fn inbound_line_invokes_from_plugin_hook() {
        // Post-callback-refactor: inbound plugin lines fire the Lua
        // `invoke_from_plugin(source, payload)` hook — NOT `dispatch`.
        // The hook is responsible for deciding whether to publish onto
        // the bus.
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            seen = {}
            function dispatch(current) end
            function invoke_from_plugin(source, payload)
                seen[#seen + 1] = source .. ":" .. payload
            end
            "#,
        );

        let lua = host.lua().clone();

        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (mut p, t) = make_transport();
        broker.attach_transport(t, pn("test"));
        let handle = broker.shutdown_handle();
        let run = tokio::spawn(broker.run());

        send_line(&mut p, "hello from test").await;

        tokio::time::sleep(Duration::from_millis(100)).await;
        handle.shutdown(50).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), run).await;

        let seen: mlua::Table = lua.globals().get("seen").unwrap();
        let first: String = seen.get(1).unwrap();
        assert_eq!(first, "test:hello from test");
    }

    #[tokio::test]
    async fn inbound_line_does_not_auto_log() {
        // Inbound plugin lines no longer auto-append to the event log —
        // the `invoke_from_plugin` hook (or the wrapper's `from_plugin`
        // callback it dispatches to) decides whether to publish via
        // `nefor.engine.send`. A no-op hook means zero entries land on
        // the bus log even though the plugin emitted bytes.
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            function dispatch(current) end
            function invoke_from_plugin(source, payload) end
            "#,
        );

        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (mut p, t) = make_transport();
        broker.attach_transport(t, pn("test"));
        let handle = broker.shutdown_handle();
        let run = tokio::spawn(broker.run());

        send_line(&mut p, "ignored line").await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        handle.shutdown(50).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), run).await;

        let entries: Vec<LogEntry> = {
            let guard = shared.lock().expect("lock shared");
            guard.event_log.clone()
        };
        assert!(
            entries.is_empty(),
            "no auto-log of plugin lines; hook discarded the line. got {entries:?}"
        );
    }

    #[tokio::test]
    async fn engine_send_appends_log_and_fires_dispatch() {
        // `nefor.engine.send` is pure emission. After the refactor the
        // broker's drain wakes up dispatch on the appended tail; the
        // Lua side never writes to peers from `send` (that's `deliver`'s
        // job). We verify by triggering a send from invoke_from_plugin
        // and asserting both the log entry and the dispatch hook saw the
        // tail.
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            seen_dispatch = {}
            function dispatch(current)
                local last = current[#current]
                seen_dispatch[#seen_dispatch + 1] = last.origin .. ":" .. last.payload
            end
            function invoke_from_plugin(source, payload)
                nefor.engine.send("emitted-from-hook")
            end
            "#,
        );
        let lua = host.lua().clone();

        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (mut p, t) = make_transport();
        broker.attach_transport(t, pn("a"));
        let handle = broker.shutdown_handle();
        let run = tokio::spawn(broker.run());

        send_line(&mut p, "trigger").await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        handle.shutdown(50).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), run).await;

        let entries: Vec<LogEntry> = {
            let guard = shared.lock().expect("lock shared");
            guard.event_log.clone()
        };
        let step_count = entries
            .iter()
            .filter(|e| matches!(e.origin, Origin::Step))
            .count();
        assert_eq!(step_count, 1, "exactly one step entry from the send");
        assert!(
            !entries
                .iter()
                .any(|e| matches!(&e.origin, Origin::Plugin(_))),
            "no auto-logged plugin entries; got {entries:?}"
        );

        let seen: mlua::Table = lua.globals().get("seen_dispatch").unwrap();
        let len = seen.len().unwrap();
        assert!(
            len >= 1,
            "dispatch fired on the appended tail; got len {len}"
        );
    }

    #[tokio::test]
    async fn idle_process_callback_wakes_broker_and_routes_grace_ack() {
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            function dispatch(current)
                for i = dispatched_count or 1, #current do
                    local entry = current[i]
                    if entry.origin == "step" then
                        nefor.engine.deliver("tool-gate", entry.payload)
                    end
                end
                dispatched_count = #current + 1
            end
            timer = nefor.process.spawn({
                cmd = "sh",
                args = { "-c", "sleep 0.05" },
                on_exit = function()
                    nefor.engine.send('{"type":"event","body":{"kind":"tool.result","firing_id":"gate-5"}}')
                    nefor.engine.send('{"type":"event","body":{"kind":"after-grace"}}')
                end,
            })
            "#,
        );

        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (mut recipient, transport) = make_transport();
        broker.attach_transport(transport, pn("tool-gate"));
        let shutdown = broker.shutdown_handle();
        let run = tokio::spawn(broker.run());

        let ack = tokio::time::timeout(Duration::from_secs(1), recv_line(&mut recipient))
            .await
            .expect("callback-induced wake must route without unrelated inbound traffic")
            .expect("recipient remains connected");
        assert!(ack.contains("tool.result"));
        assert!(ack.contains("gate-5"));
        let second = tokio::time::timeout(Duration::from_secs(1), recv_line(&mut recipient))
            .await
            .expect("all callback emissions must drain in the same broker turn")
            .expect("recipient remains connected");
        assert!(second.contains("after-grace"));

        shutdown.shutdown(0).await;
        tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn process_callback_queued_before_run_is_not_lost() {
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            function dispatch(current)
                local entry = current[#current]
                if entry and entry.origin == "step" then
                    nefor.engine.deliver("recipient", entry.payload)
                end
            end
            timer = nefor.process.spawn({
                cmd = "sh",
                args = { "-c", "exit 0" },
                on_exit = function() nefor.engine.send("queued-before-select") end,
            })
            "#,
        );
        tokio::time::sleep(Duration::from_millis(50)).await;

        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (mut recipient, transport) = make_transport();
        broker.attach_transport(transport, pn("recipient"));
        let shutdown = broker.shutdown_handle();
        let run = tokio::spawn(broker.run());

        let line = tokio::time::timeout(Duration::from_secs(1), recv_line(&mut recipient))
            .await
            .expect("queued callback must make the first select immediately ready")
            .expect("recipient remains connected");
        assert_eq!(line, "queued-before-select");
        shutdown.shutdown(0).await;
        tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn callback_without_send_allows_shutdown_and_discards_late_callbacks() {
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            callback_count = 0
            function dispatch(current) end
            timer = nefor.process.spawn({
                cmd = "sh",
                args = { "-c", "sleep 0.02" },
                on_exit = function() callback_count = callback_count + 1 end,
            })
            function start_late_callback()
                late = nefor.process.spawn({
                    cmd = "sh",
                    args = { "-c", "sleep 1" },
                    on_exit = function() callback_count = callback_count + 100 end,
                })
            end
            "#,
        );
        let lua = host.lua().clone();
        let mut broker = Broker::new(shared, host);
        let (_recipient, transport) = make_transport();
        broker.attach_transport(transport, pn("recipient"));
        let shutdown = broker.shutdown_handle();
        let mut run = tokio::spawn(broker.run());
        let callback_observation = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let callback_count = lua.globals().get::<i64>("callback_count").unwrap();
                match callback_count {
                    0 => tokio::time::sleep(Duration::from_millis(1)).await,
                    1 => return Ok::<(), i64>(()),
                    unexpected => return Err(unexpected),
                }
            }
        })
        .await;
        match callback_observation {
            Ok(Ok(())) => {}
            failure => {
                shutdown.shutdown(0).await;
                let cleanup = tokio::time::timeout(Duration::from_secs(1), &mut run).await;
                match failure {
                    Ok(Err(callback_count)) => panic!(
                        "callback must run exactly once; observed {callback_count}; cleanup: {cleanup:?}"
                    ),
                    Err(_) => panic!(
                        "callback must enter Lua before the failure deadline; cleanup: {cleanup:?}"
                    ),
                    Ok(Ok(())) => unreachable!(),
                }
            }
        }

        let start_late_callback: mlua::Function = lua.globals().get("start_late_callback").unwrap();
        start_late_callback.call::<()>(()).unwrap();
        shutdown.shutdown(0).await;
        let outcome = tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .expect("callback with no send must allow broker shutdown")
            .unwrap();
        assert_eq!(outcome, BrokerStopReason::ForcedShutdown);
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert_eq!(
            lua.globals().get::<i64>("callback_count").unwrap(),
            1,
            "callbacks arriving after broker teardown must not enter Lua"
        );
    }

    #[tokio::test]
    async fn engine_deliver_writes_to_peer_without_log_entry() {
        // `nefor.engine.deliver` writes to one peer's stdin without
        // appending a LogEntry. Verify by triggering a deliver from the
        // invoke_from_plugin hook (the inbound trigger itself is not
        // logged after the refactor — only `send` adds bus entries).
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            function dispatch(current) end
            function invoke_from_plugin(source, payload)
                nefor.engine.deliver("b", "to-b")
            end
            "#,
        );

        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (mut pa, ta) = make_transport();
        let (mut pb, tb) = make_transport();
        broker.attach_transport(ta, pn("a"));
        broker.attach_transport(tb, pn("b"));
        let handle = broker.shutdown_handle();
        let run = tokio::spawn(broker.run());

        send_line(&mut pa, "trigger").await;

        let got_b = tokio::time::timeout(Duration::from_millis(500), recv_line(&mut pb))
            .await
            .expect("b timed out");
        assert_eq!(got_b.as_deref(), Some("to-b"));

        let got_a = tokio::time::timeout(Duration::from_millis(150), recv_line(&mut pa)).await;
        assert!(
            got_a.is_err() || got_a.unwrap().is_none(),
            "a must not receive a deliver aimed at b",
        );

        handle.shutdown(50).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), run).await;

        let entries: Vec<LogEntry> = {
            let guard = shared.lock().expect("lock shared");
            guard.event_log.clone()
        };
        assert!(
            entries.is_empty(),
            "deliver must not append; inbound is no longer auto-logged. got {entries:?}"
        );
    }

    #[tokio::test]
    async fn lua_broadcast_send_fires_every_dispatch_callback() {
        // Post-callback-refactor invariant: a Lua-side broadcast
        // (`nefor.engine.send` with no target) appends a Step entry +
        // fires the dispatch hook so every wrapper's `to_plugin` runs.
        // Pre-refactor the dispatch only fired on inbound plugin lines;
        // Lua emissions bypassed it. We assert by counting how many
        // dispatch invocations saw the synthesized broadcast and that
        // the entry is on the bus log.
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            saw = 0
            function dispatch(current)
                local last = current[#current]
                if last and last.payload == "broadcast-from-lua" then
                    saw = saw + 1
                end
            end
            function invoke_from_plugin(source, payload)
                -- Triggered by the inbound line; from here we publish a
                -- broadcast back onto the bus.
                nefor.engine.send("broadcast-from-lua")
            end
            "#,
        );
        let lua = host.lua().clone();

        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (mut p, t) = make_transport();
        broker.attach_transport(t, pn("a"));
        let handle = broker.shutdown_handle();
        let run = tokio::spawn(broker.run());

        send_line(&mut p, "trigger").await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        handle.shutdown(50).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), run).await;

        let saw: i64 = lua.globals().get("saw").unwrap();
        assert!(
            saw >= 1,
            "Lua broadcast must fire the dispatch hook; saw={saw}"
        );
        let entries: Vec<LogEntry> = {
            let guard = shared.lock().expect("lock shared");
            guard.event_log.clone()
        };
        assert!(
            entries
                .iter()
                .any(|e| matches!(e.origin, Origin::Step) && e.payload == "broadcast-from-lua"),
            "broadcast must appear on the bus log; got {entries:?}"
        );
    }

    #[tokio::test]
    async fn engine_deliver_to_unknown_peer_surfaces_error_to_lua() {
        // deliver to a non-connected peer raises a typed Lua error so
        // the Lua caller (a wrapper's to_plugin or the dispatch hook)
        // can pcall + log + drop.
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            last_err = nil
            function dispatch(current) end
            function invoke_from_plugin(source, payload)
                local ok, err = pcall(function()
                    nefor.engine.deliver("nope", "x")
                end)
                if not ok then last_err = tostring(err) end
            end
            "#,
        );
        let lua = host.lua().clone();

        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (mut pa, ta) = make_transport();
        broker.attach_transport(ta, pn("a"));
        let handle = broker.shutdown_handle();
        let run = tokio::spawn(broker.run());

        send_line(&mut pa, "trigger").await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        handle.shutdown(50).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), run).await;

        let err: Option<String> = lua.globals().get("last_err").unwrap();
        let err = err.expect("deliver to unknown peer must raise");
        assert!(
            err.contains("not connected"),
            "expected disconnected-peer message, got {err}"
        );
    }

    #[tokio::test]
    async fn event_log_records_outbound_only() {
        // After the refactor the bus log carries only what was published
        // via `send`. Inbound plugin lines don't auto-log; they fire
        // `invoke_from_plugin` and the hook decides whether to publish.
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            function dispatch(current) end
            function invoke_from_plugin(source, payload)
                -- republish verbatim onto the bus; no peer write here —
                -- send is pure emission post-refactor.
                nefor.engine.send(payload)
            end
            "#,
        );

        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (mut pa, ta) = make_transport();
        broker.attach_transport(ta, pn("a"));
        let handle = broker.shutdown_handle();
        let run = tokio::spawn(broker.run());

        send_line(&mut pa, "inbound-line").await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        handle.shutdown(50).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), run).await;

        let entries: Vec<LogEntry> = {
            let guard = shared.lock().expect("lock shared");
            guard.event_log.clone()
        };
        // Exactly one Step entry (the republish). No Plugin entries
        // (nothing auto-logged the inbound).
        let step_count = entries
            .iter()
            .filter(|e| matches!(e.origin, Origin::Step))
            .count();
        assert_eq!(step_count, 1, "one step entry from the republish");
        assert!(
            !entries
                .iter()
                .any(|e| matches!(&e.origin, Origin::Plugin(_))),
            "no auto-logged plugin entries; got {entries:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shutdown_reports_cooperative_child_exit() {
        let (stop, outcome) =
            shutdown_real_peer("while read -r line; do :; done; exit 23", 1500).await;
        assert_eq!(
            outcome,
            serde_json::json!({"kind": "exit_code", "code": 23})
        );
        assert_eq!(stop, BrokerStopReason::Shutdown);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shutdown_reports_global_deadline_escalation() {
        assert_forced_shutdown(50).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shutdown_reports_connection_deadline_escalation() {
        assert_forced_shutdown(10_000).await;
    }

    #[cfg(unix)]
    async fn assert_forced_shutdown(grace_ms: u64) {
        let (stop, outcome) = shutdown_real_peer("kill -STOP $$", grace_ms).await;
        assert_eq!(
            outcome,
            serde_json::json!({"kind": "signal", "signal": libc::SIGKILL})
        );
        assert_eq!(stop, BrokerStopReason::ForcedShutdown);
    }

    #[cfg(unix)]
    async fn shutdown_real_peer(
        script: &str,
        grace_ms: u64,
    ) -> (BrokerStopReason, serde_json::Value) {
        use crate::ncp::spawn::{PluginKind, PluginSpec, TerminalMode};

        let shared = shared_state();
        let host = build_host(&shared, "function dispatch(current) end");
        let mut broker = Broker::new(Arc::clone(&shared), host);
        let spec = PluginSpec {
            name: pn("observed-child"),
            terminal: TerminalMode::Detached,
            kind: PluginKind::Command(vec!["/bin/sh".into(), "-c".into(), script.into()]),
        };
        let transport = crate::ncp::runner::spawn_plugin(&spec).unwrap();
        broker.attach_transport(transport, spec.name);
        let handle = broker.shutdown_handle();
        handle.shutdown(grace_ms).await;
        let stop = tokio::time::timeout(Duration::from_secs(5), broker.run())
            .await
            .unwrap();
        let facts = engine_facts(&shared);
        assert_eq!(facts.len(), 1, "{facts:?}");
        assert_eq!(facts[0]["kind"], "engine.plugin_process_terminated");
        assert_eq!(facts[0]["plugin"], "observed-child");
        (stop, facts[0]["outcome"].clone())
    }

    #[tokio::test]
    async fn shutdown_closes_peer_connections() {
        // An explicit shutdown request closes peer connections within the grace window.
        let shared = shared_state();
        let host = build_host(&shared, "function dispatch(c) end");

        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (_pa, ta) = make_transport();
        let (pb, tb) = make_transport();
        broker.attach_transport(ta, pn("a"));
        broker.attach_transport(tb, pn("b"));
        let handle = broker.shutdown_handle();
        let run = tokio::spawn(broker.run());

        handle.shutdown(50).await;
        let outcome = tokio::time::timeout(Duration::from_secs(2), run)
            .await
            .expect("broker should stop within grace")
            .expect("join ok");
        assert_eq!(outcome, BrokerStopReason::ForcedShutdown);

        // After shutdown the plugin-side reader should observe EOF.
        let mut pb = pb;
        let mut line = String::new();
        let n = pb
            .reader
            .read_line(&mut line)
            .await
            .expect("read_line should return 0 at EOF");
        assert_eq!(n, 0, "expected EOF after shutdown, got {line:?}");
    }

    /// Build a transport pair whose broker side has a caller-controllable
    /// exit watcher. Returning the `oneshot::Sender` lets a test fire a
    /// specific `ExitOutcome` to drive `handle_exit`.
    fn make_transport_with_exit() -> (
        MockPlugin,
        Transport,
        tokio::sync::oneshot::Sender<ExitOutcome>,
    ) {
        let (exit_tx, exit_rx) = tokio::sync::oneshot::channel::<ExitOutcome>();
        let watcher: Pin<Box<dyn std::future::Future<Output = ExitOutcome> + Send>> =
            Box::pin(async move {
                exit_rx.await.unwrap_or(ExitOutcome::Unknown {
                    reason: "watcher dropped".into(),
                })
            });
        let (plugin_side, broker_side) = duplex(64 * 1024);
        let (broker_read, broker_write) = tokio::io::split(broker_side);
        let (plugin_read, plugin_write) = tokio::io::split(plugin_side);
        let transport = Transport {
            reader: Box::pin(broker_read),
            writer: Box::pin(broker_write),
            stderr: None,
            terminate: None,
            exit: Some(watcher),
        };
        (
            MockPlugin {
                writer: plugin_write,
                reader: BufReader::new(plugin_read),
            },
            transport,
            exit_tx,
        )
    }

    #[tokio::test]
    async fn first_shutdown_request_owns_exit_code_and_grace() {
        let shared = shared_state();
        let host = build_host(&shared, "function dispatch(current) end");
        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (_plugin, transport) = make_transport();
        broker.attach_transport(transport, pn("a"));
        let (code, fired) = broker.requested_exit_code_handle();
        let sink = lock_shared(&shared)
            .shutdown_request
            .clone()
            .expect("shutdown sink");
        sink.request(ShutdownRequest {
            code: 7,
            reason: "first".into(),
            grace_ms: 50,
        });
        sink.request(ShutdownRequest {
            code: 9,
            reason: "second".into(),
            grace_ms: 10_000,
        });

        let outcome = tokio::time::timeout(Duration::from_secs(1), broker.run())
            .await
            .expect("first grace must control the deadline");
        assert_eq!(outcome, BrokerStopReason::ForcedShutdown);
        assert!(fired.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(code.load(std::sync::atomic::Ordering::SeqCst), 7);
    }

    #[tokio::test]
    async fn external_interrupt_reports_fact_without_initiating_shutdown() {
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            facts = {}
            function dispatch(current)
                local last = current[#current]
                if last.origin == "engine" then facts[#facts + 1] = last.payload end
            end
        "#,
        );
        let lua = host.lua().clone();
        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (_plugin, transport) = make_transport();
        broker.attach_transport(transport, pn("a"));
        let interrupt = broker.interrupt_handle();
        let shutdown = broker.shutdown_handle();
        let run = tokio::spawn(broker.run());

        interrupt.interrupt().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!run.is_finished(), "interrupt fact must leave peers live");
        let facts: mlua::Table = lua.globals().get("facts").unwrap();
        let fact: String = facts.get(1).unwrap();
        assert!(fact.contains("engine.interrupt_requested"));
        assert!(fact.contains("SIGINT"));

        shutdown.shutdown(0).await;
        tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn process_exit_reports_fact_without_initiating_shutdown() {
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            facts = {}
            function dispatch(current)
                local last = current[#current]
                if last.origin == "engine" then facts[#facts + 1] = last.payload end
            end
        "#,
        );
        let lua = host.lua().clone();
        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (_a, ta, exit_a) = make_transport_with_exit();
        let (_b, tb) = make_transport();
        broker.attach_transport(ta, pn("a"));
        broker.attach_transport(tb, pn("b"));
        let shutdown = broker.shutdown_handle();
        let run = tokio::spawn(broker.run());
        drop(_a);
        exit_a.send(ExitOutcome::ExitCode(9)).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !run.is_finished(),
            "reporting a fact must not shut down siblings"
        );
        let facts: mlua::Table = lua.globals().get("facts").unwrap();
        let fact: String = facts.get(1).unwrap();
        assert!(fact.contains("engine.plugin_process_terminated"));
        assert!(fact.contains("\"plugin\":\"a\""));
        assert!(fact.contains("\"kind\":\"exit_code\""));
        assert!(fact.contains("\"code\":9"));
        shutdown.shutdown(0).await;
        tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn clean_exit_reports_the_same_closed_fact_shape() {
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            facts = {}
            function dispatch(current)
                local last = current[#current]
                if last.origin == "engine" then facts[#facts + 1] = last.payload end
            end
        "#,
        );
        let lua = host.lua().clone();
        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (_a, ta, exit_a) = make_transport_with_exit();
        let (_b, tb) = make_transport();
        broker.attach_transport(ta, pn("a"));
        broker.attach_transport(tb, pn("b"));
        let shutdown = broker.shutdown_handle();
        let run = tokio::spawn(broker.run());
        drop(_a);
        exit_a.send(ExitOutcome::CleanExit).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let facts: mlua::Table = lua.globals().get("facts").unwrap();
        let fact: String = facts.get(1).unwrap();
        assert!(fact.contains("\"kind\":\"clean_exit\""));
        shutdown.shutdown(0).await;
        tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .unwrap()
            .unwrap();
    }

    // ---- Phase B inbound batching (#44) -------------------------------

    /// Multi-line burst from one peer in one dispatch tick reaches the
    /// `invoke_from_plugin_batch` Lua hook as a single invocation with
    /// every line in the batch — the inbound mirror of Phase A's
    /// outbound `to_plugin(envs)` shape.
    ///
    /// Pre-batching the broker fired `invoke_from_plugin(source, payload)`
    /// once per stdin line, so a 5-line burst reached the wrapper as 5
    /// 1-element batches. Now the broker accumulates the per-tick burst
    /// and the wrapper sees one 5-element batch.
    #[tokio::test]
    async fn multi_line_burst_reaches_wrapper_as_one_batch() {
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            invocations = {}
            function dispatch(current) end
            function invoke_from_plugin(source, payload) end
            function invoke_from_plugin_batch(source, payloads)
                invocations[#invocations + 1] = {
                    source = source,
                    count  = #payloads,
                    first  = payloads[1],
                    last   = payloads[#payloads],
                }
            end
            "#,
        );
        let lua = host.lua().clone();

        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (mut p, t) = make_transport();
        broker.attach_transport(t, pn("burst"));

        // Queue all 5 lines into the channel BEFORE the broker run loop
        // starts ticking. The reader task is already running (spawned by
        // `attach_transport`), so its bounded pushes onto `inbound_tx`
        // happen here while the broker is still parked. Once `run()`
        // ticks, the first inbound message wakes `select!` and the
        // remaining 4 drain via `try_recv` in the same tick.
        for i in 0..5u32 {
            send_line(&mut p, &format!("line-{i}")).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;

        let handle = broker.shutdown_handle();
        let run = tokio::spawn(broker.run());
        tokio::time::sleep(Duration::from_millis(100)).await;
        handle.shutdown(50).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), run).await;

        let invocations: mlua::Table = lua.globals().get("invocations").unwrap();
        let len = invocations.len().unwrap();
        assert_eq!(
            len, 1,
            "5-line burst should reach the wrapper as ONE batched invocation; got {len}"
        );
        let entry: mlua::Table = invocations.get(1).unwrap();
        let count: i64 = entry.get("count").unwrap();
        assert_eq!(
            count, 5,
            "the single batched invocation must carry all 5 lines; got {count}"
        );
        let source: String = entry.get("source").unwrap();
        assert_eq!(source, "burst", "source name preserved on the batch");
        let first: String = entry.get("first").unwrap();
        let last: String = entry.get("last").unwrap();
        assert_eq!(
            first, "line-0",
            "first line preserves stdin order within a peer's batch"
        );
        assert_eq!(
            last, "line-4",
            "last line preserves stdin order within a peer's batch"
        );
    }

    /// One stdin line on a tick still fires one `invoke_from_plugin_batch`
    /// invocation with a 1-element list — the no-burst case is identical
    /// to the pre-batching behaviour, just with a list-shaped argument.
    #[tokio::test]
    async fn single_line_reaches_wrapper_as_one_element_batch() {
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            sizes = {}
            function dispatch(current) end
            function invoke_from_plugin(source, payload) end
            function invoke_from_plugin_batch(source, payloads)
                sizes[#sizes + 1] = #payloads
            end
            "#,
        );
        let lua = host.lua().clone();

        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (mut p, t) = make_transport();
        broker.attach_transport(t, pn("solo"));
        let handle = broker.shutdown_handle();
        let run = tokio::spawn(broker.run());

        send_line(&mut p, "alone").await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        handle.shutdown(50).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), run).await;

        let sizes: mlua::Table = lua.globals().get("sizes").unwrap();
        let len = sizes.len().unwrap();
        assert_eq!(len, 1, "exactly one batched invocation for one line");
        let size: i64 = sizes.get(1).unwrap();
        assert_eq!(size, 1, "one-line tick → one-element batch");
    }

    /// A dispatch tick with no inbound lines does NOT fire
    /// `invoke_from_plugin_batch([])`. The broker only invokes the hook
    /// when there's at least one line to deliver. (The `select!` arm
    /// only fires when an inbound message arrives, so an empty-batch
    /// invocation could only come from an internal bug.)
    #[tokio::test]
    async fn no_lines_no_invocation() {
        let shared = shared_state();
        let host = build_host(
            &shared,
            r#"
            calls = 0
            function dispatch(current) end
            function invoke_from_plugin(source, payload)
                calls = calls + 1
            end
            function invoke_from_plugin_batch(source, payloads)
                calls = calls + 1
            end
            "#,
        );
        let lua = host.lua().clone();

        let mut broker = Broker::new(Arc::clone(&shared), host);
        let (_p, t) = make_transport();
        broker.attach_transport(t, pn("idle"));
        let handle = broker.shutdown_handle();
        let run = tokio::spawn(broker.run());

        // No `send_line` — the peer is silent for this test.
        tokio::time::sleep(Duration::from_millis(100)).await;
        handle.shutdown(50).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), run).await;

        let calls: i64 = lua.globals().get("calls").unwrap();
        assert_eq!(calls, 0, "no inbound lines → no hook invocation");
    }
}
