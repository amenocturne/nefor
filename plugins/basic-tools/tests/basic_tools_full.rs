mod error {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/error.rs"));
}

mod tools {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) mod prepared_write {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/tools/prepared_write.rs"
        ));
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) mod write_preparations {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/tools/write_preparations.rs"
        ));
    }

    pub(crate) mod process {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/tools/process.rs"));
    }

    pub(crate) mod process_exec {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/tools/process_exec.rs"
        ));

        #[cfg(test)]
        mod tests {
            use super::*;
            use serde_json::json;

            fn unbounded() -> Value {
                json!({ "present": false, "milliseconds": 0 })
            }

            #[tokio::test]
            async fn preserves_argument_boundaries_and_nonzero_status() {
                let result = run(&json!({
                    "argv": ["/bin/sh", "-c", "printf '%s' \"$1\"; printf err >&2; exit 7", "sh", "a b"],
                    "cwd": "/",
                    "timeout": unbounded()
                }))
                .await
                .unwrap();
                assert_eq!(result["stdout"], "a b");
                assert_eq!(result["stderr"], "err");
                assert_eq!(result["termination"], json!({ "kind": "code", "code": 7 }));
            }

            #[cfg(unix)]
            #[tokio::test]
            async fn reports_signal_termination() {
                let result = run(&json!({
                    "argv": ["/bin/sh", "-c", "kill -TERM $$"],
                    "cwd": "/",
                    "timeout": unbounded()
                }))
                .await
                .unwrap();
                assert_eq!(
                    result["termination"],
                    json!({ "kind": "signal", "signal": libc::SIGTERM })
                );
            }

            #[tokio::test]
            async fn forwards_stdin() {
                let result = run(&json!({
                    "argv": ["cat"], "cwd": "/", "timeout": unbounded(), "stdin": "hello"
                }))
                .await
                .unwrap();
                assert_eq!(result["stdout"], "hello");
            }

            #[tokio::test]
            async fn cancellation_retains_unreaped_leader_while_descendant_holds_pipes() {
                let directory = tempfile::tempdir().unwrap();
                let pid_file = directory.path().join("leader");
                let script = format!(
                    "echo $$ > {}; printf started; sleep 30 & exit 0",
                    pid_file.display()
                );
                let (cancel_tx, cancel_rx) = oneshot::channel();
                let invocation = tokio::spawn(async move {
                    run_cancellable_streaming(
                        &json!({ "argv": ["/bin/sh", "-c", script], "cwd": "/", "timeout": unbounded() }),
                        Some(cancel_rx), None,
                    ).await
                });
                tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    loop {
                        if let Ok(pid) = std::fs::read_to_string(&pid_file) {
                            let pid = pid.trim().parse::<libc::pid_t>().unwrap();
                            let status = std::process::Command::new("/bin/ps")
                                .args(["-o", "stat=", "-p", &pid.to_string()])
                                .output()
                                .unwrap();
                            if status.stdout.trim_ascii_start().starts_with(b"Z") {
                                break;
                            }
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    }
                })
                .await
                .unwrap();
                assert!(
                    !invocation.is_finished(),
                    "descendant still holds stdout/stderr"
                );
                cancel_tx.send(()).unwrap();
                let error = tokio::time::timeout(std::time::Duration::from_secs(5), invocation)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap_err();
                assert!(
                    matches!(error, ToolError::ProcessCancelled { stdout, stderr }
                    if stdout == "started" && stderr.is_empty())
                );
            }

            #[cfg(unix)]
            #[tokio::test]
            async fn timeout_includes_descendant_pipes_after_leader_exit() {
                let directory = tempfile::tempdir().unwrap();
                let descendant = directory.path().join("descendant");
                let script = format!(
                    "printf started; printf warning >&2; sleep 30 & echo $! > {}; exit 0",
                    descendant.display()
                );
                let error = tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    run(&json!({
                        "argv": ["/bin/sh", "-c", script], "cwd": "/",
                        "timeout": {"present": true, "milliseconds": 1000}
                    })),
                )
                .await
                .expect("deadline survives leader exit")
                .unwrap_err();
                assert!(
                    matches!(error, ToolError::ProcessTimeout {timeout_ms:1000, stdout, stderr}
                    if stdout == "started" && stderr == "warning")
                );
                let pid: i32 = std::fs::read_to_string(descendant)
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap();
                tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    while unsafe { libc::kill(pid, 0) } != -1 {
                        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    }
                })
                .await
                .expect("descendant does not survive timeout");
            }
        }
    }

    pub(crate) mod read_file {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/tools/read_file.rs"
        ));
    }

    pub(crate) mod read_image {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/tools/read_image.rs"
        ));
    }

    pub(crate) mod shell_script {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/tools/shell_script.rs"
        ));
    }

    pub(crate) mod write_file {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/tools/write_file.rs"
        ));
    }

    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/tools/runtime.rs"));
}

include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/runtime.rs"));
include!("support/tool_invocation.rs");

#[cfg(test)]
mod producer_failure_tests {
    use super::*;
    use serde_json::json;
    use tokio::time::{timeout, Duration};

    fn request(id: &str, script: &str) -> Map<String, Value> {
        json!({"id": id, "operation": "shell.script",
            "args": {"script": script, "cwd": "/", "timeout": {"present": false, "milliseconds": 0}}})
            .as_object().unwrap().clone()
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
        timeout(Duration::from_secs(2), async {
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
            timeout(Duration::from_secs(5), task)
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
        timeout(Duration::from_secs(5), async {
            while unsafe { libc::kill(child, 0) } != -1 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("descendant reclaimed, not only leader");
    }
}

#[cfg(test)]
mod runtime_boundary_contract_tests {
    use super::*;
    use serde_json::json;
    use tokio::time::{timeout, Duration};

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
            Duration::from_secs(5),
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
        timeout(Duration::from_secs(3), async {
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
}

#[cfg(test)]
mod runtime_cancellation_tests {
    use super::*;
    use serde_json::json;
    use tokio::time::{timeout, Duration};

    fn request(id: &str, script: &str) -> Map<String, Value> {
        json!({"id": id, "operation": "shell.script",
            "args": {"script": script, "cwd": "/", "timeout": {"present": false, "milliseconds": 0}}})
            .as_object().unwrap().clone()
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
        timeout(Duration::from_secs(5), async {
            while !completed.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        handle_cancel(&cancels, json!({"id": "blocked"}).as_object().unwrap());
        let result = timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(result, Err(ref error) if error.kind() == std::io::ErrorKind::Interrupted)
        );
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
        timeout(Duration::from_secs(5), async {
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
        let result = timeout(Duration::from_secs(5), task)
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
}

mod through_the_plugin {
    use super::plugin::{shell, Plugin};
    use serde_json::json;
    use std::time::{Duration, Instant};
    use tokio::time::timeout;

    #[tokio::test]
    async fn incomplete_characters_at_the_end_show_in_the_stream_and_in_the_result() {
        let mut plugin = Plugin::start().await;
        let script = "printf '\\320\\226\\342\\202'; printf '\\360\\237\\230\\200\\320' >&2";
        plugin.send(shell("suffix", script)).await;
        let (live, result) = plugin.streams_and_result().await;
        assert_eq!((&*live.stdout, &*live.stderr), ("Ж\u{fffd}", "😀\u{fffd}"));
        assert_eq!(result["output"]["stdout"], live.stdout);
        assert_eq!(result["output"]["stderr"], live.stderr);
    }

    #[tokio::test]
    async fn a_quick_command_does_not_wait_for_a_slow_one() {
        let mut plugin = Plugin::start().await;
        plugin.send(shell("slow", "sleep 0.5; echo slow")).await;
        plugin.send(shell("fast", "echo fast")).await;
        for id in ["fast", "slow"] {
            let (_, result) = plugin.streams_and_result().await;
            assert_eq!(result["id"], id);
            assert_eq!(result["output"]["stdout"], format!("{id}\n"));
        }
    }

    // Several runs, because each one kills the group at an arbitrary point of
    // its members' forks. A child that escapes holds the output pipes.
    #[tokio::test]
    async fn cancellation_kills_children_that_are_being_forked() {
        let mut plugin = Plugin::start().await;
        for _ in 0..5 {
            let script = "f() { i=0; while [ $i -lt 100 ]; do sleep 30 & i=$((i+1)); done; wait; }
                f & f & f & echo $$; wait";
            plugin.send(shell("forking", script)).await;
            let started = plugin.next().await;
            let group: i32 = started["text"].as_str().unwrap().trim().parse().unwrap();
            plugin
                .send(json!({"id": "forking", "operation": "capability.cancel"}))
                .await;
            let (_, result) = plugin.streams_and_result().await;
            let error = result["error"].as_str().unwrap();
            assert!(error.contains("cancelled"), "{error}");
            // Killed children stay zombies until init reaps them.
            timeout(Duration::from_secs(5), async {
                while unsafe { libc::killpg(group, 0) } == 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("a child escaped the kill");
        }
    }

    // Logcat-scale output must arrive as a paced preview, not one line per
    // pipe read, and with a bounded result.
    #[tokio::test]
    async fn a_flood_of_output_is_paced_shortened_and_followed_by_later_work() {
        const FLUSH_INTERVAL_MS: u128 = 200;
        let mut plugin = Plugin::start().await;
        let started = Instant::now();
        let script = "head -c 536870912 /dev/zero | tr '\\0' a | tee /dev/stderr; printf END";
        plugin.send(shell("flood", script)).await;
        let (live, result) = plugin.streams_and_result().await;
        let elapsed = started.elapsed().as_millis();
        assert!(
            live.lines <= 2 * (elapsed / FLUSH_INTERVAL_MS + 2),
            "{} stream lines in {elapsed} ms exceeds two per interval",
            live.lines
        );
        assert!(live.stdout.len() < 536870912);
        assert!(live.stdout.ends_with("aaaEND"));
        let stdout = result["output"]["stdout"].as_str().unwrap();
        assert!(stdout.ends_with("aaaEND"));
        assert!(stdout.contains(" bytes of output omitted ...]"));
        assert!(stdout.len() < 1024 * 1024 + 100);
        assert_eq!(result["output"]["termination"]["code"], 0);

        plugin.send(shell("later", "printf ok")).await;
        let (_, later) = plugin.streams_and_result().await;
        assert_eq!(later["id"], "later");
        assert_eq!(later["output"]["stdout"], "ok");
        assert!(plugin.finish().await.success());
    }
}

#[path = "support/plugin.rs"]
mod plugin;
