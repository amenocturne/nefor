//! One engine connection. Display and input frames stay opaque to the wrapper.
use crate::{Handoff, Session};
use anyhow::{ensure, Context, Result};
use nefor_plugin_sdk::MAX_FRAME_BYTES;
use std::{future::Future, io, time::Duration};
use tokio::{
    io::{
        AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt,
        BufReader,
    },
    time::{timeout_at, Instant},
};

// Only active writes have this clock. Backpressure with no byte progress is
// an explicit channel failure, even if neither peer has closed its stream.
const WRITE_STALL: Duration = Duration::from_secs(5);
const ACK: &[u8] = b"{\"accepted\":true}\n";
const QUIT: &[u8] = b"{\"frontend_quit\":true}\n";

pub(crate) enum End {
    Closed,
    Handoff(Session),
    FrontendExitedDuringHandoff(Result<()>),
}

struct WriteProgress {
    bytes: Vec<u8>,
    offset: usize,
    deadline: Instant,
}

impl WriteProgress {
    fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            offset: 0,
            deadline: Instant::now() + WRITE_STALL,
        }
    }

    // Each operation is cancellation safe: losing select does not forget a
    // partial write or extend the stall clock. Zero here means flush completed.
    async fn step(&self, out: &mut (impl AsyncWrite + Unpin), draining: bool) -> Result<usize> {
        let bytes = &self.bytes;
        let step = async {
            if self.offset == bytes.len() {
                out.flush().await?;
                Ok::<_, io::Error>(0)
            } else {
                let size = out.write(&bytes[self.offset..]).await?;
                if size == 0 {
                    return Err(io::ErrorKind::WriteZero.into());
                }
                Ok(size)
            }
        };
        if draining {
            // EOF/handoff already armed the supervisor's fixed deadline.
            Ok(step.await?)
        } else {
            Ok(timeout_at(self.deadline, step)
                .await
                .context("private channel write stalled")??)
        }
    }

    fn advance(&mut self, size: usize) {
        self.offset += size;
        self.deadline = Instant::now() + WRITE_STALL;
    }
}

#[derive(Clone, Copy)]
enum EngineWrite {
    Input,
    Ack,
    Quit,
}

fn broken_pipe(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<io::Error>()
        .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
}

enum Read {
    Eof,
    Buffered,
    Frame,
}

async fn read_or_peek(
    incoming: &mut (impl AsyncBufRead + Unpin),
    line: &mut Vec<u8>,
    read: bool,
) -> io::Result<Read> {
    if !read {
        return Ok(
            if incoming.fill_buf().await?.is_empty() && line.is_empty() {
                Read::Eof
            } else {
                // A partial frame still needs normal framing validation.
                Read::Buffered
            },
        );
    }
    incoming
        .take((MAX_FRAME_BYTES - line.len()) as u64)
        .read_until(b'\n', line)
        .await?;
    Ok(if line.is_empty() {
        Read::Eof
    } else {
        Read::Frame
    })
}

// The engine uses the same connector for display, input and handoff. The
// wrapper acknowledges the requested arguments but does not replace the child
// until the child has exited successfully.
pub(crate) async fn relay<E, I, O>(
    engine: E,
    mut frontend_in: I,
    // The TUI survives handoff; so does any input prefix already consumed.
    frontend_line: &mut Vec<u8>,
    mut frontend_out: O,
    frontend_exited: impl Future<Output = Result<()>>,
    start_teardown: impl Fn(),
) -> Result<End>
where
    E: AsyncRead + AsyncWrite + Unpin,
    I: AsyncBufRead + Unpin,
    O: AsyncWrite + Unpin,
{
    let (read, mut write) = tokio::io::split(engine);
    let mut engine_in = BufReader::new(read);
    // One frame per direction, plus the fixed BufReader buffers. A peek while
    // the slot is occupied can see immediate EOF, but cannot see EOF behind
    // unread bytes. Never consume those bytes just to hunt for EOF.
    let mut engine_line = Vec::new();
    let mut engine_buffered = false;
    let mut frontend_buffered = false;
    let mut engine_eof = false;
    let mut frontend_eof = false;
    let mut display: Option<WriteProgress> = None;
    let mut outbound: Option<(EngineWrite, WriteProgress)> = None;
    let mut pending = None;
    tokio::pin!(frontend_exited);
    let mut frontend_done = false;
    let mut handoff_exit = None;
    let mut display_open = true;
    loop {
        if engine_eof && display.is_none() && outbound.is_none() && (!frontend_eof || frontend_done)
        {
            return Ok(match (handoff_exit, pending) {
                (Some(status), _) => End::FrontendExitedDuringHandoff(status),
                (None, Some(session)) => End::Handoff(session),
                (None, None) => End::Closed,
            });
        }
        let writing_display = display.is_some();
        // Do not process a handoff ahead of an earlier display flush or an
        // earlier selected input. No frame after a handoff passes its ACK.
        let read_engine = !engine_eof
            && !writing_display
            && outbound.is_none()
            && (!frontend_eof || frontend_done);
        let frontend_active = !engine_eof && !frontend_eof && !frontend_done && pending.is_none();
        let read_frontend = frontend_active && outbound.is_none();
        let draining = engine_eof || frontend_eof || pending.is_some();
        tokio::select! {
            status = &mut frontend_exited, if !frontend_done &&
                (pending.is_some() || (frontend_eof && outbound.is_none())) => {
                frontend_done = true;
                display_open = false;
                display = None;
                if pending.is_some() {
                    handoff_exit = Some(status);
                } else {
                    status?;
                    outbound = Some((EngineWrite::Quit, WriteProgress::new(QUIT.to_vec())));
                }
            }
            incoming = read_or_peek(&mut engine_in, &mut engine_line, read_engine),
                if !engine_eof && (read_engine || !engine_buffered) => match incoming? {
                Read::Eof => {
                    engine_eof = true;
                    start_teardown();
                }
                Read::Buffered => engine_buffered = true,
                Read::Frame => {
                    engine_buffered = false;
                    ensure!(engine_line.last() == Some(&b'\n'), "incomplete engine frame");
                    let body: serde_json::Value = serde_json::from_slice(&engine_line)?;
                    ensure!(body.get("executor_lost").is_none(), "reserved terminal control from connector");
                    if body.get("next_session").is_some() {
                        ensure!(!frontend_done, "handoff after terminal exit");
                        let handoff: Handoff = serde_json::from_value(body)?;
                        start_teardown();
                        pending = Some(handoff.next_session);
                        outbound = Some((EngineWrite::Ack, WriteProgress::new(ACK.to_vec())));
                    } else if display_open {
                        display = Some(WriteProgress::new(std::mem::take(&mut engine_line)));
                    }
                    engine_line.clear();
                }
            },
            incoming = read_or_peek(&mut frontend_in, frontend_line, read_frontend),
                if frontend_active && (read_frontend || !frontend_buffered) => match incoming? {
                Read::Eof => {
                    frontend_eof = true;
                    start_teardown();
                }
                Read::Buffered => frontend_buffered = true,
                Read::Frame => {
                    frontend_buffered = false;
                    ensure!(frontend_line.last() == Some(&b'\n'), "incomplete frontend frame");
                    outbound = Some((EngineWrite::Input, WriteProgress::new(std::mem::take(frontend_line))));
                }
            },
            step = async { display.as_ref().unwrap().step(&mut frontend_out, draining).await }, if writing_display => {
                match step {
                    Ok(0) => {
                        engine_line = display.take().unwrap().bytes;
                        engine_line.clear();
                    }
                    Ok(size) => display.as_mut().unwrap().advance(size),
                    // The TUI can close stdin before its last stdout frame.
                    Err(error) if broken_pipe(&error) => {
                        display_open = false;
                        display = None;
                    }
                    Err(error) => return Err(error.context("writing terminal display")),
                }
            }
            step = async {
                outbound.as_ref().unwrap().1.step(&mut write, draining).await
            }, if outbound.is_some() => {
                let (kind, progress) = outbound.as_mut().unwrap();
                let closed = step.is_err();
                match step {
                    Ok(size) => progress.advance(size),
                    // Only the synthetic quit can race an already closed engine reader.
                    Err(error) if matches!(kind, EngineWrite::Quit) && broken_pipe(&error) => {},
                    Err(error) => return Err(error.context("writing private engine")),
                }
                if closed || progress.offset == progress.bytes.len() {
                    let (kind, written) = outbound.take().unwrap();
                    if matches!(kind, EngineWrite::Input) {
                        *frontend_line = written.bytes;
                        frontend_line.clear();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn clean_terminal_eof_requests_quit_after_the_final_input() -> Result<()> {
        let (engine, child) = tokio::io::duplex(8192);
        let (frontend, mut tui) = tokio::io::duplex(8192);
        let (cr, mut cw) = tokio::io::split(child);
        let mut cr = BufReader::new(cr);
        let client = async {
            tui.write_all(b"{\"input\":{\"kind\":\"chat.interrupt_all\"}}\n")
                .await?;
            tui.shutdown().await?;
            let mut line = String::new();
            cr.read_line(&mut line).await?;
            assert_eq!(line, "{\"input\":{\"kind\":\"chat.interrupt_all\"}}\n");
            line.clear();
            cr.read_line(&mut line).await?;
            assert_eq!(line, "{\"frontend_quit\":true}\n");
            cw.shutdown().await?;
            Ok::<_, anyhow::Error>(())
        };
        let mut partial = Vec::new();
        let (request, ()) = tokio::try_join!(
            relay(
                engine,
                BufReader::new(frontend),
                &mut partial,
                tokio::io::sink(),
                async { Ok(()) },
                || {}
            ),
            client,
        )?;
        assert!(matches!(request, End::Closed));
        Ok(())
    }

    #[tokio::test]
    async fn blocked_input_still_observes_eof_and_flushes_in_order() -> Result<()> {
        use std::{cell::Cell, future::poll_fn, task::Poll};

        let input = b"{\"input\":{}}\n";
        let (engine, mut peer) = tokio::io::duplex(1);
        let (frontend, mut tui) = tokio::io::duplex(64);
        tui.write_all(input).await?;
        let started = Cell::new(false);
        let wait_polled = Cell::new(false);
        let mut partial = Vec::new();
        let relay = relay(
            engine,
            BufReader::new(frontend),
            &mut partial,
            tokio::io::sink(),
            async {
                wait_polled.set(true);
                Ok(())
            },
            || started.set(true),
        );
        tokio::pin!(relay);
        poll_fn(|cx| {
            assert!(relay.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        assert!(!started.get());

        tui.shutdown().await?;
        poll_fn(|cx| {
            assert!(relay.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        assert!(
            started.get(),
            "blocked engine write hid frontend stdout EOF"
        );
        assert!(!wait_polled.get(), "quit overtook an ordinary frame");

        let client = async {
            let mut received = vec![0; input.len() + QUIT.len()];
            peer.read_exact(&mut received).await?;
            assert_eq!(received, [input.as_slice(), QUIT].concat());
            peer.shutdown().await?;
            Ok::<_, io::Error>(())
        };
        let (end, result) = tokio::join!(relay, client);
        result?;
        assert!(matches!(end?, End::Closed));
        assert!(wait_polled.get());
        Ok(())
    }

    #[tokio::test]
    async fn closed_engine_reader_does_not_make_final_quit_fail() -> Result<()> {
        use tokio::net::UnixStream;

        let (engine, mut peer) = UnixStream::pair()?;
        engine.writable().await?;
        let final_input = b"{\"input\":{\"kind\":\"chat.interrupt_all\"}}\n";
        let mut partial = Vec::new();
        let request = relay(
            engine,
            BufReader::new(&final_input[..]),
            &mut partial,
            tokio::io::sink(),
            async {
                let mut received = vec![0; final_input.len()];
                peer.read_exact(&mut received).await?;
                assert_eq!(received, final_input);
                // Make the actual socket unwritable before the EOF branch tries
                // to send its synthetic quit, without racing a second task.
                drop(peer);
                Ok(())
            },
            || {},
        );
        assert!(matches!(request.await?, End::Closed));
        Ok(())
    }

    #[tokio::test]
    async fn failed_terminal_eof_never_requests_quit() -> Result<()> {
        let (engine, mut child) = tokio::io::duplex(8192);
        let result = relay(
            engine,
            BufReader::new(tokio::io::empty()),
            &mut Vec::new(),
            tokio::io::sink(),
            async { anyhow::bail!("terminal failure") },
            || {},
        )
        .await;
        assert!(matches!(result, Err(error) if error.to_string() == "terminal failure"));
        let mut received = Vec::new();
        child.read_to_end(&mut received).await?;
        assert!(received.is_empty());
        Ok(())
    }

    const HANDOFF: &[u8] = b"{\"next_session\":{\"resume\":\"saved\",\"permission_mode\":\"auto\",\"request_id\":\"resume-4\"}}\n";

    #[tokio::test]
    async fn handoff_observes_failed_terminal_before_engine_eof() -> Result<()> {
        use std::{cell::Cell, future::poll_fn, task::Poll};

        let (engine, mut peer) = tokio::io::duplex(8192);
        let (frontend, _tui) = tokio::io::duplex(8192);
        let exited = Cell::new(false);
        let observed = Cell::new(false);
        let mut partial = Vec::new();
        let relay = relay(
            engine,
            BufReader::new(frontend),
            &mut partial,
            tokio::io::sink(),
            poll_fn(|_| {
                if exited.get() {
                    observed.set(true);
                    Poll::Ready(Err(anyhow::anyhow!("terminal failure")))
                } else {
                    Poll::Pending
                }
            }),
            || {},
        );
        tokio::pin!(relay);
        peer.write_all(HANDOFF).await?;
        assert!(poll_fn(|cx| Poll::Ready(relay.as_mut().poll(cx).is_pending())).await);
        let mut ack = [0; ACK.len()];
        peer.read_exact(&mut ack).await?;
        assert_eq!(ack, ACK);

        exited.set(true);
        assert!(poll_fn(|cx| Poll::Ready(relay.as_mut().poll(cx).is_pending())).await);
        assert!(observed.get(), "handoff stopped polling the terminal child");
        peer.write_all(b"{\"event\":{}}\n").await?;
        peer.shutdown().await?;
        assert!(
            matches!(relay.await?, End::FrontendExitedDuringHandoff(Err(error))
            if error.to_string() == "terminal failure")
        );
        Ok(())
    }

    #[tokio::test]
    async fn ordinary_input_broken_pipe_is_fatal() -> Result<()> {
        let (reader, _reader_peer) = tokio::io::duplex(8192);
        let (writer, writer_peer) = tokio::io::duplex(8192);
        drop(writer_peer);
        let result = relay(
            tokio::io::join(reader, writer),
            BufReader::new(&b"{\"input\":{}}\n"[..]),
            &mut Vec::new(),
            tokio::io::sink(),
            std::future::pending(),
            || {},
        )
        .await;
        assert!(
            matches!(result, Err(error) if error.downcast_ref::<std::io::Error>()
            .is_some_and(|error| error.kind() == std::io::ErrorKind::BrokenPipe))
        );
        Ok(())
    }

    #[tokio::test]
    async fn handoff_ack_broken_pipe_is_fatal() -> Result<()> {
        // Keep the terminal alive and idle: EOF would wait for its exit status
        // and could prevent the relay from reading the handoff at all.
        let (frontend, _tui) = tokio::io::duplex(8192);
        let (writer, writer_peer) = tokio::io::duplex(8192);
        drop(writer_peer);
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            relay(
                tokio::io::join(HANDOFF, writer),
                BufReader::new(frontend),
                &mut Vec::new(),
                tokio::io::sink(),
                std::future::pending(),
                || {},
            ),
        )
        .await
        .expect("relay stalled before reporting the handoff ACK write error");
        assert!(
            matches!(result, Err(error) if error.downcast_ref::<std::io::Error>()
            .is_some_and(|error| error.kind() == std::io::ErrorKind::BrokenPipe))
        );
        Ok(())
    }

    #[tokio::test]
    async fn relay_forwards_display_and_input_and_keeps_handoff_private() -> Result<()> {
        let (engine, child) = tokio::io::duplex(8192);
        let (frontend, tui) = tokio::io::duplex(8192);
        let (input, output) = tokio::io::split(frontend);
        let (tr, mut tw) = tokio::io::split(tui);
        let mut tr = BufReader::new(tr);
        let (cr, mut cw) = tokio::io::split(child);
        let mut cr = BufReader::new(cr);
        let client = async {
            let mut line = String::new();
            cw.write_all(b"{\"event\":{\"text\":\"saved turn\"}}\n")
                .await?;
            tr.read_line(&mut line).await?;
            assert_eq!(line, "{\"event\":{\"text\":\"saved turn\"}}\n");
            tw.write_all(b"{\"input\":{\"kind\":\"submit\"}}\n").await?;
            line.clear();
            cr.read_line(&mut line).await?;
            assert_eq!(line, "{\"input\":{\"kind\":\"submit\"}}\n");
            cw.write_all(HANDOFF).await?;
            line.clear();
            cr.read_line(&mut line).await?;
            assert_eq!(line.as_bytes(), ACK);
            tw.shutdown().await?;
            cw.shutdown().await?;
            line.clear();
            assert_eq!(tr.read_line(&mut line).await?, 0);
            Ok::<_, anyhow::Error>(())
        };
        let mut partial = Vec::new();
        let (request, ()) = tokio::try_join!(
            relay(
                engine,
                BufReader::new(input),
                &mut partial,
                output,
                std::future::pending(),
                || {},
            ),
            client
        )?;
        let End::Handoff(request) = request else {
            anyhow::bail!("session handoff was not received");
        };
        assert_eq!(request.resume.as_deref(), Some("saved"));
        assert_eq!(request.permission_mode, "auto");
        assert_eq!(request.request_id.as_deref(), Some("resume-4"));
        Ok(())
    }
}
