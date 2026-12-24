//! Starts the program, and is the service that it asks.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

pub(crate) const WAIT: Duration = Duration::from_secs(10);
const QUIET: Duration = Duration::from_millis(100);

pub(crate) struct Program {
    pub(crate) child: Child,
    pub(crate) stdin: Option<ChildStdin>,
    pub(crate) stdout: Lines<BufReader<ChildStdout>>,
    pub(crate) stderr: Lines<BufReader<ChildStderr>>,
    pub(crate) service: Service,
    pub(crate) folder: TempDir,
}

/// The program with its login in `folder`, and `address` as the place to sign in.
pub(crate) fn command(address: &str, folder: &TempDir) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_chatgpt-provider"));
    command
        .args(["--issuer", address])
        .env("NEFOR_DATA_DIR", folder.path())
        .env_remove("RUST_LOG")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

pub(crate) fn spawn(command: &mut Command) -> Child {
    one_at_a_time(|| command.spawn()).expect("the program starts")
}

/// macOS makes a pipe and only then marks it close-on-exec, so a program that another test
/// starts in between would keep this one's output open.
pub(crate) fn one_at_a_time<T>(start: impl FnOnce() -> T) -> T {
    static STARTING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = STARTING.lock().unwrap_or_else(|error| error.into_inner());
    start()
}

fn merge(into: &mut Value, changes: Value) {
    let changes = changes.as_object().expect("object").clone();
    into.as_object_mut().expect("object").extend(changes);
}

/// A folder with a known ID of the installation, and `login` in its file.
pub(crate) fn folder(login: Option<&Value>) -> TempDir {
    let folder = tempfile::tempdir().expect("a folder");
    let write = |name: &str, text: &str| std::fs::write(folder.path().join(name), text);
    write("chatgpt-installation-id", "installation").expect("the ID");
    if let Some(login) = login {
        write("chatgpt-auth.json", &login.to_string()).expect("the login");
    }
    folder
}

impl Program {
    /// With a token that nothing can renew.
    pub(crate) async fn start() -> Self {
        Self::start_with(&[]).await
    }

    pub(crate) async fn start_with(arguments: &[&str]) -> Self {
        let mut program = Self::start_in(folder(None), arguments).await;
        assert_eq!(program.account().await["state"], "login_required");
        program.give("token").await;
        program
    }

    /// With this login in its file.
    pub(crate) async fn start_signed_in(login: &Value) -> Self {
        let mut program = Self::start_in(folder(Some(login)), &[]).await;
        let connected = json!({"kind": "account", "state": "connected", "source": "oauth"});
        assert_eq!(program.account().await, connected);
        program
    }

    pub(crate) async fn start_in(folder: TempDir, arguments: &[&str]) -> Self {
        Self::start_at("", folder, arguments).await
    }

    /// With the service at this path.
    pub(crate) async fn start_at(path: &str, folder: TempDir, arguments: &[&str]) -> Self {
        let service = Service::start().await;
        let address = service.address();
        let mut command = command(&address, &folder);
        command.args(["--name", "lab", "--base-url", &(address + path)]);
        let mut child = spawn(command.args(arguments));
        let stdout = child.stdout.take().expect("stdout");
        let stderr = child.stderr.take().expect("stderr");
        let mut program = Self {
            stdin: child.stdin.take(),
            stdout: BufReader::new(stdout).lines(),
            stderr: BufReader::new(stderr).lines(),
            child,
            service,
            folder,
        };
        assert_eq!(program.hear().await, json!({"ready": true}));
        program
    }

    pub(crate) async fn give(&mut self, token: &str) {
        self.say(json!({"kind": "token.set", "token": token})).await;
        let connected = json!({"kind": "account", "state": "connected", "source": "auth_set"});
        assert_eq!(self.account().await, connected);
    }

    pub(crate) fn login_file(&self) -> PathBuf {
        self.folder.path().join("chatgpt-auth.json")
    }

    pub(crate) fn saved(&self) -> Value {
        let file = std::fs::read(self.login_file()).expect("a saved login");
        serde_json::from_slice(&file).expect("JSON")
    }

    pub(crate) async fn say(&mut self, body: Value) {
        let line = json!({"from": "test", "body": body}).to_string() + "\n";
        let stdin = self.stdin.as_mut().expect("open input");
        let said = stdin.write_all(line.as_bytes()).await;
        said.expect("the program reads");
    }

    pub(crate) async fn request(&mut self, kind: &str, request_id: &str, fields: Value) {
        let mut request = json!({"kind": kind, "request_id": request_id});
        merge(&mut request, fields);
        self.say(request).await;
    }

    /// Asks for an answer to "hi", with the fields of `changes`.
    pub(crate) async fn ask(&mut self, request_id: &str, changes: Value) {
        let mut fields = json!({"model": "small", "conversation": "talk",
            "messages": [{"role": "user", "content": "hi"}]});
        merge(&mut fields, changes);
        self.request("completion.request", request_id, fields).await;
    }

    pub(crate) async fn cancel(&mut self, request_id: &str) {
        self.request("cancel", request_id, json!({})).await;
    }

    pub(crate) async fn hear(&mut self) -> Value {
        let line = timeout(WAIT, self.stdout.next_line()).await;
        let line = line.expect("a line in time").expect("output");
        serde_json::from_str(&line.expect("a line before the end")).expect("JSON")
    }

    /// The next line, which is about the account.
    pub(crate) async fn account(&mut self) -> Value {
        let account = self.hear().await;
        assert_eq!(account["kind"], "account", "{account}");
        account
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

    pub(crate) async fn last(&mut self) -> Value {
        self.hear_all().await.pop().expect("an end")
    }

    /// One request with these answers of the service. Gives what the program asked for each,
    /// and what it wrote.
    pub(crate) async fn converse(
        &mut self,
        request: Value,
        answers: &[Answer],
    ) -> (Vec<Asked>, Vec<Value>) {
        self.ask("1", request).await;
        let asked = self.service.answer(answers).await;
        let heard = self.hear_all().await;
        self.service.is_quiet().await;
        (asked, heard)
    }

    /// Closes the input, and waits for the end.
    pub(crate) async fn end(&mut self) -> std::process::ExitStatus {
        self.stdin = None;
        let ended = timeout(WAIT, self.child.wait()).await;
        ended.expect("the end in time").expect("status")
    }
}

pub(crate) fn kind(event: &Value) -> &str {
    event["kind"].as_str().expect("kind")
}

pub(crate) fn kinds(heard: &[Value]) -> Vec<&str> {
    heard.iter().map(kind).collect()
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

    /// One answer to each of the next requests.
    pub(crate) async fn answer(&self, answers: &[Answer]) -> Vec<Asked> {
        let mut asked = Vec::new();
        for answer in answers {
            let mut request = self.asked().await;
            request.answer(answer).await;
            asked.push(request);
        }
        asked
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

    /// The method and the path.
    pub(crate) fn line(&self) -> &str {
        self.head.split(" HTTP").next().expect("a line")
    }

    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        let mut lines = self.head.lines();
        lines.find_map(|line| line.strip_prefix(name)?.strip_prefix(": "))
    }

    pub(crate) async fn write(&mut self, text: &str) {
        let written = self.socket.write_all(text.as_bytes()).await;
        written.expect("the program reads its answer");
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
        let read = timeout(WAIT, self.socket.read_u8()).await;
        assert!(read.expect("closed in time").is_err(), "more to read");
    }
}

/// An answer that is no stream. `status` can have headers after it, a line for each.
pub(crate) fn http(status: &str, body: &str) -> Answer {
    Answer::Whole(format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}"
    ))
}

pub(crate) fn gives(body: Value) -> Answer {
    http("200 OK", &body.to_string())
}

/// The beginning of a stream, or all of it.
pub(crate) fn stream(events: &[Value]) -> String {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
    let events = events.iter().map(frame);
    events.fold(head.into(), |text, event| text + &event)
}

pub(crate) fn frame(event: &Value) -> String {
    format!("data: {event}\n\n")
}

pub(crate) fn whole(events: &[Value]) -> Answer {
    Answer::Whole(stream(events))
}

pub(crate) fn said(text: &str) -> Value {
    json!({"type": "response.output_text.delta", "item_id": "msg", "output_index": 0, "delta": text})
}

pub(crate) fn made(place: u32, item: Value) -> Value {
    json!({"type": "response.output_item.done", "output_index": place, "item": item})
}

pub(crate) fn completed() -> Value {
    json!({"type": "response.completed", "response": {"id": "resp", "status": "completed"}})
}

/// The service ends the answer with this error.
pub(crate) fn failed(message: &str) -> Value {
    json!({"type": "response.failed", "response": {"error": {"message": message}}})
}

/// A whole answer.
pub(crate) fn says(text: &str) -> Answer {
    whole(&[said(text), completed()])
}
