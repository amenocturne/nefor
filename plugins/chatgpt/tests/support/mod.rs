//! A provider that runs in this process, and the service it talks to, played
//! by the test one request at a time.
#![allow(dead_code)] // Each test target uses its own part.

use std::time::Duration;

use chatgpt_provider::auth::AuthStore;
use chatgpt_provider::dispatcher::Provider;
use chatgpt_provider::responses::{ResponsesClient, StreamLimits};
use chatgpt_provider::transport::{Incoming, Line, TransportError};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Nothing here takes this long unless it never comes.
const SOON: Duration = Duration::from_secs(5);

pub(crate) async fn soon<T>(what: &str, work: impl std::future::Future<Output = T>) -> T {
    match tokio::time::timeout(SOON, work).await {
        Ok(value) => value,
        Err(_) => panic!("waited too long for {what}"),
    }
}

pub(crate) struct Service(TcpListener);

/// One request to the service, waiting for its answer.
pub(crate) struct Request {
    pub(crate) head: String,
    pub(crate) body: Value,
    pub(crate) stream: TcpStream,
}

impl Service {
    pub(crate) async fn start() -> Self {
        Self(TcpListener::bind("127.0.0.1:0").await.unwrap())
    }

    pub(crate) fn url(&self) -> String {
        format!("http://{}", self.0.local_addr().unwrap())
    }

    pub(crate) async fn request(&self) -> Request {
        soon("a request", async {
            let (mut stream, _) = self.0.accept().await.unwrap();
            let mut bytes = Vec::new();
            let end = loop {
                if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                    break end;
                }
                let read = stream.read_buf(&mut bytes).await.unwrap();
                assert!(read > 0, "closed in its headers");
            };
            let head = String::from_utf8(bytes[..end].to_vec()).unwrap();
            let length = head.lines().find_map(|line| {
                let line = line.to_ascii_lowercase();
                line.strip_prefix("content-length: ")?.parse::<usize>().ok()
            });
            while bytes.len() < end + 4 + length.unwrap_or(0) {
                let read = stream.read_buf(&mut bytes).await.unwrap();
                assert!(read > 0, "closed in its body");
            }
            let body = serde_json::from_slice(&bytes[end + 4..]).unwrap_or_default();
            Request { head, body, stream }
        })
        .await
    }

    pub(crate) async fn hears_nothing(&self) {
        let request = tokio::time::timeout(Duration::from_millis(100), self.0.accept()).await;
        assert!(request.is_err(), "nothing should be asked of the service");
    }
}

impl Request {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| {
            let (field, value) = line.split_once(": ")?;
            field.eq_ignore_ascii_case(name).then_some(value)
        })
    }

    pub(crate) async fn answer(self, status: &str, kind: &str, body: &str) {
        self.answer_part(status, kind, body, 0).await;
    }

    /// Promises `missing` more bytes than it sends, and closes.
    pub(crate) async fn answer_part(
        mut self,
        status: &str,
        kind: &str,
        body: &str,
        missing: usize,
    ) {
        let length = body.len() + missing;
        let text = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
        );
        self.stream.write_all(text.as_bytes()).await.unwrap();
        self.stream.shutdown().await.unwrap();
    }

    pub(crate) async fn stream(self, events: &[Value]) {
        self.answer("200 OK", "text/event-stream", &sse(events))
            .await;
    }

    pub(crate) async fn json(self, body: Value) {
        self.answer("200 OK", "application/json", &body.to_string())
            .await;
    }

    /// Starts to answer, and leaves it at that.
    pub(crate) async fn begin(&mut self) {
        let head =
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
        self.stream.write_all(head.as_bytes()).await.unwrap();
    }

    pub(crate) async fn dropped(mut self) {
        let read = soon("the request to be dropped", self.stream.read(&mut [0])).await;
        // Unread bytes in the socket turn the close into a reset.
        assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
    }
}

pub(crate) fn sse(events: &[Value]) -> String {
    events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect()
}

pub(crate) fn said(text: &str) -> Value {
    json!({ "type": "response.output_text.delta", "delta": text })
}

pub(crate) fn made(place: u32, item: Value) -> Value {
    json!({ "type": "response.output_item.done", "output_index": place, "item": item })
}

pub(crate) fn complete() -> Value {
    json!({ "type": "response.completed", "response": { "id": "r" } })
}

pub(crate) fn answer(text: &str) -> [Value; 2] {
    [said(text), complete()]
}

pub(crate) struct Harness {
    input: mpsc::Sender<std::io::Result<Incoming>>,
    pub(crate) lines: mpsc::Receiver<Line>,
    serving: JoinHandle<Result<(), TransportError>>,
}

impl Harness {
    /// Signed in with a token that needs no refresh.
    pub(crate) async fn start(service: &Service) -> Self {
        Self::with_limits(service, StreamLimits::default()).await
    }

    pub(crate) async fn with_limits(service: &Service, limits: StreamLimits) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("auth.json");
        let auth = AuthStore::load_from_disk(&path).await.unwrap();
        auth.apply_auth_set("token".into()).await;
        Self::with_auth(service, auth, limits)
    }

    pub(crate) fn with_auth(service: &Service, auth: AuthStore, limits: StreamLimits) -> Self {
        let client = ResponsesClient::with_http_and_limits(
            reqwest::Client::new(),
            service.url(),
            "installation".into(),
            "test".into(),
            limits,
        );
        let (out, lines) = mpsc::channel(256);
        let (input, incoming) = mpsc::channel(64);
        let provider = Provider::new("chatgpt", auth, client, out);
        let serving = tokio::spawn(provider.serve(incoming));
        Self {
            input,
            lines,
            serving,
        }
    }

    pub(crate) async fn send(&self, kind: &str, mut body: Value) {
        body["kind"] = kind.into();
        let Value::Object(body) = body else {
            unreachable!()
        };
        let from = "engine".into();
        self.input.send(Ok(Incoming { from, body })).await.unwrap();
    }

    pub(crate) async fn fail_input(&self) {
        let broken = std::io::Error::other("broken");
        self.input.send(Err(broken)).await.unwrap();
    }

    /// Asks `gpt-5.5` to answer "hi", with `extra` fields.
    pub(crate) async fn ask(&self, id: &str, extra: Value) {
        let mut body = json!({
            "request_id": id, "model": "gpt-5.5",
            "messages": [{ "role": "user", "content": "hi" }],
        });
        for (field, value) in extra.as_object().into_iter().flatten() {
            body[field] = value.clone();
        }
        self.send("completion.request", body).await;
    }

    pub(crate) async fn request(&self, id: &str, kind: &str, mut body: Value) {
        body["request_id"] = id.into();
        self.send(kind, body).await;
    }

    pub(crate) async fn cancel(&self, id: &str) {
        self.send("cancel", json!({ "request_id": id })).await;
    }

    pub(crate) async fn next(&mut self) -> Value {
        let line = soon("a line", self.lines.recv()).await;
        Value::Object(line.expect("the provider ended"))
    }

    /// The next message of this kind; others are skipped.
    pub(crate) async fn next_of(&mut self, kind: &str) -> Value {
        loop {
            let line = self.next().await;
            if line["kind"] == kind {
                return line;
            }
        }
    }

    /// The events of one request up to its last one.
    pub(crate) async fn events(&mut self, id: &str) -> Vec<Value> {
        let mut events = Vec::new();
        loop {
            let line = self.next().await;
            if line["request_id"] != id {
                continue;
            }
            let last = matches!(
                line["kind"].as_str(),
                Some("completed" | "failed" | "cancelled")
            );
            events.push(line);
            if last {
                return events;
            }
        }
    }

    pub(crate) async fn last_event(&mut self, id: &str) -> Value {
        self.events(id).await.pop().unwrap()
    }

    /// What `serve` returns once nobody reads the output.
    pub(crate) async fn end_without_output(self) -> Result<(), TransportError> {
        drop(self.lines);
        soon("the provider to end", self.serving).await.unwrap()
    }

    /// What `serve` returns once the input has closed or something broke.
    pub(crate) async fn end(self) -> Result<(), TransportError> {
        drop(self.input);
        soon("the provider to end", self.serving).await.unwrap()
    }
}
