    #[test]
    fn completion_events_are_request_correlated() {
        let event = completion_event_body(
            "req-42",
            "tool_call",
            [
                ("id", Value::String("call-1".into())),
                ("name", Value::String("read_file".into())),
                ("arguments", serde_json::json!({"path": "x"})),
            ],
        );
        assert_eq!(
            event.get("request_id").and_then(Value::as_str),
            Some("req-42")
        );
        assert_eq!(
            event.get("kind").and_then(Value::as_str),
            Some("tool_call")
        );
        assert_eq!(event.get("id").and_then(Value::as_str), Some("call-1"));
    }

    #[test]
    fn completion_errors_are_terminal_and_request_correlated() {
        let event = completion_error_body("req-err", "upstream failed");
        assert_eq!(
            event.get("request_id").and_then(Value::as_str),
            Some("req-err")
        );
        assert_eq!(event.get("kind").and_then(Value::as_str), Some("failed"));
        assert_eq!(
            event.get("message").and_then(Value::as_str),
            Some("upstream failed")
        );
    }

    #[test]
    fn direct_completion_model_input_accepts_exact_empty_tool_results() {
        assert!(!completion_request_has_model_input(&[
            Message::system("instructions"),
            Message::assistant("prior answer"),
        ]));
        assert!(!completion_request_has_model_input(&[Message::user("  ")]));
        assert!(completion_request_has_model_input(&[Message::user(
            "question"
        )]));
        assert!(completion_request_has_model_input(&[Message::Tool {
            content: String::new(),
            tool_call_id: "call-1".into(),
        }]));
        assert!(completion_request_has_model_input(&[Message::Tool {
            content: " \n\t".into(),
            tool_call_id: "call-2".into(),
        }]));
    }


    #[test]
    fn snippet_truncates_long_strings() {
        let long = "a".repeat(500);
        let s = snippet(&long);
        assert!(s.ends_with('…'));
        assert!(s.len() < long.len());
    }

    /// Cut inside a character, a string panics, and that ends the process.
    #[test]
    fn snippet_cuts_between_characters() {
        let text = format!("a{}", "ж".repeat(150));
        assert_eq!(snippet(&text), format!("a{}…", "ж".repeat(99)));
    }

    #[test]
    fn models_listed_body_carries_models() {
        let models = vec![
            ModelInfo {
                id: "a".into(),
                context_window: None,
                reasoning_efforts: Vec::new(),
                default_reasoning_effort: None,
            },
            ModelInfo {
                id: "b".into(),
                context_window: Some(128000),
                reasoning_efforts: vec!["low".into(), "high".into()],
                default_reasoning_effort: Some("low".into()),
            },
        ];
        let b = models_listed_body(&models);
        assert_eq!(
            b.get("kind").unwrap().as_str(),
            Some("models.listed")
        );
        let arr = b.get("models").unwrap().as_array().expect("array");
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0].as_str(), Some("a"));
        assert_eq!(arr[1].as_str(), Some("b"));
        let cw = b.get("context_windows").unwrap().as_object().expect("map");
        assert_eq!(cw.len(), 1);
        assert_eq!(cw.get("b").unwrap().as_u64(), Some(128000));
        let caps = b
            .get("model_capabilities")
            .unwrap()
            .as_object()
            .expect("map");
        let reasoning = caps
            .get("b")
            .and_then(|v| v.get("reasoning"))
            .and_then(Value::as_object)
            .expect("reasoning capabilities");
        assert_eq!(
            reasoning
                .get("levels")
                .and_then(Value::as_array)
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            reasoning.get("default").and_then(Value::as_str),
            Some("low")
        );
    }



    #[test]
    fn history_serialization_normalizes_malformed_tool_arguments() {
        let raw = r#"{"path":"x""#;
        let call = openai_provider::openai::ToolCall {
            id: "call-bad".into(),
            kind: "function".into(),
            function: openai_provider::openai::ToolCallFunction {
                name: "read_file".into(),
                arguments: raw.into(),
            },
        };
        let request = serde_json::to_value(Message::assistant_tool_calls(vec![call]))
            .expect("serialize provider history");
        let arguments = request["tool_calls"][0]["function"]["arguments"]
            .as_str()
            .expect("arguments string");
        assert_eq!(serde_json::from_str::<Value>(arguments).unwrap(), raw);
    }

    async fn assert_completion_rejected(messages: Value, expected: &str) {
        let (tx, mut rx) = mpsc::channel(16);
        let config = cfg("ollama");
        let client = reqwest::Client::new();
        let body = make_event_body(
            "completion.request",
            &[("request_id", Value::from("invalid")), ("messages", messages)],
        );
        let completions = Arc::new(CompletionRuns::new());
        dispatch_completion_request(&completions, None, &config, &client, &tx, &body)
            .await
            .expect("dispatch");
        let emitted = drain(&mut rx).await;
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0]["request_id"], "invalid");
        assert_eq!(emitted[0]["kind"], "failed");
        assert_eq!(emitted[0]["message"], expected);
    }

    #[tokio::test]
    async fn direct_completion_rejects_malformed_native_tool_arguments() {
        let raw = r#"{"path":"x""#;
        let messages = serde_json::json!([
            {"role": "user", "content": "read x"},
            {"role": "assistant", "content": "Reading x", "tool_calls": [{
                "id": "call-bad", "type": "function",
                "function": {"name": "read_file", "arguments": raw}
            }]}
        ]);
        assert_completion_rejected(messages, "invalid tool call in completion history").await;
    }

    #[tokio::test]
    async fn direct_completion_rejects_empty_history() {
        assert_completion_rejected(
            serde_json::json!([]),
            "completion request needs at least one non-empty user message or tool result",
        )
        .await;
    }

    #[test]
    fn parse_provider_message_accepts_role_content_object() {
        let v = serde_json::json!({"role": "user", "content": "hi"});
        let parsed = parse_provider_message(Some(&v), "fixture", "https://fixture.invalid", Some("fixture-model")).expect("ok");
        assert_eq!(parsed.message.role(), "user");
        assert_eq!(parsed.message.content(), Some("hi"));
        assert!(parsed.tool_call_failures.is_empty());
    }

    #[test]
    fn parse_provider_message_rejects_empty_user_content() {
        let v = serde_json::json!({"role": "user", "content": ""});
        let err = match parse_provider_message(Some(&v), "fixture", "https://fixture.invalid", Some("fixture-model")) {
            Ok(_) => panic!("empty content should fail"),
            Err(err) => err,
        };
        assert_eq!(err, "user message `content` must be non-empty");
    }

    #[test]
    fn parse_provider_message_preserves_tool_content_including_structured_json() {
        for (content, expected) in [
            (serde_json::json!(""), ""),
            (serde_json::json!(" \n\t"), " \n\t"),
            (serde_json::json!({"lines": []}), "{\"lines\":[]}"),
        ] {
            let value = serde_json::json!({
                "role": "tool",
                "tool_call_id": "call-1",
                "content": content
            });
            let parsed = parse_provider_message(
                Some(&value),
                "fixture",
                "https://fixture.invalid",
                Some("fixture-model"),
            )
            .expect("valid tool message");
            assert_eq!(parsed.message.content(), Some(expected));
        }
    }

    #[test]
    fn parse_provider_message_rejects_missing_or_null_tool_content_and_missing_id() {
        for value in [
            serde_json::json!({"role": "tool", "tool_call_id": "call-1"}),
            serde_json::json!({"role": "tool", "tool_call_id": "call-1", "content": null}),
        ] {
            let err = match parse_provider_message(
                Some(&value),
                "fixture",
                "https://fixture.invalid",
                Some("fixture-model"),
            ) {
                Ok(_) => panic!("missing or null tool content should fail"),
                Err(err) => err,
            };
            assert_eq!(err, "tool message missing `content`");
        }

        let missing_id = serde_json::json!({"role": "tool", "content": ""});
        let err = match parse_provider_message(
            Some(&missing_id),
            "fixture",
            "https://fixture.invalid",
            Some("fixture-model"),
        ) {
            Ok(_) => panic!("missing tool id should fail"),
            Err(err) => err,
        };
        assert_eq!(err, "tool message missing `tool_call_id`");
    }

    #[test]
    fn parse_provider_message_rejects_assistant_without_content_or_tools() {
        let v = serde_json::json!({"role": "assistant", "content": ""});
        let err = match parse_provider_message(Some(&v), "fixture", "https://fixture.invalid", Some("fixture-model")) {
            Ok(_) => panic!("empty assistant should fail"),
            Err(err) => err,
        };
        assert_eq!(
            err,
            "assistant message must have non-empty `content` or `tool_calls`"
        );
    }

    #[test]
    fn parse_provider_message_round_trips_assistant_with_tool_calls() {
        let v = serde_json::json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [{
                "id": "call_1",
                "type": "function",
                "function": {"name": "read_file", "arguments": "{\"path\":\"/x\"}"}
            }]
        });
        let parsed = parse_provider_message(Some(&v), "fixture", "https://fixture.invalid", Some("fixture-model")).expect("ok");
        assert_eq!(parsed.message.role(), "assistant");
        assert!(parsed.message.content().is_none());
        assert_eq!(parsed.message.tool_calls().len(), 1);
        assert_eq!(parsed.message.tool_calls()[0].id, "call_1");
        assert!(parsed.tool_call_failures.is_empty());
    }

    #[test]
    fn parse_provider_message_surfaces_malformed_tool_call_with_id() {
        let v = serde_json::json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [
                {
                    "id": "call_good",
                    "type": "function",
                    "function": {"name": "read_file", "arguments": "{\"path\":\"/x\"}"}
                },
                {
                    "id": "call_bad",
                    "garbage": true
                }
            ]
        });
        let parsed = parse_provider_message(Some(&v), "fixture", "https://fixture.invalid", Some("fixture-model")).expect("ok");
        assert_eq!(parsed.message.tool_calls().len(), 1);
        assert_eq!(parsed.message.tool_calls()[0].id, "call_good");
        assert_eq!(parsed.tool_call_failures.len(), 1);
        assert_eq!(parsed.tool_call_failures[0].id.as_deref(), Some("call_bad"));
        assert!(!parsed.tool_call_failures[0].error.is_empty());
    }

    #[test]
    fn parse_provider_message_surfaces_malformed_tool_call_without_id() {
        let v = serde_json::json!({
            "role": "assistant",
            "content": "hi",
            "tool_calls": [{"no_id": true}]
        });
        let parsed = parse_provider_message(Some(&v), "fixture", "https://fixture.invalid", Some("fixture-model")).expect("ok");
        assert!(parsed.message.tool_calls().is_empty());
        assert_eq!(parsed.tool_call_failures.len(), 1);
        assert!(parsed.tool_call_failures[0].id.is_none());
    }

    #[tokio::test]
    async fn publisher_overflow_drops_work_instead_of_reporting_success() {
        let (wire, mut output) = mpsc::channel(16);
        let (publisher, input) = Publisher::new(1);
        let completed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed = completed.clone();
        let result = publisher.run(&wire, input, &CancellationToken::new(), async {
            publisher.try_send(completion_error_body("req", "first")).expect("first handoff");
            assert!(publisher.try_send(completion_error_body("req", "second")).is_err());
            std::future::pending::<()>().await;
            observed.store(true, std::sync::atomic::Ordering::SeqCst);
        }).await;
        assert!(matches!(result, Err(publisher::OutputFailure::Full)));
        assert!(!completed.load(std::sync::atomic::Ordering::SeqCst));
        assert!(output.try_recv().is_err(), "no queued progress after failure");
    }

    #[tokio::test]
    async fn terminal_fallback_carries_its_error_category() {
        let (wire, mut output) = mpsc::channel(16);
        publisher::terminal(&wire, &CancellationToken::new(), &CancellationToken::new(), completion_error_body("req", ADMISSION_FAILURE), "output_backpressure").await.expect("fallback");
        let event = output.recv().await.expect("fallback");
        assert_eq!(event["request_id"], "req");
        assert_eq!(event["kind"], "failed");
        assert_eq!(event["error_category"], "output_backpressure");
    }

    #[tokio::test]
    async fn fallback_after_writer_closed_is_not_replaced() {
        let (wire, output) = mpsc::channel(1);
        drop(output);
        assert!(matches!(publisher::terminal(&wire, &CancellationToken::new(), &CancellationToken::new(), completion_error_body("req", ADMISSION_FAILURE), "output_backpressure").await, Err(TransportError::WriterClosed)));
    }

    #[tokio::test]
    async fn hard_cancel_suppresses_a_fallback_waiting_for_writer_capacity() {
        let (wire, mut output) = mpsc::channel(1);
        send_line(&wire, completion_error_body("req", "earlier")).await.expect("fill wire queue");
        let abandoned = CancellationToken::new();
        let cancel = abandoned.clone();
        let task = tokio::spawn(async move {
            publisher::terminal(&wire, &CancellationToken::new(), &abandoned, completion_error_body("req", ADMISSION_FAILURE), "output_admission").await
        });
        tokio::task::yield_now().await;
        cancel.cancel();
        task.await.expect("join").expect("suppressed fallback");
        assert!(output.recv().await.is_some());
        assert!(output.try_recv().is_err(), "hard-cancelled request receives no later error");
    }
