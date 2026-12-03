//! Detached staging only. No ordinary engine frame grants recovery authority.
use crate::Session;
use anyhow::{ensure, Context, Result};
use nefor_plugin_sdk::MAX_FRAME_BYTES;
use nefor_protocol::private_executor::{ExecutorWait, Status};
use serde::Deserialize;
use std::{fs::OpenOptions, io::Read, os::unix::fs::OpenOptionsExt, path::Path, time::Duration};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    process::Child,
    time::timeout,
};

pub(crate) const REPORT_ENV: &str = "NEFOR_PRIVATE_EXECUTOR_REPORT";
const REPORT_LIMIT: u64 = 512;

// Read only after the wrapper's own wait. Missing and incomplete reports
// confer no authority. The wrapper's broker wait cannot fill in either field.
pub(crate) fn read_status(path: &Path) -> Option<Status> {
    let mut bytes = Vec::new();
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    file.take(REPORT_LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > REPORT_LIMIT || bytes.pop() != Some(b'\n') {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recovery {
    generation: String,
    recover_session: Session,
}

pub(crate) async fn park(
    tui: &mut Child,
    input: &mut (impl AsyncBufRead + Unpin),
    output: &mut (impl AsyncWrite + Unpin),
    partial: &mut Vec<u8>,
    generation: &str,
    status: Option<Status>,
) -> Result<Option<Session>> {
    if let Some(wait) = tui.try_wait()? {
        ensure!(wait.success(), "terminal frontend exited with {wait}");
        return Ok(None);
    }
    let wait = status.map_or(ExecutorWait::Unknown, |status| status.wait);
    let allow = match wait {
        ExecutorWait::Exit(code) => (0..=255).contains(&code),
        ExecutorWait::Signal(signal) => signal > 0,
        ExecutorWait::Unknown => false,
    };
    let mut notice = serde_json::to_vec(&serde_json::json!({"executor_lost": {
        "generation": generation, "status": status, "can_recover": allow,
    }}))?;
    notice.push(b'\n');
    timeout(Duration::from_secs(5), async {
        output.write_all(&notice).await?;
        output.flush().await
    })
    .await
    .context("notifying terminal of executor loss")??;
    loop {
        let received = input
            .take((MAX_FRAME_BYTES - partial.len()) as u64)
            .read_until(b'\n', partial)
            .await?;
        if received == 0 && partial.is_empty() {
            let wait = tui.wait().await?;
            ensure!(wait.success(), "terminal frontend exited with {wait}");
            return Ok(None);
        }
        ensure!(
            partial.last() == Some(&b'\n'),
            "incomplete terminal recovery frame"
        );
        let request = serde_json::from_slice::<Recovery>(partial);
        partial.clear();
        if let Ok(Recovery {
            generation: token,
            recover_session: session,
        }) = request
        {
            if allow
                && token == generation
                && session
                    .request_id
                    .as_deref()
                    .is_some_and(|id| !id.is_empty())
                && session.resume.as_deref().is_none_or(|id| !id.is_empty())
                && !session.permission_mode.is_empty()
            {
                return Ok(Some(session));
            }
        }
    }
}
