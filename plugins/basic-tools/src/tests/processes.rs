use crate::*;
use serde_json::json;
use tokio::time::{timeout, Duration};

fn spawn_tool_invoke(
    out_tx: &mpsc::Sender<Line>,
    body: &Map<String, Value>,
    cancels: &Cancels,
) -> tokio::task::JoinHandle<io::Result<()>> {
    tokio::spawn(tool_invocation(out_tx, body, cancels))
}

fn request(id: &str, script: &str) -> Map<String, Value> {
    json!({"id": id, "operation": "shell.script",
        "args": {"script": script, "cwd": "/", "timeout": {"present": false, "milliseconds": 0}}})
    .as_object()
    .unwrap()
    .clone()
}
#[tokio::test]
async fn closed_writer_reclaims_coordinated_descendant_pipes() {
    let directory = tempfile::tempdir().unwrap();
    let pid_path = directory.path().join("pid");
    let descendant = directory.path().join("descendant");
    let body = request(
        "active",
        &format!(
            "sleep 30 & echo $! > {}; echo $$ > {}; wait",
            descendant.display(),
            pid_path.display()
        ),
    );
    let (out, incoming) = mpsc::channel(4);
    let cancels: Cancels = Arc::new(Mutex::new(HashMap::new()));
    let task = spawn_tool_invoke(&out, &body, &cancels);
    timeout(Duration::from_secs(20), async {
        while std::fs::read_to_string(&pid_path)
            .ok()
            .and_then(|value| value.trim().parse::<i32>().ok())
            .is_none()
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    drop(incoming);
    assert!(matches!(
        timeout(Duration::from_secs(20), task)
            .await
            .unwrap()
            .unwrap(),
        Err(ref error) if error.kind() == std::io::ErrorKind::BrokenPipe
    ));
    assert!(cancels.lock().unwrap().is_empty());
    let pid: i32 = std::fs::read_to_string(pid_path)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    let child: i32 = std::fs::read_to_string(descendant)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    timeout(Duration::from_secs(20), async {
        while unsafe { libc::kill(child, 0) } != -1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("descendant reclaimed, not only leader");
}
#[test]
fn decoder_gap_resets_suffix_before_marker_and_new_span() {
    let mut decoder = process::StreamDecoder::default();
    assert_eq!(
        decode_preview(
            &mut decoder,
            process::PreviewChunk {
                bytes: vec![0xe2],
                skipped_bytes: 0
            }
        ),
        ""
    );
    assert_eq!(
        decode_preview(
            &mut decoder,
            process::PreviewChunk {
                bytes: vec![0x82, 0xac],
                skipped_bytes: 7
            }
        ),
        "�[... 7 bytes skipped in live output ...]\n��"
    );
    assert_eq!(decoder.finish(), "");
    assert_eq!(
        decode_preview(
            &mut decoder,
            process::PreviewChunk {
                bytes: vec![],
                skipped_bytes: 3
            }
        ),
        "[... 3 bytes skipped in live output ...]\n"
    );
}

#[tokio::test]
async fn blocked_peer_at_timeout_reaps_process_and_returns_transport_failure() {
    let directory = tempfile::tempdir().unwrap();
    let pid = directory.path().join("pid");
    let body = json!({"id": "blocked", "operation": "shell.script",
        "args": {"script": format!("echo $$ > {}; printf first; exec sleep 30", pid.display()), "cwd": "/",
            "timeout": {"present": true, "milliseconds": 1000}}}).as_object().unwrap().clone();
    let (tx, _rx) = mpsc::channel(1);
    send_event(&tx, result_error_body("occupier", "full"))
        .await
        .unwrap();
    let cancels: Cancels = Arc::new(Mutex::new(HashMap::new()));
    let result = timeout(
        Duration::from_secs(20),
        spawn_tool_invoke(&tx, &body, &cancels),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(matches!(result, Err(ref error) if error.kind() == std::io::ErrorKind::TimedOut));
    assert!(cancels.lock().unwrap().is_empty());
    let leader: i32 = std::fs::read_to_string(pid)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(unsafe { libc::kill(leader, 0) }, -1);
}

#[tokio::test]
async fn slow_receiver_keeps_loss_metadata_and_final_eof_before_once_only_terminal() {
    let body = json!({"id": "slow", "operation": "shell.script",
        "args": {"script": "head -c 2097152 /dev/zero | tr '\\000' x; printf '\\342'; printf '\\360' >&2", "cwd": "/",
            "timeout": {"present": false, "milliseconds": 0}}}).as_object().unwrap().clone();
    let (tx, mut rx) = mpsc::channel(1);
    send_event(&tx, result_error_body("occupier", "full"))
        .await
        .unwrap();
    let cancels: Cancels = Arc::new(Mutex::new(HashMap::new()));
    let task = spawn_tool_invoke(&tx, &body, &cancels);
    tokio::time::sleep(Duration::from_millis(300)).await;
    rx.recv().await.unwrap();
    let mut skipped = 0;
    let mut stdout = String::new();
    let mut stderr = String::new();
    timeout(Duration::from_secs(20), async {
        loop {
            let row = rx.recv().await.unwrap();
            if !row.contains_key("stream") {
                assert!(row.get("output").is_some());
                break;
            }
            skipped += row["skipped_bytes"].as_u64().unwrap();
            if row["stream"] == "stdout" {
                stdout.push_str(row["text"].as_str().unwrap());
            } else {
                stderr.push_str(row["text"].as_str().unwrap());
            }
        }
    })
    .await
    .unwrap();
    task.await.unwrap().unwrap();
    assert!(skipped > 0);
    assert!(stdout.ends_with('�'));
    assert_eq!(stderr, "�");
    assert!(rx.try_recv().is_err());
    assert!(cancels.lock().unwrap().is_empty());
}
#[tokio::test]
async fn cancellation_interrupts_blocked_final_preview_and_cleans_registry() {
    let directory = tempfile::tempdir().unwrap();
    let completed = directory.path().join("completed");
    let (tx, _rx) = mpsc::channel(1);
    send_event(&tx, result_error_body("occupier", "full"))
        .await
        .unwrap();
    let cancels: Cancels = Arc::new(Mutex::new(HashMap::new()));
    let body = request(
        "blocked",
        &format!("printf suffix; touch {}", completed.display()),
    );
    let task = spawn_tool_invoke(&tx, &body, &cancels);
    timeout(Duration::from_secs(20), async {
        while !completed.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    handle_cancel(&cancels, json!({"id": "blocked"}).as_object().unwrap());
    let result = timeout(Duration::from_secs(20), task)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(ref error) if error.kind() == std::io::ErrorKind::Interrupted));
    assert!(cancels.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cancellation_interrupts_blocked_active_preview_after_reap() {
    let directory = tempfile::tempdir().unwrap();
    let pid = directory.path().join("pid");
    let (tx, _rx) = mpsc::channel(1);
    send_event(&tx, result_error_body("occupier", "full"))
        .await
        .unwrap();
    let cancels: Cancels = Arc::new(Mutex::new(HashMap::new()));
    let body = request(
        "blocked",
        &format!("echo $$ > {}; printf first; exec sleep 30", pid.display()),
    );
    let task = spawn_tool_invoke(&tx, &body, &cancels);
    timeout(Duration::from_secs(20), async {
        while std::fs::read_to_string(&pid)
            .ok()
            .and_then(|value| value.trim().parse::<i32>().ok())
            .is_none()
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    handle_cancel(&cancels, json!({"id": "blocked"}).as_object().unwrap());
    let result = timeout(Duration::from_secs(20), task)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(ref error) if error.kind() == std::io::ErrorKind::TimedOut));
    assert!(cancels.lock().unwrap().is_empty());
    let leader: i32 = std::fs::read_to_string(pid)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(unsafe { libc::kill(leader, 0) }, -1);
}
