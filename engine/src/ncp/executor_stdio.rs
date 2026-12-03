//! Executor side of one owned NCP stdio connection. This drives only the
//! pipes: the caller owns process invocation, Lua dispatch, and OS wait.

use std::num::{NonZeroU64, NonZeroUsize};
use std::sync::Arc;

use serde_json::{Map, Value};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit, Semaphore, TryAcquireError};
use tokio::time::{sleep_until, timeout_at, Instant};

use super::connection::{run_framed_reader, ConnectionId, ConnectionInbound, ReaderEnd, WriterEnd};
use super::executor_append::{
    AppendMatcher, AppendOperation, AppendOutcome, BeginError, RawAppend, UnknownReason,
};
use super::executor_boot::{
    LogTailReceipt, RegisterOutcome, RegisterReceipt, SeedOutcome, SeedReceipt,
};
use super::transport::{BoxedReader, BoxedWriter};

pub(crate) struct BootRequest {
    pub(crate) id: NonZeroU64,
    pub(crate) line: String,
    pub(crate) deadline: Instant,
    pub(crate) reply: BootReply,
}

pub(crate) enum BootReply {
    Seed {
        through: usize,
        reply: oneshot::Sender<SeedOutcome>,
    },
    Register(oneshot::Sender<RegisterOutcome>),
    LogTail(oneshot::Sender<usize>),
}

type Reply = Result<AppendOutcome, BeginError>;

struct Request {
    operation: AppendOperation,
    deadline: Instant,
    reply: oneshot::Sender<Reply>,
    slot: OwnedSemaphorePermit,
}

/// The append handle can be used while the driver and delivery consumer run
/// independently. Dropping a reply receiver does not cancel its submission.
pub struct AppendClient {
    requests: mpsc::Sender<Request>,
    slot: Arc<Semaphore>,
}

impl AppendClient {
    /// A busy or closed connection never enqueues a second submission. The
    /// absolute deadline includes time between enqueue and the first write.
    pub async fn append(&self, event: Map<String, Value>, deadline: Instant) -> Reply {
        self.submit(AppendOperation::Event(event), deadline)?
            .await
            .unwrap_or(Ok(AppendOutcome::Unknown(UnknownReason::Disconnected)))
    }

    /// Only for a synchronous owner thread, never the driver's runtime.
    /// The driver settles the one-shot on receipt, deadline or disconnect.
    pub(crate) fn append_blocking(&self, event: Map<String, Value>, deadline: Instant) -> Reply {
        self.submit_blocking(AppendOperation::Event(event), deadline)
    }

    pub(crate) fn raw_append_blocking(
        &self,
        payload: String,
        target: Option<String>,
        deadline: Instant,
    ) -> Reply {
        self.submit_blocking(
            AppendOperation::Raw(RawAppend { payload, target }),
            deadline,
        )
    }

    fn submit_blocking(&self, operation: AppendOperation, deadline: Instant) -> Reply {
        self.submit(operation, deadline)?
            .blocking_recv()
            .unwrap_or(Ok(AppendOutcome::Unknown(UnknownReason::Disconnected)))
    }

    fn submit(
        &self,
        operation: AppendOperation,
        deadline: Instant,
    ) -> Result<oneshot::Receiver<Reply>, BeginError> {
        if self.requests.is_closed() {
            return Err(BeginError::Closed);
        }
        let slot = Arc::clone(&self.slot)
            .try_acquire_owned()
            .map_err(|e| match e {
                TryAcquireError::Closed => BeginError::Closed,
                TryAcquireError::NoPermits => BeginError::Pending,
            })?;
        let (reply, result) = oneshot::channel();
        self.requests
            .try_send(Request {
                operation,
                deadline,
                reply,
                slot,
            })
            .map_err(|e| match e {
                mpsc::error::TrySendError::Closed(_) => BeginError::Closed,
                mpsc::error::TrySendError::Full(_) => BeginError::Pending,
            })?;
        Ok(result)
    }
}

/// How the pipes stopped, not an OS exit status or broker drain result.
#[derive(Debug)]
pub enum StdioEnd {
    Read(ReaderEnd),
    Write(WriterEnd),
    WriteDeadline,
    DeliveryClosed,
    DeliveryOverflow,
    BootProtocol,
    BootRequestDeadline,
}

pub struct ExecutorStdio {
    reader: BoxedReader,
    writer: BoxedWriter,
    requests: mpsc::Receiver<Request>,
    deliveries: mpsc::Sender<String>,
}

impl ExecutorStdio {
    /// Pass the exclusively owned, asynchronously pollable stdio halves for
    /// the broker connection. The delivery consumer must drain the bounded
    /// FIFO independently of append settlement. Overflow ends the connection
    /// explicitly, rather than silently dropping a row or stalling the timer.
    pub fn new(
        reader: BoxedReader,
        writer: BoxedWriter,
        delivery_capacity: NonZeroUsize,
    ) -> (Self, AppendClient, mpsc::Receiver<String>) {
        let (tx, requests) = mpsc::channel(1);
        let (deliveries, rx) = mpsc::channel(delivery_capacity.get());
        let client = AppendClient {
            requests: tx,
            slot: Arc::new(Semaphore::new(1)),
        };
        (
            Self {
                reader,
                writer,
                requests,
                deliveries,
            },
            client,
            rx,
        )
    }

    /// Run once. Both pipe halves are dropped on return or cancellation.
    pub async fn run(self) -> StdioEnd {
        self.run_inner(None).await
    }

    pub(crate) async fn run_config(
        self,
        ready: oneshot::Receiver<()>,
        boot_requests: mpsc::Receiver<BootRequest>,
    ) -> StdioEnd {
        self.run_inner(Some((ready, boot_requests))).await
    }

    async fn run_inner(
        self,
        boot: Option<(oneshot::Receiver<()>, mpsc::Receiver<BootRequest>)>,
    ) -> StdioEnd {
        let Self {
            reader,
            mut writer,
            requests,
            deliveries,
        } = self;
        let connection = ConnectionId::next();
        let (tx, rx) = mpsc::channel(1);
        let read = run_framed_reader(connection, reader, tx);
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
                    line: super::executor_boot::ready_line() + "\n",
                    offset: 0,
                };
                if let Err(error) = frame.send(&mut writer).await {
                    return StdioEnd::Write(error);
                }
                match rx.recv().await {
                    Some((id, ConnectionInbound::Line(line)))
                        if id == connection && super::executor_boot::is_accepted(&line) => {}
                    other => return boot_read_end(other),
                }
            }
            drive(connection, writer, requests, deliveries, rx).await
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
    let BootRequest {
        id,
        line,
        deadline,
        reply,
    } = request;
    if Instant::now() >= deadline {
        return Err(StdioEnd::BootRequestDeadline);
    }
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
    let line = timeout_at(deadline, exchange)
        .await
        .map_err(|_| StdioEnd::BootRequestDeadline)??;
    if Instant::now() >= deadline {
        return Err(StdioEnd::BootRequestDeadline);
    }
    match reply {
        BootReply::Seed { through, reply } => {
            let receipt = SeedReceipt::decode(&line)
                .filter(|receipt| receipt.request_id == id)
                .ok_or(StdioEnd::BootProtocol)?;
            if matches!(receipt.outcome, SeedOutcome::Seeded { through: actual } if actual != through)
            {
                return Err(StdioEnd::BootProtocol);
            }
            let _ = reply.send(receipt.outcome);
        }
        BootReply::LogTail(reply) => {
            let receipt = LogTailReceipt::decode(&line)
                .filter(|receipt| receipt.request_id == id)
                .ok_or(StdioEnd::BootProtocol)?;
            let _ = reply.send(receipt.through);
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

struct Pending {
    deadline: Instant,
    reply: oneshot::Sender<Reply>,
    slot: OwnedSemaphorePermit,
    write: Option<WriteFrame>,
    outcome: Option<AppendOutcome>,
}

impl Pending {
    fn complete(self, outcome: AppendOutcome) {
        drop(self.slot);
        let _ = self.reply.send(Ok(outcome));
    }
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

async fn drive(
    connection: ConnectionId,
    writer: BoxedWriter,
    mut requests: mpsc::Receiver<Request>,
    deliveries: mpsc::Sender<String>,
    mut frames: mpsc::Receiver<(ConnectionId, ConnectionInbound)>,
) -> StdioEnd {
    let mut writer = Some(writer);
    let mut matcher = AppendMatcher::new(connection);
    let mut pending: Option<Pending> = None;
    let end = loop {
        if let Some(mut active) = pending.take() {
            if active.write.is_none() {
                if let Some(outcome) = active.outcome.take() {
                    active.complete(outcome);
                    continue;
                }
            }
            pending = Some(active);
        }
        let deadline = pending.as_ref().map(|p| p.deadline);
        let accepting = pending.is_none() && writer.is_some();
        let write = pending.as_mut().and_then(|p| p.write.as_mut());
        let writing = write.is_some();
        tokio::select! {
            biased;
            () = async { if let Some(at) = deadline { sleep_until(at).await; } }, if deadline.is_some() => {
                if let Some(active) = pending.as_mut() {
                    if active.write.is_some() { break StdioEnd::WriteDeadline; }
                    active.outcome = matcher.expire(Instant::now().into_std());
                }
            }
            result = async { match (write, writer.as_mut()) {
                (Some(frame), Some(writer)) => frame.send(writer).await,
                _ => Ok(()),
            } }, if writing => {
                if let Err(reason) = result { break StdioEnd::Write(reason); }
                if let Some(active) = &mut pending { active.write = None; }
            }
            () = deliveries.closed() => break StdioEnd::DeliveryClosed,
            frame = frames.recv() => match frame {
                Some((id, ConnectionInbound::Line(line))) => {
                    let observed = matcher.observe(id, &line, Instant::now().into_std());
                    if let Some(outcome) = observed.settlement {
                        if let Some(active) = &mut pending { active.outcome = Some(outcome); }
                    }
                    if observed.delivery.is_some() {
                        match deliveries.try_send(line) {
                            Ok(()) => {},
                            Err(mpsc::error::TrySendError::Full(_)) => break StdioEnd::DeliveryOverflow,
                            Err(mpsc::error::TrySendError::Closed(_)) => break StdioEnd::DeliveryClosed,
                        }
                    }
                }
                Some((_, ConnectionInbound::Closed { reason })) => break StdioEnd::Read(reason),
                None => break StdioEnd::Read(ReaderEnd::Eof),
            },
            request = requests.recv(), if accepting => {
                let Some(Request { operation, deadline, reply, slot }) = request else {
                    // Close only the write half. Trailing ordinary deliveries
                    // still arrive in order until the peer closes stdout.
                    writer = None;
                    continue;
                };
                match matcher.begin_operation(operation, Instant::now().into_std(), deadline.into_std()) {
                    Ok(line) => pending = Some(Pending {
                        reply, slot, deadline, outcome: None,
                        write: Some(WriteFrame { line, offset: 0 }),
                    }),
                    Err(error) => {
                        drop(slot);
                        let _ = reply.send(Err(error));
                    }
                }
            }
        }
    };
    requests.close();
    // Publish closure to the ordered consumer before waking an RPC waiter.
    // A buffered prefix is not a usable continuation after transport loss.
    drop(deliveries);
    if let Some(mut active) = pending {
        let outcome = active
            .outcome
            .take()
            .or_else(|| matcher.disconnect(connection, Instant::now().into_std()))
            .unwrap_or(AppendOutcome::Unknown(UnknownReason::Disconnected));
        active.complete(outcome);
    }
    while let Ok(request) = requests.try_recv() {
        let _ = request.reply.send(Err(BeginError::Closed));
    }
    end
}

#[cfg(all(test, unix))]
mod tests;
