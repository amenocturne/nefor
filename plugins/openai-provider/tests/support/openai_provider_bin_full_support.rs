    async fn dispatch_direct_completion(output_schema: Option<Value>) -> Vec<Map<String, Value>> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut request = Vec::new();
            let mut buffer = [0; 4096];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream.read(&mut buffer).await.expect("read request");
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
            }
            let body = "data: {\"choices\":[{\"delta\":{\"reasoning\":\"checking\"}}]}\n\n\
                        data: {\"choices\":[{\"delta\":{\"content\":\"{\\\"content\\\":\"}}]}\n\n\
                        data: {\"choices\":[{\"delta\":{\"content\":\"\\\"ok\\\"}\"}}]}\n\n\
                        data: {\"choices\":[{\"finish_reason\":\"stop\"}]}\n\n\
                        data: {\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n\
                        data: [DONE]\n\n";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream
                .write_all(response.as_bytes())
                .await
                .expect("write response");
        });

        let auth = Arc::new(AuthStore::from_env_key(Some("test-key".into())));
        let chats = fresh_chats("test-model");
        let completions = Arc::new(CompletionRuns::new());
        let catalog = Arc::new(ToolCatalog::new());
        let mut config = cfg("ollama");
        config.base_url = format!("http://{addr}");
        let client = reqwest::Client::builder().build().expect("client");
        let (tx, mut rx) = mpsc::channel(16);
        let mut body = make_event_body(
            "ollama.completion.request",
            &[
                ("request_id", Value::String("req-direct".into())),
                (
                    "messages",
                    serde_json::json!([{"role": "user", "content": "answer"}]),
                ),
            ],
        );
        if let Some(schema) = output_schema {
            body.insert("output_schema".into(), schema);
        }

        dispatch_event_with_completions(
            &chats,
            &completions,
            &auth,
            &catalog,
            &config,
            &client,
            &tx,
            "mag",
            &body,
        )
        .await
        .expect("dispatch ok");

        let mut emitted = Vec::new();
        loop {
            let outgoing = tokio::time::timeout(Duration::from_secs(2), rx.recv())
                .await
                .expect("completion event timeout")
                .expect("completion event channel closed");
            let event = outgoing;
            let terminal = matches!(
                event.get("event").and_then(Value::as_str),
                Some("completed" | "error")
            );
            emitted.push(event);
            if terminal {
                break;
            }
        }
        server.await.expect("server task");
        emitted
    }

    async fn read_local_request(stream: &mut tokio::net::TcpStream) {
        use tokio::io::AsyncReadExt;
        let mut bytes = Vec::new();
        let mut buffer = [0; 8192];
        loop {
            let n = stream.read(&mut buffer).await.expect("request read");
            assert!(n > 0);
            bytes.extend_from_slice(&buffer[..n]);
            if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&bytes[..end]);
                let length = headers.lines().find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").and_then(|s| s.trim().parse::<usize>().ok())).expect("length");
                if bytes.len() >= end + 4 + length { return; }
            }
        }
    }
