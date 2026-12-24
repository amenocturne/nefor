use super::*;
use serde_json::json;
use tokio::time::{timeout, Duration};

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod prepared_writes;
mod processes;

fn request(value: Value) -> Line {
    value.as_object().expect("obj").clone()
}

// End-to-end dispatch: feed a read_file request into `handle_invoke` and
// verify a matching `{ id, output }` line emerges on the writer channel.
#[tokio::test]
async fn dispatch_invoke_read_file_emits_result() {
    use std::io::Write;
    use tempfile::NamedTempFile;

    crate::tools::read_file::configure_max_bytes(1024 * 1024).ok();
    let mut f = NamedTempFile::new().expect("tempfile");
    write!(f, "abc").expect("write");
    let path = f.path().to_str().expect("utf8 path").to_owned();

    let (tx, mut rx) = mpsc::channel::<Line>(8);
    let body = request(json!({
        "id": "call-7",
        "operation": "read_file",
        "args": { "path": path }
    }));

    handle_invoke(&tx, &body, None).await.expect("dispatch ok");

    let line = rx.recv().await.expect("got reply");
    assert_eq!(
        Value::Object(line),
        json!({ "id": "call-7", "output": "abc" })
    );
}

// Invoke with a non-existent path produces `{ id, error }`.
#[tokio::test]
async fn dispatch_invoke_missing_file_emits_error() {
    crate::tools::read_file::configure_max_bytes(1024 * 1024).ok();
    let (tx, mut rx) = mpsc::channel::<Line>(8);
    let body = request(json!({
        "id": "call-8",
        "operation": "read_file",
        "args": { "path": "/definitely/does/not/exist/qzx" }
    }));

    handle_invoke(&tx, &body, None).await.expect("dispatch ok");

    let line = rx.recv().await.expect("got reply");
    assert_eq!(line.get("id").and_then(Value::as_str), Some("call-8"));
    let err = line.get("error").and_then(Value::as_str).expect("error");
    assert!(err.contains("file not found"), "got: {err}");
    assert!(line.get("output").is_none());
}

// Missing `id` is dropped silently (no caller to address) — verify no
// reply is emitted.
#[tokio::test]
async fn dispatch_invoke_missing_id_is_dropped() {
    let (tx, mut rx) = mpsc::channel::<Line>(8);
    let body = request(json!({
        "operation": "read_file",
        "args": { "path": "/tmp/whatever" }
    }));
    handle_invoke(&tx, &body, None).await.expect("dispatch ok");
    drop(tx);
    if let Some(unexpected) = rx.recv().await {
        panic!("expected no reply, got {unexpected:?}");
    }
}

// An unknown or missing operation — but with a valid `id` — produces a
// result with an error so the caller can correlate.
#[tokio::test]
async fn dispatch_invoke_unknown_operation_emits_error() {
    for body in [
        json!({ "id": "call-9" }),
        json!({ "id": "call-9", "operation": "ollama.stream.delta" }),
    ] {
        let (tx, mut rx) = mpsc::channel::<Line>(8);
        handle_invoke(&tx, &request(body), None)
            .await
            .expect("dispatch ok");
        let line = rx.recv().await.expect("reply");
        assert_eq!(line.get("id").and_then(Value::as_str), Some("call-9"));
        assert!(line.get("error").is_some());
    }
}

#[tokio::test]
async fn idle_writer_closure_and_terminal_stdin_end_the_service() {
    for fault in [
        None,
        Some(io::Error::new(
            io::ErrorKind::InvalidData,
            "stream did not contain valid UTF-8",
        )),
    ] {
        let (out, incoming) = mpsc::channel(4);
        let (input, mut requests) = mpsc::channel(4);
        if let Some(error) = fault {
            input.send(Err(error)).await.unwrap();
        } else {
            drop(incoming);
        }
        assert!(
            timeout(Duration::from_secs(20), dispatch(&out, &mut requests, None))
                .await
                .unwrap()
                .is_err()
        );
    }
}
