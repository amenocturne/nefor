//! Starts the program and speaks to it as its owner does.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tempfile::TempDir;

/// Only a mistake lasts this long.
const PATIENCE: Duration = Duration::from_secs(30);

pub(crate) struct Program {
    pub(crate) child: Child,
    pub(crate) input: Option<ChildStdin>,
    output: Receiver<Value>,
    pub(crate) folder: Folder,
}

/// Where the program is started, with the home folder `home` in it.
pub(crate) struct Folder {
    _scratch: TempDir,
    root: PathBuf,
}

impl Folder {
    fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let folder = Self {
            _scratch: scratch,
            root,
        };
        folder.mkdir("home");
        folder
    }

    pub(crate) fn path(&self, name: &str) -> String {
        self.root.join(name).to_str().unwrap().to_owned()
    }

    pub(crate) fn put(&self, name: &str, bytes: impl AsRef<[u8]>) -> String {
        std::fs::write(self.path(name), bytes).unwrap();
        self.path(name)
    }

    pub(crate) fn get(&self, name: &str) -> Option<Vec<u8>> {
        let path = PathBuf::from(self.path(name));
        path.is_file().then(|| std::fs::read(path).unwrap())
    }

    pub(crate) fn text(&self, name: &str) -> String {
        std::fs::read_to_string(self.path(name)).unwrap()
    }

    pub(crate) fn mkdir(&self, name: &str) {
        std::fs::create_dir(self.path(name)).unwrap();
    }

    pub(crate) fn link(&self, to: impl AsRef<Path>, name: &str) {
        symlink(to, self.path(name)).unwrap();
    }

    pub(crate) fn mv(&self, from: &str, to: &str) {
        std::fs::rename(self.path(from), self.path(to)).unwrap();
    }

    pub(crate) fn rm(&self, name: &str) {
        std::fs::remove_file(self.path(name)).unwrap();
    }

    pub(crate) fn pipe(&self, name: &str) {
        let made = Command::new("mkfifo").arg(self.path(name)).status();
        assert!(made.unwrap().success());
    }
}

pub(crate) fn wait_for<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(started.elapsed() < PATIENCE, "still waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

const LIMITS: [&str; 10] = [
    "--read-file-max-bytes",
    "10000",
    "--edit-file-max-bytes",
    "20000",
    "--image-file-max-bytes",
    "9000000",
    "--sent-image-max-bytes",
    "5000000",
    "--command-output-max-bytes",
    "1048576",
];

impl Program {
    pub(crate) fn start() -> Self {
        Self::start_with(&[], None)
    }

    /// It writes only in two steps.
    pub(crate) fn start_prepared() -> Self {
        Self::start_with(&["--prepared-writes-only"], None)
    }

    /// `home` is what the environment says instead of the folder `home`.
    pub(crate) fn start_prepared_at(home: &str) -> Self {
        Self::start_with(&["--prepared-writes-only"], Some(home))
    }

    fn start_with(arguments: &[&str], home: Option<&str>) -> Self {
        // macOS makes a pipe and only then marks it close-on-exec, so a program that another
        // test starts in between would keep this one's output open.
        static SPAWNING: Mutex<()> = Mutex::new(());
        let one = SPAWNING.lock().unwrap_or_else(PoisonError::into_inner);
        let folder = Folder::new();
        let mut child = Command::new(env!("CARGO_BIN_EXE_basic-tools"))
            .args(LIMITS)
            .args(arguments)
            .env("HOME", home.unwrap_or(&folder.path("home")))
            .current_dir(&folder.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        drop(one);
        let (lines, output) = mpsc::channel();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in stdout.lines() {
                let line = serde_json::from_str(&line.unwrap()).unwrap();
                if lines.send(line).is_err() {
                    return;
                }
            }
        });
        let program = Self {
            input: child.stdin.take(),
            child,
            output,
            folder,
        };
        assert_eq!(program.hear(), Some(json!({"ready": true})));
        program
    }

    pub(crate) fn say(&mut self, request: Value) {
        self.say_bytes(format!("{request}\n").as_bytes());
    }

    pub(crate) fn say_bytes(&mut self, bytes: &[u8]) {
        let input = self.input.as_mut().unwrap();
        input.write_all(bytes).unwrap();
    }

    /// None when the program has closed its output.
    pub(crate) fn hear(&self) -> Option<Value> {
        match self.output.recv_timeout(PATIENCE) {
            Ok(line) => Some(line),
            Err(RecvTimeoutError::Disconnected) => None,
            Err(RecvTimeoutError::Timeout) => panic!("the program says nothing"),
        }
    }

    /// What is streamed until the next answer, and that answer, which must be to `id`.
    pub(crate) fn hear_all(&self, id: &str) -> (Vec<Value>, Result<Value, String>) {
        let mut streamed = Vec::new();
        loop {
            let mut line = self.hear().expect("an answer before the end");
            assert_eq!(line["id"], id);
            if line.get("stream").is_some() {
                streamed.push(line);
                continue;
            }
            let answer = match line["error"].take() {
                Value::Null => Ok(line["output"].take()),
                error => Err(error.as_str().unwrap().to_owned()),
            };
            return (streamed, answer);
        }
    }

    pub(crate) fn hear_answer(&self, id: &str) -> Result<Value, String> {
        self.hear_all(id).1
    }

    pub(crate) fn ask(&mut self, operation: &str, args: Value) -> Result<Value, String> {
        self.say(json!({"id": "1", "operation": operation, "args": args}));
        self.hear_answer("1")
    }

    pub(crate) fn run(&mut self, script: &str) -> Result<Value, String> {
        self.start_script("1", script, 0);
        self.hear_answer("1")
    }

    /// A timeout of 0 is none.
    pub(crate) fn start_script(&mut self, id: &str, script: &str, timeout_ms: u64) {
        let args = json!({"script": script, "cwd": self.folder.root,
            "timeout": {"present": timeout_ms > 0, "milliseconds": timeout_ms}});
        self.say(json!({"id": id, "operation": "shell.script", "args": args}));
    }

    pub(crate) fn cancel(&mut self, id: &str) {
        self.say(json!({"id": id, "operation": "capability.cancel"}));
    }

    pub(crate) fn stop_hearing(&mut self) {
        self.output = mpsc::channel().1;
    }

    pub(crate) fn exit_status(&mut self) -> ExitStatus {
        wait_for("the end of the program", || self.child.try_wait().unwrap())
    }

    /// Closes its input, as an owner that quits does. Gives what it still says.
    pub(crate) fn finish(mut self) -> (Vec<Value>, Folder) {
        self.input = None;
        assert!(self.exit_status().success());
        let lines = std::iter::from_fn(|| self.hear()).collect();
        (lines, self.folder)
    }
}
