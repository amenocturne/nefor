//! The executor's end of the engine's socket.

use std::sync::mpsc as blocking;

use nefor::{
    messages::{write_messages, MessageReader, Outbound},
    protocol::{BusCommand, BusFrame, ProcessError},
};
use tokio::{
    net::UnixStream,
    sync::{mpsc, oneshot},
};

/// Sends commands and waits for their answers. There is one, on the thread
/// that owns Lua, and it asks one thing at a time.
pub(crate) struct EngineClient {
    commands: mpsc::UnboundedSender<Outbound<BusCommand>>,
    answers: blocking::Receiver<BusFrame>,
}

/// The rows and observations that the engine sends without being asked.
pub(crate) type Told = mpsc::UnboundedReceiver<BusFrame>;

/// The future carries the messages. It ends when the engine closes the socket.
pub(crate) fn connect(
    socket: UnixStream,
) -> (
    EngineClient,
    Told,
    impl std::future::Future<Output = std::io::Result<()>>,
) {
    let (from_engine, to_engine) = socket.into_split();
    let (commands, queued) = mpsc::unbounded_channel();
    let (answer, answers) = blocking::channel();
    let (tell, told) = mpsc::unbounded_channel();
    let read = async move {
        let mut frames = MessageReader::new(from_engine);
        while let Some(frame) = frames.next().await? {
            // Whoever does not listen any more needs nothing from us either.
            let _ = match frame {
                BusFrame::Entry { .. } | BusFrame::Observation { .. } => {
                    tell.send(frame).map_err(|_| ())
                }
                BusFrame::Published { .. }
                | BusFrame::Reading { .. }
                | BusFrame::ProcessResult { .. } => answer.send(frame).map_err(|_| ()),
            };
        }
        Ok(())
    };
    let carry = async move {
        tokio::select! {
            result = read => result,
            // That there is nothing more to write is no reason to stop: the Lua
            // thread is about to say how the config ended.
            Err(error) = write_messages(to_engine, queued) => Err(error),
        }
    };
    (EngineClient { commands, answers }, told, carry)
}

impl EngineClient {
    fn ask(&self, message: BusCommand) -> mlua::Result<BusFrame> {
        let command = Outbound {
            message,
            written: None,
        };
        self.commands
            .send(command)
            .map_err(|_| mlua::Error::runtime("bus command not submitted: disconnected"))?;
        self.answers
            .recv()
            .map_err(|_| mlua::Error::runtime("bus outcome unknown: disconnected"))
    }

    /// Append rows to the log. Returns its length then.
    pub(crate) fn publish(&self, batch: Vec<String>) -> mlua::Result<usize> {
        match self.ask(BusCommand::Publish { batch })? {
            BusFrame::Published { through } => Ok(through),
            other => Err(unexpected(&other)),
        }
    }

    /// Ask for every row from the first on.
    pub(crate) fn read_log(&self) -> mlua::Result<()> {
        let position = std::num::NonZeroUsize::MIN;
        match self.ask(BusCommand::ReadFrom { position })? {
            BusFrame::Reading { .. } => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    /// Start, write to, close or kill a program.
    pub(crate) fn program(&self, command: BusCommand) -> mlua::Result<Result<(), ProcessError>> {
        match self.ask(command)? {
            BusFrame::ProcessResult { error } => Ok(error.map_or(Ok(()), Err)),
            other => Err(unexpected(&other)),
        }
    }

    /// Returns when the engine can read it, because this process may end next.
    pub(crate) fn exit(&self, code: i32) -> mlua::Result<()> {
        let (written, is_written) = oneshot::channel();
        self.commands
            .send(Outbound {
                message: BusCommand::Exit { code },
                written: Some(written),
            })
            .map_err(|_| mlua::Error::runtime("exit not submitted: disconnected"))?;
        is_written
            .blocking_recv()
            .map_err(|_| mlua::Error::runtime("exit not written: disconnected"))
    }
}

fn unexpected(answer: &BusFrame) -> mlua::Error {
    mlua::Error::runtime(format!("unexpected answer from the engine: {answer:?}"))
}
