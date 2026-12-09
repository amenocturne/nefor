//! Executor side of one owned NCP stdio connection. This drives only the
//! pipes: the caller owns process invocation, Lua dispatch, and OS wait.

use std::collections::VecDeque;
use std::num::{NonZeroU64, NonZeroUsize};
use std::sync::{Arc, Mutex};

use nefor_protocol::bus::{BusCommand, BusFrame};
use nefor_protocol::event_log::LogEntry;
use nefor_protocol::PluginName;
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit, Semaphore, TryAcquireError};
use tokio::time::{sleep_until, Instant};

use nefor_protocol::executor_append::{
    decode_settlement, encode_settlement, EXECUTOR_APPEND_OUTCOME,
};
use nefor_protocol::executor_delivery::{ActionSettlement, ACTION_SETTLE};

#[derive(Debug, thiserror::Error)]
pub enum BeginError {
    #[error("a request is already pending")]
    Pending,
    #[error("the executor connection is closed")]
    Closed,
    #[error("the request deadline has already elapsed")]
    Expired,
    #[error("request IDs exhausted")]
    Exhausted,
    #[error(transparent)]
    InvalidFrame(#[from] nefor_protocol::frame::AdmissionError),
}
use nefor_protocol::executor_append::{AppendOutcome, UnknownReason};
use nefor_protocol::executor_boot::{RegisterOutcome, RegisterReceipt};
use nefor_protocol::executor_classifier::{self as classify, Outcome as ClassificationOutcome};
use nefor_protocol::executor_delivery::{
    DeliveryOutcome, DeliveryRequest, DeliveryResponse, DirectedDelivery, DELIVER, DELIVERY_OUTCOME,
};
use nefor_protocol::executor_membership::{
    PluginsRequest, PluginsResponse, PLUGINS, PLUGINS_OUTCOME,
};
use nefor_protocol::executor_shutdown::{
    ShutdownAdmission, ShutdownFinished, ShutdownRequest, ShutdownResponse, SHUTDOWN,
    SHUTDOWN_OUTCOME,
};
use nefor_protocol::frame::{read_frames, BoxedReader, BoxedWriter};
use nefor_protocol::frame::{ConnectionId, ConnectionInbound, ReaderEnd, WriterEnd};

pub(crate) struct BootRequest {
    pub(crate) id: NonZeroU64,
    pub(crate) line: String,
    pub(crate) reply: BootReply,
}

pub(crate) enum BootReply {
    Bus(BusOp, oneshot::Sender<usize>),
    Register(oneshot::Sender<RegisterOutcome>),
    LocalSpawn(oneshot::Sender<()>),
}

pub(crate) enum BusCommandBody {
    Publish(Vec<LogEntry>),
    ReadFrom(NonZeroUsize),
}

#[derive(Clone, Copy)]
pub(crate) enum BusOp {
    Publish,
    Read,
}

impl BusCommandBody {
    pub(crate) fn operation(&self) -> BusOp {
        match self {
            Self::Publish(_) => BusOp::Publish,
            Self::ReadFrom(_) => BusOp::Read,
        }
    }

    pub(crate) fn encode(self, request_id: NonZeroU64) -> String {
        let command = match self {
            Self::Publish(batch) => BusCommand::Publish { request_id, batch },
            Self::ReadFrom(position) => BusCommand::ReadFrom {
                request_id,
                position,
            },
        };
        let mut line = serde_json::to_string(&command).expect("bus commands are JSON");
        line.push('\n');
        line
    }
}

impl BusOp {
    fn response(self, id: NonZeroU64, frame: &BusFrame) -> Option<usize> {
        match (self, frame) {
            (
                Self::Publish,
                BusFrame::Published {
                    request_id,
                    through,
                },
            )
            | (
                Self::Read,
                BusFrame::Reading {
                    request_id,
                    through,
                },
            ) if id == *request_id => Some(*through),
            _ => None,
        }
    }
}

type Reply = Result<AppendOutcome, BeginError>;

type DeliveryReply = Result<DeliveryOutcome, BeginError>;
type PluginsReply = Result<Result<Vec<PluginName>, UnknownReason>, BeginError>;

type BusReply = Result<Result<usize, UnknownReason>, BeginError>;
type ShutdownReply = Result<Result<(NonZeroU64, ShutdownAdmission), UnknownReason>, BeginError>;

type ClassifyReply = oneshot::Sender<ClassificationOutcome>;

enum Operation {
    LocalSpawn(oneshot::Sender<bool>),
    Bus(BusCommandBody, oneshot::Sender<BusReply>),
    Shutdown(i32, String, u64, bool, oneshot::Sender<ShutdownReply>),
    Settle(ActionSettlement, oneshot::Sender<Reply>),
    Deliver(String, DirectedDelivery, oneshot::Sender<DeliveryReply>),
    Plugins(oneshot::Sender<PluginsReply>),
}

struct ClassifyRequest {
    argv: Vec<String>,
    budget: std::time::Duration,
    input: Vec<u8>,
    reply: ClassifyReply,
    canceled: oneshot::Receiver<()>,
}

struct Request {
    operation: Operation,
    /// `None` waits for the receipt until the connection ends. Only a
    /// deadline the config chose (a classifier budget, a shutdown grace) is set.
    deadline: Option<Instant>,
    slot: OwnedSemaphorePermit,
}

/// This request handle can be used while the driver and delivery consumer run
/// independently. Dropping a reply receiver does not cancel its submission.
pub struct AppendClient {
    requests: mpsc::Sender<Request>,
    slot: Arc<Semaphore>,
    classifications: mpsc::UnboundedSender<ClassifyRequest>,
}

impl AppendClient {
    #[cfg(test)]
    async fn publish(&self, batch: Vec<LogEntry>, deadline: Option<Instant>) -> BusReply {
        let (reply, result) = oneshot::channel();
        self.enqueue(
            Operation::Bus(BusCommandBody::Publish(batch), reply),
            deadline,
        )?;
        result.await.unwrap_or(Ok(Err(UnknownReason::Disconnected)))
    }

    #[cfg(test)]
    fn submit_for_fixture(
        &self,
        batch: Vec<LogEntry>,
        deadline: Option<Instant>,
    ) -> Result<oneshot::Receiver<BusReply>, BeginError> {
        let (reply, result) = oneshot::channel();
        self.enqueue(
            Operation::Bus(BusCommandBody::Publish(batch), reply),
            deadline,
        )?;
        Ok(result)
    }

    pub(crate) fn bus_blocking(&self, body: BusCommandBody) -> BusReply {
        let (reply, result) = oneshot::channel();
        self.enqueue(Operation::Bus(body, reply), None)?;
        result
            .blocking_recv()
            .unwrap_or(Ok(Err(UnknownReason::Disconnected)))
    }

    pub(crate) fn settle_action_blocking(
        &self,
        decision: nefor_protocol::executor_delivery::ActionSettlement,
        deadline: Option<Instant>,
    ) -> Reply {
        let (reply, result) = oneshot::channel();
        self.enqueue(Operation::Settle(decision, reply), deadline)?;
        result
            .blocking_recv()
            .unwrap_or(Ok(AppendOutcome::Unknown(UnknownReason::Disconnected)))
    }

    pub(crate) fn deliver_blocking(
        &self,
        target: String,
        delivery: DirectedDelivery,
        deadline: Option<Instant>,
    ) -> DeliveryReply {
        let (reply, result) = oneshot::channel();
        self.enqueue(Operation::Deliver(target, delivery, reply), deadline)?;
        result
            .blocking_recv()
            .unwrap_or(Ok(DeliveryOutcome::Unknown(UnknownReason::Disconnected)))
    }

    pub(crate) fn plugins_blocking(&self, deadline: Option<Instant>) -> PluginsReply {
        let (reply, result) = oneshot::channel();
        self.enqueue(Operation::Plugins(reply), deadline)?;
        result
            .blocking_recv()
            .unwrap_or(Ok(Err(UnknownReason::Disconnected)))
    }

    pub(crate) fn local_spawn_blocking(&self, deadline: Option<Instant>) -> bool {
        let (reply, result) = oneshot::channel();
        self.enqueue(Operation::LocalSpawn(reply), deadline).is_ok()
            && result.blocking_recv() == Ok(true)
    }

    pub(crate) fn shutdown_blocking(
        &self,
        code: i32,
        reason: String,
        grace_ms: u64,
        finalize_session: bool,
        deadline: Option<Instant>,
    ) -> ShutdownReply {
        let (reply, result) = oneshot::channel();
        self.enqueue(
            Operation::Shutdown(code, reason, grace_ms, finalize_session, reply),
            deadline,
        )?;
        result
            .blocking_recv()
            .unwrap_or(Ok(Err(UnknownReason::Disconnected)))
    }

    pub(crate) fn classify(
        &self,
        argv: Vec<String>,
        budget: std::time::Duration,
        input: Vec<u8>,
    ) -> Result<
        (
            oneshot::Sender<()>,
            oneshot::Receiver<ClassificationOutcome>,
        ),
        BeginError,
    > {
        let (reply, result) = oneshot::channel();
        let (cancel, canceled) = oneshot::channel();
        self.classifications
            .send(ClassifyRequest {
                argv,
                budget,
                input,
                reply,
                canceled,
            })
            .map_err(|_| BeginError::Closed)?;
        Ok((cancel, result))
    }

    fn enqueue(&self, operation: Operation, deadline: Option<Instant>) -> Result<(), BeginError> {
        if self.requests.is_closed() {
            return Err(BeginError::Closed);
        }
        let slot = Arc::clone(&self.slot)
            .try_acquire_owned()
            .map_err(|e| match e {
                TryAcquireError::Closed => BeginError::Closed,
                TryAcquireError::NoPermits => BeginError::Pending,
            })?;
        self.send_request(operation, deadline, slot)
    }

    fn send_request(
        &self,
        operation: Operation,
        deadline: Option<Instant>,
        slot: OwnedSemaphorePermit,
    ) -> Result<(), BeginError> {
        self.requests
            .try_send(Request {
                operation,
                deadline,
                slot,
            })
            .map_err(|e| match e {
                mpsc::error::TrySendError::Closed(_) => BeginError::Closed,
                mpsc::error::TrySendError::Full(_) => BeginError::Pending,
            })
    }
}

/// How the pipes stopped, not an OS exit status or broker drain result.
#[derive(Debug)]
pub enum StdioEnd {
    ShutdownFinished,
    Read(ReaderEnd),
    Write(WriterEnd),
    WriteDeadline,
    DeliveryClosed,
    BootProtocol,
}

pub struct ExecutorStdio {
    reader: BoxedReader,
    writer: BoxedWriter,
    requests: mpsc::Receiver<Request>,
    classifications: mpsc::UnboundedReceiver<ClassifyRequest>,
    deliveries: DeliverySender,
}

/// Frames the reader has queued for the Lua owner and not yet handed over.
#[derive(Default)]
struct Backlog {
    /// When each waiting frame was queued, and its size, oldest first.
    waiting: VecDeque<(std::time::Instant, usize)>,
    bytes: usize,
    taken: u64,
    last_taken: Option<std::time::Instant>,
}

fn lock(backlog: &Mutex<Backlog>) -> std::sync::MutexGuard<'_, Backlog> {
    backlog
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The ordered frames from the broker to the Lua owner. The queue has no
/// cap, so the reader never waits for Lua; how far behind Lua is gets
/// reported by the driver instead.
pub struct Deliveries {
    rx: mpsc::UnboundedReceiver<String>,
    backlog: Arc<Mutex<Backlog>>,
}

impl Deliveries {
    pub async fn recv(&mut self) -> Option<String> {
        let line = self.rx.recv().await?;
        let mut backlog = lock(&self.backlog);
        if let Some((_, bytes)) = backlog.waiting.pop_front() {
            backlog.bytes -= bytes;
        }
        backlog.taken += 1;
        backlog.last_taken = Some(std::time::Instant::now());
        Some(line)
    }

    /// No more frames can arrive. `recv` still yields frames already queued.
    pub fn is_closed(&self) -> bool {
        self.rx.is_closed()
    }
}

struct DeliverySender {
    tx: mpsc::UnboundedSender<String>,
    backlog: Arc<Mutex<Backlog>>,
    watch: nefor_protocol::executor_lag::LagWatch,
    taken_at_report: u64,
}

impl DeliverySender {
    fn send(&self, line: String) -> Result<(), ()> {
        // Count the frame before the owner can take it.
        let mut backlog = lock(&self.backlog);
        backlog
            .waiting
            .push_back((std::time::Instant::now(), line.len()));
        backlog.bytes += line.len();
        drop(backlog);
        self.tx.send(line).map_err(|_| ())
    }

    /// Report a Lua owner that has fallen behind: how many frames and bytes
    /// wait, how old the oldest is, and whether Lua is still taking frames
    /// (busy) or has taken none for a while (stuck in one callback).
    fn report_lag(&mut self) {
        use nefor_protocol::executor_lag::{LagStep, REPORT_AFTER};
        let now = std::time::Instant::now();
        let backlog = lock(&self.backlog);
        let oldest = backlog
            .waiting
            .front()
            .map(|(queued, _)| now.saturating_duration_since(*queued));
        let (frames, bytes, taken) = (backlog.waiting.len(), backlog.bytes, backlog.taken);
        let idle = backlog
            .last_taken
            .map(|at| now.saturating_duration_since(at));
        drop(backlog);
        match self.watch.observe(now, oldest) {
            LagStep::Quiet => {}
            LagStep::Behind { oldest } => {
                let taken_since_report = taken - self.taken_at_report;
                self.taken_at_report = taken;
                let behind_ms = oldest.as_millis() as u64;
                let idle_ms = idle.map(|idle| idle.as_millis() as u64);
                if idle.is_none_or(|idle| idle >= REPORT_AFTER) {
                    tracing::error!(
                        frames, bytes, behind_ms, ?idle_ms, taken_since_report,
                        "the Lua executor is behind and is taking no frames: Lua may be stuck in one callback"
                    );
                } else {
                    tracing::warn!(
                        frames,
                        bytes,
                        behind_ms,
                        ?idle_ms,
                        taken_since_report,
                        "the Lua executor is behind but still taking frames: Lua is busy"
                    );
                }
            }
            LagStep::CaughtUp { after } => {
                self.taken_at_report = taken;
                tracing::warn!(
                    after_ms = after.as_millis() as u64,
                    "the Lua executor caught up"
                );
            }
        }
    }
}

fn delivery_queue() -> (DeliverySender, Deliveries) {
    let (tx, rx) = mpsc::unbounded_channel();
    let backlog = Arc::new(Mutex::new(Backlog::default()));
    let sender = DeliverySender {
        tx,
        backlog: Arc::clone(&backlog),
        watch: Default::default(),
        taken_at_report: 0,
    };
    (sender, Deliveries { rx, backlog })
}

impl ExecutorStdio {
    /// Pass the exclusively owned, asynchronously pollable stdio halves for
    /// the broker connection. The delivery consumer drains the FIFO
    /// independently of append settlement. The FIFO has no cap: a slow
    /// consumer is reported, never dropped or ended.
    pub fn new(reader: BoxedReader, writer: BoxedWriter) -> (Self, AppendClient, Deliveries) {
        let (tx, requests) = mpsc::channel(1);
        let (classifications, classify_requests) = mpsc::unbounded_channel();
        let (deliveries, rx) = delivery_queue();
        let client = AppendClient {
            requests: tx,
            slot: Arc::new(Semaphore::new(1)),
            classifications,
        };
        (
            Self {
                reader,
                writer,
                requests,
                classifications: classify_requests,
                deliveries,
            },
            client,
            rx,
        )
    }

    /// Run once. Both pipe halves are dropped on return or cancellation.
    pub async fn run(self) -> StdioEnd {
        self.run_inner(None, None).await
    }

    pub(crate) async fn run_config(
        self,
        ready: oneshot::Receiver<()>,
        boot_requests: mpsc::Receiver<BootRequest>,
        finished: oneshot::Receiver<ShutdownFinished>,
    ) -> StdioEnd {
        self.run_inner(Some((ready, boot_requests)), Some(finished))
            .await
    }

    async fn run_inner(
        self,
        boot: Option<(oneshot::Receiver<()>, mpsc::Receiver<BootRequest>)>,
        finished: Option<oneshot::Receiver<ShutdownFinished>>,
    ) -> StdioEnd {
        let Self {
            reader,
            mut writer,
            requests,
            classifications,
            deliveries,
        } = self;
        let config = boot.is_some();
        let connection = ConnectionId::next();
        let (tx, rx) = mpsc::channel(1);
        let read = read_frames(connection, reader, tx, true, None);
        let drive = async {
            let mut rx = rx;
            if let Some((mut ready, mut boot_requests)) = boot {
                loop {
                    tokio::select! {
                        biased;
                        // No stream delivery is valid before acceptance.
                        frame = rx.recv() => return boot_read_end(frame),
                        result = &mut ready => {
                            if result.is_err() { return StdioEnd::BootProtocol; }
                            break;
                        }
                        Some(request) = boot_requests.recv() => {
                            if let Err(end) = drive_boot_request(connection, request, &mut writer, &mut rx).await {
                                return end;
                            }
                        }
                    }
                }
                drop(boot_requests);
                let mut frame = WriteFrame {
                    line: nefor_protocol::executor_boot::ready_line() + "\n",
                    offset: 0,
                };
                if let Err(error) = frame.send(&mut writer).await {
                    return StdioEnd::Write(error);
                }
                match rx.recv().await {
                    Some((id, ConnectionInbound::Line(line)))
                        if id == connection
                            && nefor_protocol::executor_boot::is_accepted(&line) => {}
                    other => return boot_read_end(other),
                }
            }
            drive(
                connection,
                writer,
                (requests, classifications),
                deliveries,
                rx,
                config,
                finished,
            )
            .await
        };
        tokio::pin!(drive);
        tokio::select! {
            () = read => drive.await,
            end = &mut drive => end,
        }
    }
}

async fn drive_boot_request(
    connection: ConnectionId,
    request: BootRequest,
    writer: &mut BoxedWriter,
    frames: &mut mpsc::Receiver<(ConnectionId, ConnectionInbound)>,
) -> Result<(), StdioEnd> {
    let BootRequest { id, line, reply } = request;
    let exchange = async {
        WriteFrame { line, offset: 0 }
            .send(writer)
            .await
            .map_err(StdioEnd::Write)?;
        let line = match frames.recv().await {
            Some((source, ConnectionInbound::Line(line))) if source == connection => line,
            other => return Err(boot_read_end(other)),
        };
        Ok(line)
    };
    // A boot request waits for its receipt as long as the connection lives;
    // one that waits long is reported, not ended.
    let line = {
        use nefor_protocol::executor_lag::{REPORT_AFTER, REPORT_EVERY};
        let since = Instant::now();
        tokio::pin!(exchange);
        let mut report = tokio::time::interval_at(since + REPORT_AFTER, REPORT_EVERY);
        loop {
            tokio::select! {
                line = &mut exchange => break line?,
                _ = report.tick() => tracing::warn!(
                    waiting_ms = since.elapsed().as_millis() as u64,
                    "a config boot request is still waiting for the broker's receipt"
                ),
            }
        }
    };
    match reply {
        BootReply::Bus(op, reply) => {
            let through = op
                .response(
                    id,
                    &serde_json::from_str(&line).map_err(|_| StdioEnd::BootProtocol)?,
                )
                .ok_or(StdioEnd::BootProtocol)?;
            let _ = reply.send(through);
        }
        BootReply::LocalSpawn(reply) => {
            if nefor_protocol::executor_boot::decode_local_spawn_ack(&line) != Some(id) {
                return Err(StdioEnd::BootProtocol);
            }
            let _ = reply.send(());
        }
        BootReply::Register(reply) => {
            let receipt = RegisterReceipt::decode(&line)
                .filter(|receipt| receipt.request_id == id)
                .ok_or(StdioEnd::BootProtocol)?;
            let _ = reply.send(receipt.outcome);
        }
    }

    Ok(())
}

fn boot_read_end(frame: Option<(ConnectionId, ConnectionInbound)>) -> StdioEnd {
    match frame {
        Some((_, ConnectionInbound::Closed { reason })) => StdioEnd::Read(reason),
        None => StdioEnd::Read(ReaderEnd::Eof),
        Some((_, ConnectionInbound::Line(_))) => StdioEnd::BootProtocol,
    }
}

enum PendingReply {
    ClassifierWrite,
    LocalSpawn(NonZeroU64, oneshot::Sender<bool>, Option<bool>),
    Bus(
        NonZeroU64,
        BusOp,
        oneshot::Sender<BusReply>,
        Option<Result<usize, UnknownReason>>,
    ),
    Shutdown(
        NonZeroU64,
        oneshot::Sender<ShutdownReply>,
        Option<Result<(NonZeroU64, ShutdownAdmission), UnknownReason>>,
    ),
    Plugins(
        NonZeroU64,
        oneshot::Sender<PluginsReply>,
        Option<Result<Vec<PluginName>, UnknownReason>>,
    ),
    Settle(NonZeroU64, oneshot::Sender<Reply>, Option<AppendOutcome>),
    Deliver(
        NonZeroU64,
        oneshot::Sender<DeliveryReply>,
        Option<DeliveryOutcome>,
    ),
}

struct Pending {
    deadline: Option<Instant>,
    /// When the request was taken, to report one that waits long.
    since: Instant,
    reported: Option<Instant>,
    reply: PendingReply,
    slot: Option<OwnedSemaphorePermit>,
    write: Option<WriteFrame>,
}

impl Pending {
    fn settled(&self) -> bool {
        self.write.is_none()
            && match &self.reply {
                PendingReply::ClassifierWrite => true,
                PendingReply::LocalSpawn(_, _, ack) => ack.is_some(),
                PendingReply::Settle(_, _, outcome) => outcome.is_some(),
                PendingReply::Deliver(_, _, outcome) => outcome.is_some(),
                PendingReply::Plugins(_, _, outcome) => outcome.is_some(),
                PendingReply::Bus(_, _, _, outcome) => outcome.is_some(),
                PendingReply::Shutdown(_, _, outcome) => outcome.is_some(),
            }
    }

    fn complete(self) {
        drop(self.slot);
        match self.reply {
            PendingReply::ClassifierWrite => {}
            PendingReply::LocalSpawn(_, reply, ack) => {
                let _ = reply.send(ack.unwrap_or(false));
            }
            PendingReply::Settle(_, reply, outcome) => {
                let _ = reply.send(Ok(
                    outcome.unwrap_or(AppendOutcome::Unknown(UnknownReason::Disconnected))
                ));
            }
            PendingReply::Shutdown(_, reply, outcome) => {
                let _ = reply.send(Ok(outcome.unwrap_or(Err(UnknownReason::Disconnected))));
            }
            PendingReply::Plugins(_, reply, outcome) => {
                let _ = reply.send(Ok(outcome.unwrap_or(Err(UnknownReason::Disconnected))));
            }
            PendingReply::Bus(_, _, reply, outcome) => {
                let _ = reply.send(Ok(outcome.unwrap_or(Err(UnknownReason::Disconnected))));
            }
            PendingReply::Deliver(_, reply, outcome) => {
                let _ = reply.send(Ok(
                    outcome.unwrap_or(DeliveryOutcome::Unknown(UnknownReason::Disconnected))
                ));
            }
        }
    }
}

/// A request waits for its receipt as long as the connection lives. One that
/// waits long is reported, so a stuck broker stays visible; it is not ended.
fn report_waiting(active: &mut Pending) {
    use nefor_protocol::executor_lag::{REPORT_AFTER, REPORT_EVERY};
    let now = Instant::now();
    let waiting = now.saturating_duration_since(active.since);
    if waiting < REPORT_AFTER || active.reported.is_some_and(|at| now < at + REPORT_EVERY) {
        return;
    }
    active.reported = Some(now);
    tracing::warn!(
        waiting_ms = waiting.as_millis() as u64,
        writing = active.write.is_some(),
        "an executor request is still waiting for the broker's receipt"
    );
}

fn control_kind(line: &str) -> Option<String> {
    let env = serde_json::from_str::<Value>(line).ok()?;
    Some(env.get("body")?.get("kind")?.as_str()?.to_owned())
}

fn is_runtime_control(line: &str) -> bool {
    serde_json::from_str::<Value>(line).ok().is_some_and(|env| {
        matches!(
            env["body"]["kind"].as_str(),
            Some(
                DELIVER
                    | DELIVERY_OUTCOME
                    | PLUGINS
                    | PLUGINS_OUTCOME
                    | SHUTDOWN
                    | SHUTDOWN_OUTCOME
                    | classify::CLASSIFY
                    | classify::CANCEL
                    | classify::OUTCOME
                    | nefor_protocol::executor_boot::LOCAL_SPAWN
                    | nefor_protocol::executor_boot::LOCAL_SPAWN_ACK
            )
        )
    })
}

fn open(deadline: Option<Instant>) -> bool {
    deadline.is_none_or(|at| Instant::now() < at)
}

fn begin_runtime_request(
    last_id: &mut u64,
    deadline: Option<Instant>,
    encode: impl FnOnce(NonZeroU64) -> Result<String, nefor_protocol::frame::AdmissionError>,
) -> Result<(NonZeroU64, String), BeginError> {
    if !open(deadline) {
        return Err(BeginError::Expired);
    }
    let request_id = last_id
        .checked_add(1)
        .and_then(NonZeroU64::new)
        .ok_or(BeginError::Exhausted)?;
    let line = encode(request_id)?;
    *last_id = request_id.get();
    Ok((request_id, line))
}

struct WriteFrame {
    line: String,
    offset: usize,
}

impl WriteFrame {
    async fn send(&mut self, writer: &mut BoxedWriter) -> Result<(), WriterEnd> {
        // Keep the accepted byte offset across select cancellation. Never
        // resume on another stream or restart the write from byte zero.
        while self.offset < self.line.len() {
            let n = writer
                .write(&self.line.as_bytes()[self.offset..])
                .await
                .map_err(|_| WriterEnd::WriteIo)?;
            if n == 0 {
                return Err(WriterEnd::WriteIo);
            }
            self.offset += n;
        }
        writer.flush().await.map_err(|_| WriterEnd::FlushIo)
    }
}

struct Classification {
    id: NonZeroU64,
    deadline: Instant,
    reply: Option<ClassifyReply>,
    canceled: Option<oneshot::Receiver<()>>,
}

async fn drive(
    connection: ConnectionId,
    writer: BoxedWriter,
    (mut requests, mut classify_requests): (
        mpsc::Receiver<Request>,
        mpsc::UnboundedReceiver<ClassifyRequest>,
    ),
    mut deliveries: DeliverySender,
    mut frames: mpsc::Receiver<(ConnectionId, ConnectionInbound)>,
    config: bool,
    mut finished: Option<oneshot::Receiver<ShutdownFinished>>,
) -> StdioEnd {
    let mut writer = Some(writer);
    let mut accepted_shutdown = None;
    let mut requests_open = true;
    let mut pending: Option<Pending> = None;
    let mut last_runtime_id = 0;
    let mut classification: Option<Classification> = None;
    let mut classify_requests_open = true;
    let mut lag_check = tokio::time::interval(std::time::Duration::from_millis(500));
    lag_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let end = loop {
        if pending.as_ref().is_some_and(Pending::settled) {
            if let Some(active) = pending.take() {
                active.complete();
            }
            continue;
        }
        let deadline = pending.as_ref().and_then(|p| p.deadline);
        let accepting = pending.is_none() && writer.is_some() && requests_open;
        let classify_waiting = classification
            .as_ref()
            .is_some_and(|active| active.reply.is_some());
        let classify_accepting = accepting && classify_requests_open && classification.is_none();
        let write = pending.as_mut().and_then(|p| p.write.as_mut());
        let writing = write.is_some();
        tokio::select! {
            biased;
            // Ahead of the reader, so a flood cannot hide its own backlog.
            _ = lag_check.tick() => {
                deliveries.report_lag();
                if let Some(active) = pending.as_mut() { report_waiting(active); }
            }
            () = async { if let Some(at) = deadline { sleep_until(at).await; } }, if deadline.is_some() => {
                if let Some(active) = pending.as_mut() {
                    let partial = active.write.is_some();
                    match &mut active.reply {
                        PendingReply::ClassifierWrite => {},
                        PendingReply::LocalSpawn(_, _, ack) => *ack = Some(false),
                        PendingReply::Settle(_, _, outcome) => *outcome = Some(AppendOutcome::Unknown(UnknownReason::Deadline)),
                        PendingReply::Deliver(_, _, outcome) => *outcome = Some(DeliveryOutcome::Unknown(UnknownReason::Deadline)),
                        PendingReply::Plugins(_, _, outcome) => *outcome = Some(Err(UnknownReason::Deadline)),
                        PendingReply::Bus(_, _, _, outcome) => *outcome = Some(Err(UnknownReason::Deadline)),
                        PendingReply::Shutdown(_, _, outcome) => *outcome = Some(Err(UnknownReason::Deadline)),
                    }
                    if partial { break StdioEnd::WriteDeadline; }
                }
            }
            failure = async {
                let Some(active) = &mut classification else { return "classifier is not available"; };
                tokio::select! {
                    biased;
                    _ = sleep_until(active.deadline) => "classifier deadline expired",
                    () = async {
                        if let Some(canceled) = active.canceled.as_mut() {
                            if canceled.await.is_ok() { return; }
                            active.canceled = None;
                        }
                        std::future::pending::<()>().await;
                    } => "classifier canceled",
                }
            }, if classify_waiting && accepting => {
                // Cancellation settles the caller, not the broker's child.
                // Keep the slot until the broker reports that flight's outcome.
                if let Some(active) = &mut classification {
                    if let Some(reply) = active.reply.take() {
                        let _ = reply.send(ClassificationOutcome::unavailable(failure));
                    }
                    if accepted_shutdown.is_none() {
                        if let Ok((_, line)) = begin_runtime_request(&mut last_runtime_id, None, |id| classify::cancel(id, active.id)) {
                            // Use the ordinary serialized writer, not a second pipe writer.
                            pending = Some(Pending {
                                reply: PendingReply::ClassifierWrite, slot: None,
                                deadline: None, since: Instant::now(), reported: None,
                                write: Some(WriteFrame { line, offset: 0 }),
                            });
                        }
                    }
                }
            }
            result = async { match (write, writer.as_mut()) {
                (Some(frame), Some(writer)) => frame.send(writer).await,
                _ => Ok(()),
            } }, if writing => {
                if let Err(reason) = result { break StdioEnd::Write(reason); }
                if let Some(active) = &mut pending { active.write = None; }
            }
            () = deliveries.tx.closed() => break StdioEnd::DeliveryClosed,
            frame = frames.recv() => match frame {
                Some((id, ConnectionInbound::Line(line))) => {
                    if config && is_runtime_control(&line) {
                        if let Some((request_id, outcome)) = classify::decode(&line) {
                            if id == connection && accepted_shutdown.is_none() && classification.as_ref().is_some_and(|active| active.id == request_id) {
                                if let Some(active) = classification.take() {
                                    if let Some(reply) = active.reply {
                                        let outcome = if Instant::now() < active.deadline { outcome } else {
                                            ClassificationOutcome::unavailable("classifier deadline expired")
                                        };
                                        let _ = reply.send(outcome);
                                    }
                                }
                            }
                            continue;
                        }
                        if let Some(Pending { deadline, reply: PendingReply::Deliver(request_id, _, outcome), .. }) = &mut pending {
                            if id == connection && outcome.is_none() && open(*deadline) {
                                if let Some(response) = DeliveryResponse::decode(&line).filter(|response| response.request_id == *request_id) {
                                    *outcome = Some(DeliveryOutcome::Admission(response.admission));
                                }
                            }
                        }
                        if let Some(Pending { deadline, reply: PendingReply::Shutdown(request_id, _, outcome), .. }) = &mut pending {
                            if id == connection && outcome.is_none() && open(*deadline) {
                                if let Some(response) = ShutdownResponse::decode(&line).filter(|response| response.request_id == *request_id) {
                                    if matches!(response.admission, ShutdownAdmission::Accepted | ShutdownAdmission::AcceptedDrainingActions) {
                                        accepted_shutdown = Some(response.request_id);
                                    }
                                    *outcome = Some(Ok((response.request_id, response.admission)));
                                }
                            }
                        }
                        if let Some(Pending { deadline, reply: PendingReply::Plugins(request_id, _, outcome), .. }) = &mut pending {
                            if id == connection && outcome.is_none() && open(*deadline) {
                                if let Some(response) = PluginsResponse::decode(&line).filter(|response| response.request_id == *request_id) {
                                    *outcome = Some(Ok(response.names));
                                }
                            }
                        }
                        if let Some(Pending { deadline, reply: PendingReply::LocalSpawn(request_id, _, ack), .. }) = &mut pending {
                            if id == connection && open(*deadline)
                                && nefor_protocol::executor_boot::decode_local_spawn_ack(&line) == Some(*request_id) {
                                *ack = Some(true);
                            }
                        }
                        continue;
                    }
                    if let Ok(frame) = serde_json::from_str::<BusFrame>(&line) {
                        match frame {
                            BusFrame::Entry { .. } | BusFrame::Observation { .. } => {
                                if deliveries.send(line).is_err() { break StdioEnd::DeliveryClosed; }
                            }
                            _ => {
                                if let Some(Pending { deadline: pending_deadline, reply: PendingReply::Bus(request_id, op, _, outcome), .. }) = &mut pending {
                                    if outcome.is_none() && open(*pending_deadline) {
                                        *outcome = op.response(*request_id, &frame).map(Ok);
                                    }
                                }
                            }
                        }
                        continue;
                    }
                    if matches!(control_kind(&line).as_deref(), Some(EXECUTOR_APPEND_OUTCOME | ACTION_SETTLE)) {
                        if let Some(Pending { deadline, reply: PendingReply::Settle(request_id, _, outcome), .. }) = &mut pending {
                            if id == connection && outcome.is_none() && open(*deadline) {
                                *outcome = decode_settlement(&line, *request_id);
                            }
                        }
                    } else if deliveries.send(line).is_err() {
                        break StdioEnd::DeliveryClosed;
                    }
                }
                Some((_, ConnectionInbound::Closed { reason })) => break StdioEnd::Read(reason),
                None => break StdioEnd::Read(ReaderEnd::Eof),
            },
            result = async {
                match finished.as_mut() {
                    Some(finished) => finished.await.ok(),
                    None => std::future::pending().await,
                }
            } => {
                let Some(completion) = result.filter(|finished| Some(finished.request_id) == accepted_shutdown) else {
                    finished = None;
                    continue;
                };
                let Some(writer) = writer.as_mut() else { break StdioEnd::DeliveryClosed; };
                let mut frame = WriteFrame { line: completion.encode(), offset: 0 };
                break match frame.send(writer).await {
                    Ok(()) => StdioEnd::ShutdownFinished,
                    Err(error) => StdioEnd::Write(error),
                };
            },
            request = requests.recv(), if accepting => {
                let Some(Request { operation, deadline, slot }) = request else {
                    // Close only the write half. Trailing ordinary deliveries
                    // still arrive in order until the peer closes stdout.
                    requests_open = false;
                    if accepted_shutdown.is_none() { writer = None; }
                    continue;
                };
                let settle_in_drain = match &operation {
                    Operation::Settle(decision, _) => {
                        if accepted_shutdown != Some(decision.shutdown_id) {
                            refuse_closed_request(operation);
                            continue;
                        }
                        true
                    }
                    _ => false,
                };
                if accepted_shutdown.is_some() && !settle_in_drain {
                    refuse_closed_request(operation);
                    continue;
                }
                let (line, reply) = match operation {
                    Operation::LocalSpawn(reply) => match begin_runtime_request(&mut last_runtime_id, deadline, |id| Ok(nefor_protocol::executor_boot::encode_local_spawn(id))) {
                        Ok((id, line)) => (line, PendingReply::LocalSpawn(id, reply, None)),
                        Err(_) => { drop(slot); let _ = reply.send(false); continue; }
                    },
                    Operation::Settle(decision, reply) => match begin_runtime_request(&mut last_runtime_id, deadline, |id| encode_settlement(id, decision)) {
                        Ok((id, line)) => (line, PendingReply::Settle(id, reply, None)),
                        Err(error) => { drop(slot); let _ = reply.send(Err(error)); continue; }
                    },
                    Operation::Shutdown(code, reason, grace_ms, finalize_session, reply) => match begin_runtime_request(&mut last_runtime_id, deadline, |request_id| Ok(ShutdownRequest { request_id, code, reason, grace_ms, finalize_session }.encode())) {
                        Ok((id, line)) => (line, PendingReply::Shutdown(id, reply, None)),
                        Err(error) => { drop(slot); let _ = reply.send(Err(error)); continue; }
                    },
                    Operation::Plugins(reply) => match begin_runtime_request(&mut last_runtime_id, deadline, |request_id| Ok(PluginsRequest { request_id }.encode())) {
                        Ok((id, line)) => (line, PendingReply::Plugins(id, reply, None)),
                        Err(error) => { drop(slot); let _ = reply.send(Err(error)); continue; }
                    },
                    Operation::Bus(body, reply) => {
                        let op = body.operation();
                        match begin_runtime_request(&mut last_runtime_id, deadline, |id| Ok(body.encode(id))) {
                            Ok((id, line)) => (line, PendingReply::Bus(id, op, reply, None)),
                            Err(error) => { drop(slot); let _ = reply.send(Err(error)); continue; }
                        }
                    },
                    Operation::Deliver(target, delivery, reply) => match begin_runtime_request(&mut last_runtime_id, deadline, |request_id| Ok(DeliveryRequest { request_id, target, delivery }.encode())) {
                        Ok((id, line)) => (line, PendingReply::Deliver(id, reply, None)),
                        Err(error) => { drop(slot); let _ = reply.send(Err(error)); continue; }
                    },
                };
                pending = Some(Pending {
                    reply, slot: Some(slot), deadline, since: Instant::now(), reported: None,
                    write: Some(WriteFrame { line, offset: 0 }),
                });
            }
            request = classify_requests.recv(), if classify_accepting => {
                let Some(ClassifyRequest { argv, budget, input, reply, mut canceled }) = request else {
                    classify_requests_open = false;
                    continue;
                };
                if !config || accepted_shutdown.is_some() {
                    let _ = reply.send(ClassificationOutcome::unavailable("classifier is closed"));
                    continue;
                }
                if canceled.try_recv().is_ok() {
                    let _ = reply.send(ClassificationOutcome::unavailable("classifier canceled"));
                    continue;
                }
                // Time waiting behind an earlier classification is not time
                // spent classifying this command.
                let at = Instant::now() + budget;
                match begin_runtime_request(&mut last_runtime_id, Some(at), |id| classify::classify(id, argv, budget.as_millis().try_into().unwrap_or(u64::MAX), input)) {
                    Ok((id, line)) => {
                        classification = Some(Classification { id, deadline: at, reply: Some(reply), canceled: Some(canceled) });
                        pending = Some(Pending { reply: PendingReply::ClassifierWrite, slot: None, deadline: Some(at), since: Instant::now(), reported: None, write: Some(WriteFrame { line, offset: 0 }) });
                    }
                    Err(err) => {
                        let _ = reply.send(ClassificationOutcome::unavailable(format!("classifier request not submitted: {err:?}")));
                    }
                }
            }
        }
    };
    requests.close();
    // Publish closure to the ordered consumer before waking an RPC waiter.
    drop(deliveries);
    if let Some(active) = pending {
        active.complete();
    }
    while let Ok(request) = requests.try_recv() {
        refuse_closed_request(request.operation);
    }
    end
}

fn refuse_closed_request(operation: Operation) {
    match operation {
        Operation::LocalSpawn(reply) => {
            let _ = reply.send(false);
        }
        Operation::Settle(_, reply) => {
            let _ = reply.send(Err(BeginError::Closed));
        }
        Operation::Shutdown(_, _, _, _, reply) => {
            let _ = reply.send(Err(BeginError::Closed));
        }
        Operation::Bus(_, reply) => {
            let _ = reply.send(Err(BeginError::Closed));
        }
        Operation::Plugins(reply) => {
            let _ = reply.send(Err(BeginError::Closed));
        }
        Operation::Deliver(_, _, reply) => {
            let _ = reply.send(Err(BeginError::Closed));
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
