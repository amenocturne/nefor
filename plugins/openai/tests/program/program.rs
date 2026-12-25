//! Starts the program, and is the service that it asks.

use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(10);
const QUIET: Duration = Duration::from_millis(100);

pub(crate) struct Program {
    pub(crate) child: Child,
    pub(crate) stdin: Option<ChildStdin>,
    pub(crate) stdout: Lines<BufReader<ChildStdout>>,
    pub(crate) service: Service,
}

/// Tries three times in each of two rounds, and waits for nothing but the first header.
pub(crate) fn policy(changes: Value) -> Value {
    let mut policy = json!({"max_attempts": 3, "max_rounds": 2, "backoff_multiplier": 2,
        "initial_delay_ms": 0, "max_delay_ms": 0, "round_cooldown_ms": 0, "jitter_bps": 0,
        "connect_timeout_ms": 5000, "response_headers_timeout_ms": 5000, "short_request_timeout_ms": 5000});
    merge(&mut policy, changes);
    policy
}

fn merge(into: &mut Value, changes: Value) {
    let changes = changes.as_object().expect("object").clone();
    into.as_object_mut().expect("object").extend(changes);
}

/// The arguments for a service at `address`.
pub(crate) fn arguments(address: &str, policy: &Value) -> Vec<String> {
    let policy = policy.to_string();
    [
        "--name",
        "lab",
        "--base-url",
        address,
        "--retry-policy",
        &policy,
    ]
    .map(str::to_owned)
    .to_vec()
}

pub(crate) fn spawn(arguments: &[String]) -> Child {
    // macOS makes a pipe and only then marks it close-on-exec, so a program that another
    // test starts in between would keep this one's output open.
    static SPAWNING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = SPAWNING.lock().unwrap_or_else(|error| error.into_inner());
    Command::new(env!("CARGO_BIN_EXE_openai-provider"))
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("the program starts")
}

impl Program {
    pub(crate) async fn start() -> Self {
        Self::start_with(json!({}), &[]).await
    }

    pub(crate) async fn start_with(changes: Value, more: &[&str]) -> Self {
        let service = Service::start().await;
        let mut arguments = arguments(&service.address(), &policy(changes));
        arguments.extend(more.iter().map(|&argument| argument.to_owned()));
        let mut child = spawn(&arguments);
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().expect("stdout")).lines();
        let mut program = Self {
            child,
            stdin,
            stdout,
            service,
        };
        assert_eq!(program.hear().await, json!({"ready": true}));
        program
    }

    pub(crate) async fn say(&mut self, body: Value) {
        let line = json!({"from": "test", "body": body}).to_string() + "\n";
        let stdin = self.stdin.as_mut().expect("open input");
        stdin
            .write_all(line.as_bytes())
            .await
            .expect("the program reads");
    }

    /// Asks for an answer to "hi", with the fields of `changes`.
    pub(crate) async fn ask(&mut self, request_id: &str, changes: Value) {
        let mut request = json!({"kind": "completion.request", "request_id": request_id, "model": "small",
            "messages": [{"role": "user", "content": "hi"}]});
        merge(&mut request, changes);
        self.say(request).await;
    }

    pub(crate) async fn hear(&mut self) -> Value {
        let line = timeout(WAIT, self.stdout.next_line())
            .await
            .expect("a line in time");
        let line = line.expect("output").expect("a line before the end");
        serde_json::from_str(&line).expect("JSON")
    }

    /// All about one request, which must be the only one, without its ID and how long it took.
    pub(crate) async fn hear_all(&mut self) -> Vec<Value> {
        let mut heard = Vec::new();
        loop {
            let mut event = self.hear().await;
            let fields = event.as_object_mut().expect("object");
            fields.remove("request_id");
            if let Some(duration) = fields.remove("duration_ms") {
                assert!(duration.is_u64(), "{duration}");
            }
            heard.push(event);
            if ["completed", "failed", "cancelled"].contains(&kind(heard.last().unwrap())) {
                return heard;
            }
        }
    }

    /// One request with these answers of the service. Gives what the program asked for each,
    /// and what it wrote.
    pub(crate) async fn converse(
        &mut self,
        request: Value,
        answers: &[Answer],
    ) -> (Vec<Asked>, Vec<Value>) {
        self.ask("1", request).await;
        let mut asked = Vec::new();
        for answer in answers {
            let mut request = self.service.asked().await;
            request.answer(answer).await;
            asked.push(request);
        }
        let heard = self.hear_all().await;
        self.service.is_quiet().await;
        (asked, heard)
    }
}

pub(crate) fn kind(event: &Value) -> &str {
    event["kind"].as_str().expect("kind")
}

/// What one answer of a service makes the program write.
pub(crate) async fn heard(answer: &str) -> Vec<Value> {
    let mut program = Program::start().await;
    program
        .converse(json!({}), &[Answer::Whole(answer.into())])
        .await
        .1
}

pub(crate) struct Service(TcpListener);

impl Service {
    pub(crate) async fn start() -> Self {
        Self(TcpListener::bind("127.0.0.1:0").await.expect("a free port"))
    }

    pub(crate) fn address(&self) -> String {
        format!("http://{}", self.0.local_addr().expect("address"))
    }

    pub(crate) async fn asked(&self) -> Asked {
        let (mut socket, _) = timeout(WAIT, self.0.accept())
            .await
            .expect("a request in time")
            .expect("accept");
        let mut bytes = Vec::new();
        loop {
            assert!(
                socket.read_buf(&mut bytes).await.expect("request") > 0,
                "half a request"
            );
            let text = String::from_utf8_lossy(&bytes);
            let Some((head, body)) = text.split_once("\r\n\r\n") else {
                continue;
            };
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "));
            if body.len() == length.map_or(0, |length| length.parse().expect("length")) {
                return Asked {
                    head: head.into(),
                    body: body.into(),
                    socket,
                };
            }
        }
    }

    pub(crate) async fn is_quiet(&self) {
        let more = timeout(QUIET, self.0.accept()).await;
        assert!(more.is_err(), "one more request");
    }
}

pub(crate) enum Answer {
    Whole(String),
    /// The connection breaks off after this.
    Cut(String),
    /// Nothing comes after this, and the connection stays.
    Stuck(String),
}

pub(crate) struct Asked {
    pub(crate) head: String,
    pub(crate) body: String,
    pub(crate) socket: TcpStream,
}

impl Asked {
    pub(crate) fn json(&self) -> Value {
        serde_json::from_str(&self.body).expect("JSON")
    }

    pub(crate) async fn write(&mut self, text: &str) {
        self.socket
            .write_all(text.as_bytes())
            .await
            .expect("the program reads its answer");
    }

    pub(crate) async fn answer(&mut self, answer: &Answer) {
        match answer {
            Answer::Whole(text) => {
                self.write(text).await;
                self.socket.shutdown().await.expect("shutdown");
            }
            Answer::Cut(text) => {
                let promised = text.replacen("\r\n\r\n", "\r\nContent-Length: 100000\r\n\r\n", 1);
                self.write(&promised).await;
                self.socket.shutdown().await.expect("shutdown");
            }
            Answer::Stuck(text) => self.write(text).await,
        }
    }

    pub(crate) async fn is_closed(&mut self) {
        let read = timeout(WAIT, self.socket.read_u8())
            .await
            .expect("closed in time");
        assert!(read.is_err(), "the program says more");
    }
}

/// An answer that is no stream.
pub(crate) fn http(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}"
    )
}

pub(crate) fn stream(chunks: &[Value]) -> String {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nConnection: close\r\n\r\n";
    head.to_owned() + &events(chunks)
}

/// More of a stream that has begun.
pub(crate) fn events(chunks: &[Value]) -> String {
    let event = |chunk| format!("data: {chunk}\n\n");
    chunks.iter().map(event).collect()
}

pub(crate) fn delta(delta: Value) -> Value {
    json!({"choices": [{"index": 0, "delta": delta, "finish_reason": null}]})
}

pub(crate) fn finish(reason: &str) -> Value {
    json!({"choices": [{"index": 0, "delta": {}, "finish_reason": reason}]})
}

/// A whole answer.
pub(crate) fn says(text: &str) -> String {
    stream(&[delta(json!({"content": text})), finish("stop")]) + "data: [DONE]\n\n"
}
