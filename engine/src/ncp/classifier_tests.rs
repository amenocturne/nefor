// The real process tests do not acquire a release or substitute a test runner.
fn released_da() -> Option<String> {
    let Some(path) = std::env::var("NEFOR_TEST_REAL_DA").ok() else {
        eprintln!("skipped: NEFOR_TEST_REAL_DA is not set");
        return None;
    };
    Some(path)
}

// The example config's flags for each approval policy (config/classifier.lua).
fn da_argv(da: &str, policy: &str) -> Vec<String> {
    let flags: &[&str] = match policy {
        "ReadOnly" => &["--read-only", "--macos-only", "--help-bypass", "--git", "read"],
        _ => &[
            "--read-only",
            "--macos-only",
            "--help-bypass",
            "--git",
            "read,add,commit,restore-staged,tag,fetch,pull,push",
            "--cargo",
            "local",
            "--ml",
        ],
    };
    std::iter::once(da)
        .chain(flags.iter().copied())
        .map(String::from)
        .collect()
}

fn classifier_fixture() -> (Broker, ConnectionId, MockPlugin) {
    let shared = shared_state();
    let mut broker = Broker::new_detached(Arc::clone(&shared));
    let (peer, transport) = make_transport();
    let (connection, writer) = broker.attach_managed_transport(transport, pn("config"), true);
    lock_shared(&shared).remove_writer(&pn("config"), connection);
    broker.conns_by_id.get_mut(&connection).unwrap().bus = Some(BusPeer { writer: writer.clone(), next: Some(NonZeroUsize::MIN), writing: None });
    broker.executor = Some(OwnedExecutor {
        local_spawn_unproven: false,
        connection,
        writer,
        outcome: None,
        shutdown: VoluntaryShutdown::Unrequested,
        last_append_id: None,
        config_runtime: Some(ConfigRuntime::default()),
        replay: Some(ExecutorInput::new()),
    });
    broker.classifier = Some(classifier::Service::new());
    (broker, connection, peer)
}

const BUDGET: Duration = Duration::from_secs(5);

fn classification(id: u64, argv: &[String], budget: Duration, stdin: &[u8]) -> Value {
    json!({"kind": classifier::CLASSIFY, "request_id": id, "argv": argv,
        "budget_ms": budget.as_millis() as u64, "stdin": stdin})
}

fn classifier_frame(body: &Value) -> String {
    json!({"type":"event", "body":body}).to_string()
}

async fn classifier_reply(peer: &mut MockPlugin, id: u64) -> Value {
    let line = tokio::time::timeout(Duration::from_secs(8), recv_line(peer))
        .await
        .unwrap()
        .unwrap();
    let reply: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(reply["from"], "engine");
    assert_eq!(reply["body"]["kind"], classifier::OUTCOME);
    assert_eq!(reply["body"]["request_id"], id);
    reply["body"]["outcome"].clone()
}

#[tokio::test]
async fn owned_classifier_matches_both_released_profiles_without_running_stdin() {
    let Some(da) = released_da() else { return };
    let (broker, _, mut peer) = classifier_fixture();
    let marker = std::path::Path::new("x");
    assert!(
        !marker.exists(),
        "run the release fixture in a fresh non-Git directory"
    );
    let assertions = async move {
        let mut id = 0;
        for (policy, expected) in [
            (
                "ReadOnly",
                [
                    "safe", "safe", "safe", "unsure", "safe", "unsure", "unsure", "unsure",
                ],
            ),
            (
                "Default",
                [
                    "safe", "safe", "safe", "safe", "safe", "safe", "safe", "denied",
                ],
            ),
        ] {
            for (input, status) in [
                "ls -la",
                "ls -la\n\n",
                "'cat' 'file name'",
                "touch x",
                "git status",
                "git add file",
                "cargo check",
                "rm -rf /",
            ]
            .into_iter()
            .zip(expected)
            {
                id += 1;
                let request = classifier_frame(&classification(
                    id,
                    &da_argv(&da, policy),
                    BUDGET,
                    input.as_bytes(),
                ));
                send_line(&mut peer, &request).await;
                assert_eq!(
                    classifier_reply(&mut peer, id).await["status"],
                    status,
                    "{policy}: {input}"
                );
                // The next response must not belong to this already-settled ID.
                send_line(&mut peer, &request).await;
            }
        }
        assert!(
            !marker.exists(),
            "classification must never execute its stdin"
        );
        id += 1;
        send_line(
            &mut peer,
            &classifier_frame(&classification(id, &da_argv(&da, "Default"), BUDGET, b"\xff")),
        )
        .await;
        let outcome = classifier_reply(&mut peer, id).await;
        assert_eq!(outcome["status"], "unavailable");
        assert!(
            outcome["detail"]
                .as_str()
                .unwrap()
                .contains("reading stdin"),
            "{outcome}"
        );
        peer.writer.shutdown().await.unwrap();
    };
    let (stop, ()) = tokio::time::timeout(Duration::from_secs(25), async {
        tokio::join!(broker.run(), assertions)
    })
    .await
    .unwrap();
    assert!(matches!(
        stop,
        BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
            classifier_wait_unconfirmed: false,
            ..
        })
    ));
}

fn stop_owned_classifier(broker: &Broker) -> libc::pid_t {
    let pid = broker.classifier.as_ref().unwrap().child_pid().unwrap() as libc::pid_t;
    // SAFETY: this PID names our freshly spawned direct child, not a process group.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
    pid
}

fn assert_classifier_reaped(pid: libc::pid_t) {
    // SAFETY: an exact child PID, with no status buffer and a nonblocking wait.
    assert_eq!(
        unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) },
        -1
    );
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ECHILD)
    );
}

#[tokio::test]
async fn owned_classifier_reaps_on_deadline_cancel_cutoff_and_executor_loss() {
    for (reason, budget) in [
        ("deadline", Duration::from_millis(400)),
        ("cancel", Duration::from_secs(5)),
        ("loss", Duration::from_secs(5)),
        ("shutdown", Duration::from_secs(5)),
    ] {
        let Some(da) = released_da() else { return };
        let read_only = da_argv(&da, "ReadOnly");
        let (mut broker, connection, mut peer) = classifier_fixture();
        let request = classification(1, &read_only, budget, b"ls");
        broker.handle_classifier(connection, classifier::CLASSIFY, &request);
        let pid = stop_owned_classifier(&broker);
        // Refreshing or canceling the wrong occurrence cannot change this child.
        broker.handle_classifier(connection, classifier::CLASSIFY, &request);
        let cancel = |id, target| json!({"kind":classifier::CANCEL, "request_id":id, "classification_id":target});
        broker.handle_classifier(connection, classifier::CANCEL, &cancel(2, 99));
        assert_eq!(
            broker.classifier.as_ref().unwrap().child_pid(),
            Some(pid as u32)
        );
        if reason == "loss" {
            broker.observe_executor_loss(connection);
            broker.handle_classifier(
                connection,
                classifier::CLASSIFY,
                &classification(3, &read_only, budget, b"ls"),
            );
        } else if reason == "shutdown" {
            broker.request_local_shutdown_if_unset(ShutdownRequest {
                code: 0,
                reason: "classifier cutoff fixture".into(),
                grace_ms: 1000,
            });
        } else if reason == "cancel" {
            broker.handle_classifier(connection, classifier::CANCEL, &cancel(3, 1));
        } else {
            // No child I/O or wait polling has run; admission, not first poll,
            // started the clock. A concurrent submission cannot replace it.
            broker.handle_classifier(
                connection,
                classifier::CLASSIFY,
                &classification(3, &read_only, budget, b"ls"),
            );
            assert_eq!(
                classifier_reply(&mut peer, 3).await["detail"],
                "classifier already has a pending request"
            );
            tokio::time::sleep(budget).await;
        }
        let stop = tokio::time::timeout(Duration::from_secs(8), async {
            let client = async {
                if matches!(reason, "deadline" | "cancel") {
                    let reply = classifier_reply(&mut peer, 1).await;
                    assert_eq!(reply["status"], "unavailable");
                    assert_eq!(
                        reply["detail"],
                        if reason == "deadline" {
                            "classifier deadline expired"
                        } else {
                            "classifier canceled"
                        }
                    );
                    send_line(&mut peer, &classifier_frame(&request)).await;
                }
                if reason == "shutdown" {
                    // No EOF from the executor until the broker cuts its writer.
                    assert_eq!(recv_line(&mut peer).await, None);
                    peer.writer.shutdown().await.unwrap();
                } else {
                    peer.writer.shutdown().await.unwrap();
                    assert_eq!(recv_line(&mut peer).await, None);
                }
            };
            tokio::join!(broker.run(), client).0
        })
        .await
        .unwrap();
        assert!(
            matches!(
                stop,
                BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                    classifier_wait_unconfirmed: false,
                    ..
                })
            ),
            "{stop:?}"
        );
        assert_classifier_reaped(pid);
    }
}

#[test]
fn owned_classifier_refuses_malformed_requests() {
    let id = NonZeroU64::MIN;
    let exact = b"ls\r\n\0\xff";
    let argv = ["classifier".to_string(), "--flag".to_string()];
    let request = classifier::Request::decode(id, &classification(1, &argv, BUDGET, exact)).unwrap();
    assert_eq!(request.stdin, exact);
    assert_eq!(request.argv, argv);
    assert_eq!(request.budget, BUDGET);
    assert!(classifier::Request::decode(id, &classification(1, &argv, Duration::ZERO, b"ls")).is_err());
    assert!(classifier::Request::decode(id, &classification(1, &[], BUDGET, b"ls")).is_err());
    assert!(
        classifier::Request::decode(id, &classification(1, &[String::new()], BUDGET, b"ls")).is_err()
    );
    assert!(classifier::Request::decode(id, &classification(1, &argv, BUDGET, b"")).is_err());
    let mut extra = classification(1, &argv, BUDGET, b"ls");
    extra["cwd"] = json!("/");
    assert!(classifier::Request::decode(id, &extra).is_err());
}
