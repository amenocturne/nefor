use std::{
    process::{Output, Stdio},
    time::Duration,
};

/// What `nefor` wrote by its end, or as the error what it wrote when it had
/// to be stopped after `limit`. SIGTERM lets it stop the engine it started,
/// and repeating it cuts short a config that doesn't answer. After a SIGKILL,
/// such as `kill_on_drop` sends, the engine and its plugins would keep running.
pub(crate) async fn output_within(
    limit: Duration,
    nefor: &mut tokio::process::Command,
) -> Result<Output, Output> {
    let child = nefor
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn nefor");
    let pid = child.id().expect("a PID until the child is reaped") as libc::pid_t;
    let output = child.wait_with_output();
    tokio::pin!(output);
    if let Ok(output) = tokio::time::timeout(limit, &mut output).await {
        return Ok(output.expect("collect nefor's output"));
    }
    loop {
        // SAFETY: only signals a process of this test's own.
        unsafe { libc::kill(pid, libc::SIGTERM) };
        if let Ok(output) = tokio::time::timeout(Duration::from_secs(1), &mut output).await {
            return Err(output.expect("collect the stopped nefor's output"));
        }
    }
}
