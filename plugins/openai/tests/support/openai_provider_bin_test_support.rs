    use tokio_util::sync::CancellationToken;


    fn cfg(name: &str) -> Config {
        Config {
            retry_policy: openai_provider::config::RetryPolicy::from_json(r#"{"max_attempts":8,"max_rounds":1,"backoff_multiplier":2,"initial_delay_ms":500,"max_delay_ms":30000,"round_cooldown_ms":0,"jitter_bps":0,"response_headers_timeout_ms":120000}"#).expect("fixture policy"),
            provider_name: name.into(),
            base_url: "http://localhost:11434".into(),
            auth_header: "Authorization".into(),
        }
    }

    fn make_event_body(kind: &str, extra: &[(&str, Value)]) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("kind".into(), Value::String(kind.into()));
        for (k, v) in extra {
            m.insert((*k).to_owned(), v.clone());
        }
        m
    }

    /// Drain the writer channel into a vec of bodies.
    async fn drain(rx: &mut mpsc::Receiver<Line>) -> Vec<Map<String, Value>> {
        let mut out = Vec::new();
        while let Ok(body) = rx.try_recv() {
            out.push(body);
        }
        out
    }
