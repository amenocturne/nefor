    #[tokio::test]
    async fn direct_structured_completion_suppresses_text_deltas_but_keeps_terminal_json() {
        let events = dispatch_direct_completion(Some(serde_json::json!({
            "type": "object",
            "properties": {"content": {"type": "string"}},
            "required": ["content"],
        })))
        .await;

        assert!(!events
            .iter()
            .any(|event| { event.get("event").and_then(Value::as_str) == Some("text_delta") }));
        assert!(events.iter().any(|event| {
            event.get("event").and_then(Value::as_str) == Some("reasoning_delta")
        }));
        assert!(events
            .iter()
            .any(|event| event.get("event").and_then(Value::as_str) == Some("usage")));
        let usage = events
            .iter()
            .find(|event| event.get("event").and_then(Value::as_str) == Some("usage"))
            .expect("usage event");
        assert!(usage.get("duration_ms").and_then(Value::as_u64).is_some());
        let reasoning_end = events
            .iter()
            .find(|event| event.get("event").and_then(Value::as_str) == Some("reasoning_end"))
            .expect("reasoning end event");
        assert!(reasoning_end
            .get("duration_ms")
            .and_then(Value::as_u64)
            .is_some());
        let terminal = events.last().expect("terminal event");
        assert_eq!(
            terminal.get("event").and_then(Value::as_str),
            Some("completed")
        );
        assert_eq!(
            terminal.get("text").and_then(Value::as_str),
            Some(r#"{"content":"ok"}"#)
        );
        assert_eq!(
            terminal.get("model").and_then(Value::as_str),
            Some("qwen2.5-coder:7b")
        );
        assert!(terminal
            .get("duration_ms")
            .and_then(Value::as_u64)
            .is_some());
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(
                    event.get("event").and_then(Value::as_str),
                    Some("completed" | "error")
                ))
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn direct_unstructured_completion_still_emits_text_deltas() {
        let events = dispatch_direct_completion(None).await;
        let deltas: Vec<_> = events
            .iter()
            .filter(|event| event.get("event").and_then(Value::as_str) == Some("text_delta"))
            .filter_map(|event| event.get("text").and_then(Value::as_str))
            .collect();

        assert_eq!(deltas, vec![r#"{"content":"#, r#""ok"}"#]);
        assert_eq!(
            events
                .last()
                .and_then(|event| event.get("text"))
                .and_then(Value::as_str),
            Some(r#"{"content":"ok"}"#)
        );
    }

    #[tokio::test]
    async fn direct_completion_caches_tools_unsupported_per_model() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        #[derive(Clone, Copy)]
        struct DirectTestDeps<'a> {
            completions: &'a Arc<CompletionRuns>,
            auth: &'a Arc<AuthStore>,
            catalog: &'a Arc<ToolCatalog>,
        }

        async fn read_request(stream: &mut tokio::net::TcpStream) -> Value {
            let mut bytes = Vec::new();
            let mut buffer = [0_u8; 4096];
            loop {
                let read = stream.read(&mut buffer).await.expect("read request");
                assert!(read > 0, "request closed before its complete body");
                bytes.extend_from_slice(&buffer[..read]);
                let Some(headers_end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") else {
                    continue;
                };
                let headers = String::from_utf8_lossy(&bytes[..headers_end]);
                let content_length = headers
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|value| value.trim().parse::<usize>().ok())
                    })
                    .expect("content length");
                let body_start = headers_end + 4;
                if bytes.len() >= body_start + content_length {
                    return serde_json::from_slice(&bytes[body_start..body_start + content_length])
                        .expect("request json");
                }
            }
        }

        async fn dispatch_and_wait(
            request_id: &str,
            model: &str,
            deps: DirectTestDeps<'_>,
            config: &Config,
            client: &reqwest::Client,
            tx: &mpsc::Sender<Line>,
            rx: &mut mpsc::Receiver<Line>,
        ) {
            let body = make_event_body(
                "ollama.completion.request",
                &[
                    ("request_id", Value::String(request_id.into())),
                    ("model", Value::String(model.into())),
                    (
                        "messages",
                        serde_json::json!([{"role": "user", "content": "answer"}]),
                    ),
                    ("tools", serde_json::json!(["read_file"])),
                    (
                        "tool_specs",
                        serde_json::json!([{
                            "name": "read_file", "description": "Read a file",
                            "parameters": {"type": "object"}
                        }]),
                    ),
                    (
                        "conversation_id",
                        Value::String("stable-provider-context".into()),
                    ),
                ],
            );
            dispatch_event_with_completions(
                deps.completions,
                deps.auth,
                deps.catalog,
                config,
                client,
                tx,
                "mag",
                &body,
            )
            .await
            .expect("dispatch completion");

            loop {
                let outgoing = tokio::time::timeout(Duration::from_secs(2), rx.recv())
                    .await
                    .expect("completion timeout")
                    .expect("completion channel");
                let event = outgoing.get("event").and_then(Value::as_str);
                if matches!(event, Some("completed" | "error")) {
                    assert_eq!(event, Some("completed"));
                    break;
                }
            }
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("address");
        let (request_tx, mut request_rx) = mpsc::channel(4);
        let server = tokio::spawn(async move {
            for index in 0..4 {
                let (mut stream, _) = listener.accept().await.expect("accept");
                request_tx
                    .send(read_request(&mut stream).await)
                    .await
                    .expect("capture request");
                if index == 0 {
                    let body = r#"{"error":"model does not support tools"}"#;
                    let response = format!(
                        "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(), body
                    );
                    stream
                        .write_all(response.as_bytes())
                        .await
                        .expect("write 400");
                } else {
                    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n\
                                data: {\"choices\":[{\"finish_reason\":\"stop\"}]}\n\n\
                                data: [DONE]\n\n";
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(), body
                    );
                    stream
                        .write_all(response.as_bytes())
                        .await
                        .expect("write 200");
                }
            }
        });

        let auth = Arc::new(AuthStore::from_env_key(Some("test-key".into())));
        let completions = Arc::new(CompletionRuns::new());
        let catalog = Arc::new(ToolCatalog::new());
        let deps = DirectTestDeps {
            completions: &completions,
            auth: &auth,
            catalog: &catalog,
        };
        let mut config = cfg("ollama");
        config.base_url = format!("http://{addr}");
        let client = reqwest::Client::builder().build().expect("client");
        let (tx, mut rx) = mpsc::channel(32);

        dispatch_and_wait("first-a", "model-a", deps, &config, &client, &tx, &mut rx).await;
        dispatch_and_wait("second-a", "model-a", deps, &config, &client, &tx, &mut rx).await;
        dispatch_and_wait("first-b", "model-b", deps, &config, &client, &tx, &mut rx).await;

        server.await.expect("server");
        let mut tool_presence = Vec::new();
        while let Some(request) = request_rx.recv().await {
            tool_presence.push(request.get("tools").is_some());
        }
        assert_eq!(tool_presence, vec![true, false, false, true]);
    }

    async fn request_models(status: &'static str, body: &'static str) -> Map<String, Value> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");

        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.expect("accept");
            let mut buf = vec![0u8; 4096];
            let mut acc = String::new();
            while !acc.contains("\r\n\r\n") {
                let n = s.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                acc.push_str(&String::from_utf8_lossy(&buf[..n]));
            }
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = s.write_all(response.as_bytes()).await;
            let _ = s.shutdown().await;
        });

        let (auth, tx, mut rx) = auth_test_rig(Some("envkey"));
        let catalog = Arc::new(ToolCatalog::new());
        let mut config = cfg("ollama");
        config.base_url = format!("http://{}", addr);
        let client = reqwest::Client::builder().build().expect("client");

        let body = make_event_body("ollama.models.list_requested", &[]);
        dispatch_event(
            &auth,
            &catalog,
            &config,
            &client,
            &tx,
            "test-caller",
            &body,
        )
        .await
        .expect("dispatch ok");

        server.await.expect("server");

        let emitted = drain(&mut rx).await;
        assert_eq!(emitted.len(), 1);
        emitted.into_iter().next().expect("model list event")
    }

    #[tokio::test]
    async fn a_failed_model_list_says_so_with_the_reason() {
        let event = request_models("403 Forbidden", "denied").await;
        assert_eq!(event["kind"], "ollama.models.list_failed");
        assert_eq!(event["message"], "HTTP 403: denied");
    }

    #[tokio::test]
    async fn models_list_requested_emits_models_listed_event() {
        let body = r#"{"object":"list","data":[{"id":"qwen2.5-coder:7b"},{"id":"llama3:8b"}]}"#;
        let event = request_models("200 OK", body).await;
        assert_eq!(
            event.get("kind").unwrap().as_str(),
            Some("ollama.models.listed")
        );
        let arr = event.get("models").unwrap().as_array().expect("array");
        // Sorted alphabetically.
        assert_eq!(arr[0].as_str(), Some("llama3:8b"));
        assert_eq!(arr[1].as_str(), Some("qwen2.5-coder:7b"));
    }

    #[tokio::test]
    async fn supervisor_shutdown_drops_network_and_releases_both_completion_slots() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let mut config = cfg("fixture"); config.base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let completions = Arc::new(CompletionRuns::new());
        let auth = Arc::new(AuthStore::from_env_key(None));
        let catalog = Arc::new(ToolCatalog::new());
        let client = reqwest::Client::new();
        let (wire, mut output) = mpsc::channel(32);
        let tasks = Arc::new(publisher::Tasks::default());
        publisher::TASKS.scope(tasks.clone(), async {
            for id in ["shutdown-first", "shutdown-second"] {
                let request = make_event_body("fixture.completion.request", &[
                    ("request_id", Value::String(id.into())),
                    ("messages", serde_json::json!([{"role":"user", "content":id}])),
                ]);
                dispatch_completion_request(
                    &completions, &auth, &catalog, &config, &client, &wire, &request,
                ).await.expect("completion");
            }
        }).await;
        let (mut first, mut second) = tokio::time::timeout(Duration::from_secs(2), async {
            let (mut first, _) = listener.accept().await.expect("first HTTP request");
            let (mut second, _) = listener.accept().await.expect("second HTTP request");
            read_local_request(&mut first).await;
            read_local_request(&mut second).await;
            (first, second)
        }).await.expect("both requests in flight");
        tokio::time::timeout(Duration::from_secs(2), tasks.shutdown()).await.expect("bounded shutdown").expect("joined");
        for id in ["shutdown-first", "shutdown-second"] {
            assert!(completions.begin(id.into()).await.is_ok(), "slot still held: {id}");
        }
        assert!(output.try_recv().is_err(), "teardown must not invent terminal");
        use tokio::io::AsyncReadExt;
        let mut byte = [0;1];
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), first.read(&mut byte)).await.expect("network closed").expect("read"), 0);
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), second.read(&mut byte)).await.expect("network closed").expect("read"), 0);
    }

    #[tokio::test]
    async fn synchronous_stream_callback_full_cancels_network_without_cancelling_request_identity() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let mut config = cfg("fixture"); config.base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            read_local_request(&mut stream).await;
            let body = "data: {\"choices\":[{\"delta\":{\"content\":\"one\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"two\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"three\"}}]}\n\n";
            // Leave the response unfinished so cancellation must close the socket.
            stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 999999\r\n\r\n{body}").as_bytes()).await.expect("stream");
            let mut byte = [0;1];
            assert_eq!(tokio::time::timeout(Duration::from_secs(2), stream.read(&mut byte)).await.expect("cancelled socket").expect("read"), 0);
        });
        let parent = CancellationToken::new();
        let (publisher, input) = Publisher::for_invocation(1, &parent, &parent);
        let (wire, mut output) = mpsc::channel(8);
        let client = reqwest::Client::new();
        let result = tokio::time::timeout(Duration::from_secs(2), publisher.run(&wire, input, &CancellationToken::new(), async {
            let _ = run_completion_attempt(&client, &config, None, "test-model", &[Message::user("answer")], None, None, None, None, publisher.cancellation_token(), &publisher, "req").await;
            let _ = publisher.send(completion_event_body("fixture.", "req", "completed", [])).await;
        })).await.expect("publisher termination");
        assert!(matches!(result, Err(publisher::OutputFailure::Full)));
        assert!(publisher.cancellation_token().is_cancelled());
        assert!(!parent.is_cancelled(), "backpressure is not caller hard-cancel");
        assert!(output.try_recv().is_err(), "no progress or success after queue rejection");
        server.await.expect("server");
    }
