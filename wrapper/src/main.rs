//! Staging launcher only. Each generation gets its own listener and child.
use anyhow::{ensure, Context, Result};
use nefor_plugin_sdk::MAX_FRAME_BYTES;
use serde::Deserialize;
use std::{env, path::Path, process::Stdio};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
    process::Command,
    signal::unix::{signal, SignalKind},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Handoff {
    next_session: Session,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Session {
    resume: Option<String>,
    permission_mode: String,
}

// One request per generation. Acknowledgment means the wrapper has the
// request, NOT that the engine has flushed, exited, or been replaced.
async fn handoff(listener: &UnixListener) -> Result<Session> {
    let (mut socket, _) = listener.accept().await?;
    let mut line = Vec::new();
    BufReader::new((&mut socket).take(MAX_FRAME_BYTES as u64))
        .read_until(b'\n', &mut line)
        .await?;
    ensure!(
        line.last() == Some(&b'\n'),
        "incomplete or oversized handoff"
    );
    let req: Handoff = serde_json::from_slice(&line)?;
    ensure!(
        !req.next_session.permission_mode.is_empty()
            && req
                .next_session
                .resume
                .as_ref()
                .is_none_or(|s| !s.is_empty()),
        "empty session argument"
    );
    socket.write_all(b"{\"accepted\":true}\n").await?;
    Ok(req.next_session)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    ensure!(args.len() == 2, "expected DATA_ROOT CONFIG_DIR");
    let root = Path::new(&args[0]).canonicalize()?;
    let config = Path::new(&args[1]).canonicalize()?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut next: Option<Session> = None;
    loop {
        // A short path matters on Darwin (sockaddr_un.sun_path is 104 bytes).
        let directory = tempfile::Builder::new()
            .prefix("nefor-")
            .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .tempdir_in("/tmp")?;
        let path = directory.path().join("channel");
        let listener = UnixListener::bind(&path)?;
        let mut command = Command::new(root.join("bin/nefor-engine"));
        command
            .arg("--config")
            .arg(&config)
            .arg("--data-dir")
            .arg(&root)
            .args(["run", "--channel"])
            .arg(path);
        if let Some(session) = next.take() {
            if let Some(id) = session.resume {
                command.arg("--resume").arg(id);
            }
            command
                .arg("--permission-mode")
                .arg(session.permission_mode);
        }
        let mut child = command
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("launching private engine")?;
        let request = handoff(&listener);
        tokio::pin!(request);
        let status = loop {
            tokio::select! {
                status = child.wait() => break status?,
                result = &mut request, if next.is_none() => match result {
                    Ok(session) => next = Some(session),
                    Err(error) => { child.kill().await?; return Err(error.context("reading handoff")); }
                },
                _ = terminate.recv() => { child.kill().await?; anyhow::bail!("terminated"); },
                _ = interrupt.recv() => { child.kill().await?; anyhow::bail!("interrupted"); },
            }
        };
        ensure!(status.success(), "private engine exited with {status}");
        if next.is_none() {
            return Ok(());
        }
    }
}
