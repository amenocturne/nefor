//! Stdio client for the generic bus. The two pipe tasks do not enter Lua.

use std::{
    collections::HashMap,
    num::NonZeroU64,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};

use nefor_protocol::{
    bus::{BusCommand, BusFrame},
    frame::{BoxedReader, BoxedWriter},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::{mpsc, oneshot},
};

#[derive(Clone, Default)]
struct Replies(Arc<Mutex<HashMap<NonZeroU64, oneshot::Sender<BusFrame>>>>);

impl Replies {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<NonZeroU64, oneshot::Sender<BusFrame>>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }
}

type Outbound = (BusCommand, Option<oneshot::Sender<()>>);

#[derive(Clone)]
pub(crate) struct Client {
    next_id: Arc<AtomicU64>,
    commands: mpsc::UnboundedSender<Outbound>,
    replies: Replies,
}

impl Client {
    pub(crate) fn request(
        &self,
        make: impl FnOnce(NonZeroU64) -> BusCommand,
    ) -> mlua::Result<BusFrame> {
        let id = NonZeroU64::new(self.next_id.fetch_add(1, Ordering::Relaxed) + 1)
            .expect("nonzero request ID");
        let (reply, result) = oneshot::channel();
        {
            let mut pending = self.replies.lock();
            pending.insert(id, reply);
            if self.commands.send((make(id), None)).is_err() {
                pending.remove(&id);
                return Err(mlua::Error::runtime(
                    "bus command not submitted: disconnected",
                ));
            }
        }
        result
            .blocking_recv()
            .map_err(|_| mlua::Error::runtime("bus outcome unknown: disconnected"))
    }

    pub(crate) fn exit(&self, code: i32) -> mlua::Result<()> {
        let (flushed, written) = oneshot::channel();
        self.commands
            .send((BusCommand::Exit { code }, Some(flushed)))
            .map_err(|_| mlua::Error::runtime("exit not submitted: disconnected"))?;
        // Local write completion, not a reply from the engine. Init may
        // return immediately after requesting exit, with no dispatch function.
        written
            .blocking_recv()
            .map_err(|_| mlua::Error::runtime("exit not written: disconnected"))
    }
}

pub(crate) struct Stdio {
    commands: mpsc::UnboundedReceiver<Outbound>,
    replies: Replies,
    frames: mpsc::UnboundedSender<BusFrame>,
}

impl Stdio {
    pub(crate) fn new() -> (Self, Client, mpsc::UnboundedReceiver<BusFrame>) {
        let (commands_tx, commands) = mpsc::unbounded_channel();
        let (frames, deliveries) = mpsc::unbounded_channel();
        let replies = Replies::default();
        let client = Client {
            next_id: Arc::new(AtomicU64::new(0)),
            commands: commands_tx,
            replies: replies.clone(),
        };
        (
            Self {
                commands,
                replies,
                frames,
            },
            client,
            deliveries,
        )
    }

    pub(crate) async fn run(self, reader: BoxedReader, writer: BoxedWriter) -> std::io::Result<()> {
        let Self {
            commands,
            replies,
            frames,
        } = self;
        let result = tokio::select! {
            result = read(reader, &replies, frames) => result,
            result = write(writer, commands) => result,
        };
        replies.lock().clear();
        result
    }
}

async fn read(
    reader: BoxedReader,
    replies: &Replies,
    frames: mpsc::UnboundedSender<BusFrame>,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line).await? != 0 {
        if line.last() != Some(&b'\n') {
            // EOF before the delimiter cannot complete a request.
            break;
        }
        let frame = serde_json::from_slice::<BusFrame>(&line)?;
        line.clear();
        let id = match &frame {
            BusFrame::Published { request_id, .. }
            | BusFrame::Reading { request_id, .. }
            | BusFrame::ProcessResult { request_id, .. }
            | BusFrame::Peers { request_id, .. } => *request_id,
            BusFrame::Entry { .. } | BusFrame::Observation { .. } => {
                if frames.send(frame).is_err() {
                    break;
                }
                continue;
            }
        };
        if let Some(reply) = replies.lock().remove(&id) {
            let _ = reply.send(frame);
        }
    }
    Ok(())
}

async fn write(
    mut writer: BoxedWriter,
    mut commands: mpsc::UnboundedReceiver<Outbound>,
) -> std::io::Result<()> {
    while let Some((command, flushed)) = commands.recv().await {
        let mut line = serde_json::to_vec(&command)?;
        line.push(b'\n');
        writer.write_all(&line).await?;
        writer.flush().await?;
        if let Some(flushed) = flushed {
            let _ = flushed.send(());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
