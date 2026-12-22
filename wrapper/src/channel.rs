//! One config connection. Display and input frames stay opaque to the wrapper.
use crate::{Handoff, Session};
use anyhow::{ensure, Result};
use serde_json::Value;
use std::{future::Future, io};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

const ACK: &[u8] = b"{\"accepted\":true}\n";
const QUIT: &[u8] = b"{\"frontend_quit\":true}\n";

// Only socket reads can be interrupted mid-frame. read_until keeps the
// prefix in line; finish each selected write before accepting another frame.
pub(crate) async fn relay(
    engine: impl AsyncRead + AsyncWrite + Unpin,
    inputs: &mut mpsc::UnboundedReceiver<impl serde::Serialize>,
    display: &mpsc::UnboundedSender<Value>,
    frontend_exited: impl Future<Output = Result<()>>,
    accepted: &mut Option<Session>,
) -> Result<()> {
    let (read, mut write) = tokio::io::split(engine);
    let mut incoming = BufReader::new(read);
    let mut line = Vec::new();
    tokio::pin!(frontend_exited);
    let mut done = false;
    loop {
        tokio::select! {
            status = &mut frontend_exited, if accepted.is_some() => {
                *accepted = None;
                return status;
            }
            read = incoming.read_until(b'\n', &mut line) => {
                read?;
                if line.is_empty() { return Ok(()); }
                ensure!(line.last() == Some(&b'\n'), "incomplete engine frame");
                let body: Value = serde_json::from_slice(&line)?;
                line.clear();
                if body.get("next_session").is_some() {
                    ensure!(!done, "handoff after terminal exit");
                    ensure!(accepted.is_none(), "duplicate session handoff");
                    let handoff: Handoff = serde_json::from_value(body)?;
                    tokio::select! {
                        status = &mut frontend_exited => return status,
                        result = write.write_all(ACK) => result?,
                    }
                    *accepted = Some(handoff.next_session);
                } else if !done {
                    // The terminal can close display before its final input drains.
                    let _ = display.send(body);
                }
            }
            input = inputs.recv(), if !done && accepted.is_none() => {
                if let Some(input) = input {
                    write.write_all(&nefor_tui::encode_input(input)?).await?;
                } else {
                    frontend_exited.as_mut().await?;
                    done = true;
                    if let Err(error) = write.write_all(QUIT).await {
                        if error.kind() != io::ErrorKind::BrokenPipe { return Err(error.into()); }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;
    use serde_json::json;
    use tokio::io::AsyncReadExt;

    fn queued(input: Value) -> mpsc::UnboundedReceiver<Value> {
        let (tx, rx) = mpsc::unbounded_channel();
        tx.send(input).unwrap();
        rx
    }

    #[tokio::test]
    async fn clean_terminal_eof_requests_quit_after_the_final_input() -> Result<()> {
        let (output, _display) = mpsc::unbounded_channel();
        let (engine, child) = tokio::io::duplex(8192);
        let (tui, mut frontend) = mpsc::unbounded_channel::<Value>();
        let (cr, mut cw) = tokio::io::split(child);
        let mut cr = BufReader::new(cr);
        let client = async {
            tui.send(json!({"kind":"chat.interrupt_all"})).unwrap();
            drop(tui);
            let mut line = String::new();
            cr.read_line(&mut line).await?;
            assert_eq!(line, "{\"input\":{\"kind\":\"chat.interrupt_all\"}}\n");
            line.clear();
            cr.read_line(&mut line).await?;
            assert_eq!(line, "{\"frontend_quit\":true}\n");
            cw.shutdown().await?;
            Ok::<_, anyhow::Error>(())
        };
        let mut accepted = None;
        tokio::try_join!(
            relay(
                engine,
                &mut frontend,
                &output,
                async { Ok(()) },
                &mut accepted
            ),
            client,
        )?;
        Ok(())
    }

    #[tokio::test]
    async fn blocked_input_still_observes_eof_and_flushes_in_order() -> Result<()> {
        use std::{cell::Cell, future::poll_fn, task::Poll};

        let input = b"{\"input\":{}}\n";
        let (output, _display) = mpsc::unbounded_channel();
        let (engine, mut peer) = tokio::io::duplex(1);
        let (tui, mut frontend) = mpsc::unbounded_channel::<Value>();
        tui.send(json!({})).unwrap();
        let wait_polled = Cell::new(false);
        let mut accepted = None;
        let relay = relay(
            engine,
            &mut frontend,
            &output,
            async {
                wait_polled.set(true);
                Ok(())
            },
            &mut accepted,
        );
        tokio::pin!(relay);
        poll_fn(|cx| {
            assert!(relay.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;

        drop(tui);
        poll_fn(|cx| {
            assert!(relay.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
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
        end?;
        assert!(wait_polled.get());
        Ok(())
    }

    #[tokio::test]
    async fn closed_engine_reader_does_not_make_final_quit_fail() -> Result<()> {
        use tokio::net::UnixStream;

        let (output, _display) = mpsc::unbounded_channel();
        let (engine, mut peer) = UnixStream::pair()?;
        engine.writable().await?;
        let final_input = b"{\"input\":{\"kind\":\"chat.interrupt_all\"}}\n";
        let mut accepted = None;
        let mut frontend = queued(json!({"kind":"chat.interrupt_all"}));
        let relay = relay(
            engine,
            &mut frontend,
            &output,
            async {
                let mut received = vec![0; final_input.len()];
                peer.read_exact(&mut received).await?;
                assert_eq!(received, final_input);
                // Make the actual socket unwritable before the EOF branch tries
                // to send its synthetic quit, without racing a second task.
                drop(peer);
                Ok(())
            },
            &mut accepted,
        );
        relay.await?;
        Ok(())
    }

    #[tokio::test]
    async fn failed_terminal_eof_never_requests_quit() -> Result<()> {
        let (output, _display) = mpsc::unbounded_channel();
        let (engine, mut child) = tokio::io::duplex(8192);
        let (_, mut inputs) = mpsc::unbounded_channel::<Value>();
        let result = relay(
            engine,
            &mut inputs,
            &output,
            async { anyhow::bail!("terminal failure") },
            &mut None,
        )
        .await;
        assert!(matches!(result, Err(error) if error.to_string() == "terminal failure"));
        let mut received = Vec::new();
        child.read_to_end(&mut received).await?;
        assert!(received.is_empty());
        Ok(())
    }

    const HANDOFF: &[u8] =
        b"{\"next_session\":{\"resume\":\"saved\",\"request_id\":\"resume-4\"}}\n";

    #[tokio::test]
    async fn handoff_observes_failed_terminal_before_engine_eof() -> Result<()> {
        use std::{cell::Cell, future::poll_fn, task::Poll};

        let (output, _display) = mpsc::unbounded_channel();
        let (engine, mut peer) = tokio::io::duplex(8192);
        let (_tui, mut frontend) = mpsc::unbounded_channel::<Value>();
        let exited = Cell::new(false);
        let observed = Cell::new(false);
        let mut accepted = None;
        let relay = relay(
            engine,
            &mut frontend,
            &output,
            poll_fn(|_| {
                if exited.get() {
                    observed.set(true);
                    Poll::Ready(Err(anyhow::anyhow!("terminal failure")))
                } else {
                    Poll::Pending
                }
            }),
            &mut accepted,
        );
        tokio::pin!(relay);
        peer.write_all(HANDOFF).await?;
        assert!(poll_fn(|cx| Poll::Ready(relay.as_mut().poll(cx).is_pending())).await);
        let mut ack = [0; ACK.len()];
        peer.read_exact(&mut ack).await?;
        assert_eq!(ack, ACK);

        exited.set(true);
        let error = relay.await.unwrap_err();
        assert_eq!(error.to_string(), "terminal failure");
        assert!(observed.get(), "handoff stopped polling the terminal child");
        Ok(())
    }

    #[tokio::test]
    async fn ordinary_input_broken_pipe_is_fatal() -> Result<()> {
        let (output, _display) = mpsc::unbounded_channel();
        let (reader, _reader_peer) = tokio::io::duplex(8192);
        let (writer, writer_peer) = tokio::io::duplex(8192);
        drop(writer_peer);
        let result = relay(
            tokio::io::join(reader, writer),
            &mut queued(json!({})),
            &output,
            std::future::pending(),
            &mut None,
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
        let (output, _display) = mpsc::unbounded_channel();
        // Keep the terminal alive and idle: EOF would wait for its exit status
        // and could prevent the relay from reading the handoff at all.
        let (_tui, mut frontend) = mpsc::unbounded_channel::<Value>();
        let (writer, writer_peer) = tokio::io::duplex(8192);
        drop(writer_peer);
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            relay(
                tokio::io::join(HANDOFF, writer),
                &mut frontend,
                &output,
                std::future::pending(),
                &mut None,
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
        let (tw, mut input) = mpsc::unbounded_channel();
        let (output, mut tr) = mpsc::unbounded_channel();
        let (cr, mut cw) = tokio::io::split(child);
        let mut cr = BufReader::new(cr);
        let client = async {
            let mut line = String::new();
            let display = concat!(
                r#" { "z": null, "event": { "next_session": "\u00e9" } } "#,
                "\n"
            );
            cw.write_all(display.as_bytes()).await?;
            assert_eq!(
                tr.recv().await,
                Some(serde_json::from_str::<Value>(display)?)
            );
            tw.send(json!({"kind":"submit"})).unwrap();
            line.clear();
            cr.read_line(&mut line).await?;
            assert_eq!(line, "{\"input\":{\"kind\":\"submit\"}}\n");
            cw.write_all(HANDOFF).await?;
            line.clear();
            cr.read_line(&mut line).await?;
            assert_eq!(line.as_bytes(), ACK);
            tw.send(json!({"kind":"next"})).unwrap();
            cw.shutdown().await?;
            assert!(tr.recv().await.is_none());
            Ok::<_, anyhow::Error>(())
        };
        let mut accepted = None;
        tokio::try_join!(
            async {
                let result = relay(
                    engine,
                    &mut input,
                    &output,
                    std::future::pending(),
                    &mut accepted,
                )
                .await;
                drop(output);
                result
            },
            client
        )?;
        assert_eq!(input.try_recv().unwrap(), json!({"kind":"next"}));
        let request = accepted.context("session handoff was not received")?;
        assert_eq!(request.resume.as_deref(), Some("saved"));
        assert_eq!(request.request_id.as_deref(), Some("resume-4"));
        Ok(())
    }
}
