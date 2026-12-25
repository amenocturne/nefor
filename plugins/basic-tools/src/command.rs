//! `process.exec` and `shell.script`: a command with all the processes it starts.

use std::future::{pending, Future};
use std::io::{self, ErrorKind};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::pin::pin;
use std::process::{ExitStatus, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, ChildStdin};
use tokio::sync::oneshot;

use crate::error::{object, ToolError};
use crate::output::follow;
use crate::Call;

pub(crate) struct Command {
    program: String,
    arguments: Vec<String>,
    cwd: String,
    timeout: Option<Duration>,
    stdin: Option<String>,
}

/// Why a command was killed.
enum Stopped {
    Cancelled,
    TimedOut(Duration),
    /// The program quits.
    Quit,
}

impl Command {
    pub(crate) fn program(args: &Value) -> Result<Self, ToolError> {
        let tool = "process.exec";
        let args = object(tool, args)?;
        let argv = args
            .get("argv")
            .and_then(Value::as_array)
            .ok_or_else(|| ToolError::bad_args(tool, "missing required array field `argv`"))?;
        let argv: Option<Vec<_>> = argv
            .iter()
            .map(|argument| argument.as_str().map(str::to_owned))
            .collect();
        let mut argv = argv
            .ok_or_else(|| ToolError::bad_args(tool, "every `argv` item must be a string"))?
            .into_iter();
        let program = argv.next().filter(|program| !program.is_empty());
        let program = program.ok_or_else(|| {
            ToolError::bad_args(
                tool,
                "`argv` must be non-empty and `argv[0]` must name an executable",
            )
        })?;
        Self::new(tool, args, program, argv.collect())
    }

    pub(crate) fn script(args: &Value) -> Result<Self, ToolError> {
        let tool = "shell.script";
        let args = object(tool, args)?;
        let script = non_empty(tool, args, "script")?;
        Self::new(tool, args, "/bin/sh".into(), vec!["-c".into(), script])
    }

    fn new(
        tool: &'static str,
        args: &Map<String, Value>,
        program: String,
        arguments: Vec<String>,
    ) -> Result<Self, ToolError> {
        Ok(Self {
            program,
            arguments,
            cwd: non_empty(tool, args, "cwd")?,
            timeout: timeout(args.get("timeout"))
                .map_err(|problem| ToolError::bad_args(tool, problem))?,
            stdin: match args.get("stdin") {
                None | Some(Value::Null) => None,
                Some(Value::String(stdin)) => Some(stdin.clone()),
                Some(_) => return Err(ToolError::bad_args(tool, "`stdin` must be a string")),
            },
        })
    }

    /// Until the command ends or is killed. It is cancelled by sending, and killed without an
    /// answer when the sender is dropped. The result has at most `most_output` bytes of each
    /// stream.
    pub(crate) async fn run(
        self,
        call: Call,
        cancelled: oneshot::Receiver<()>,
        most_output: usize,
    ) {
        match self.run_until(&call, cancelled, most_output).await {
            Ok(Some(result)) => call.answer(Ok::<_, ToolError>(result)),
            Ok(None) => {}
            Err(error) => call.answer(Err(error)),
        }
    }

    async fn run_until(
        self,
        call: &Call,
        cancelled: oneshot::Receiver<()>,
        most_output: usize,
    ) -> Result<Option<Value>, ToolError> {
        let mut child = self.spawn()?;
        let mut group = Group(child.id());
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let mut printed = pin!(printed(
            follow(stdout, "stdout", call, most_output),
            follow(stderr, "stderr", call, most_output),
            feed(child.stdin.take(), self.stdin),
        ));
        let mut output = None;
        let stopped = tokio::select! {
            stopped = stopped(cancelled, self.timeout) => stopped,
            // The command itself can end before others that it started and that still print.
            // It is reaped only after them: until then its ID can't name another group.
            status = async { output = Some(printed.as_mut().await); child.wait().await } => {
                group.0 = None;
                let status = status.map_err(process_io("waiting for process"))?;
                let (stdout, stderr) = output.transpose()?.unwrap_or_default();
                return Ok(Some(json!({
                    "stdout": stdout, "stderr": stderr, "termination": termination(status),
                })));
            }
        };
        group.kill().await;
        child
            .wait()
            .await
            .map_err(process_io("reaping process after termination"))?;
        if matches!(stopped, Stopped::Quit) {
            return Ok(None);
        }
        let (stdout, stderr) = match output {
            Some(output) => output?,
            None => printed.await?,
        };
        match stopped {
            Stopped::TimedOut(timeout) => Err(ToolError::ProcessTimeout {
                timeout_ms: timeout.as_millis(),
                stdout,
                stderr,
            }),
            _ => Err(ToolError::ProcessCancelled { stdout, stderr }),
        }
    }

    fn spawn(&self) -> Result<Child, ToolError> {
        let mut command = tokio::process::Command::new(&self.program);
        let stdin = match self.stdin {
            Some(_) => Stdio::piped(),
            None => Stdio::null(),
        };
        command
            .args(&self.arguments)
            .current_dir(&self.cwd)
            .stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        // macOS makes a pipe and only then marks it close-on-exec, so a child started in
        // between inherits it, and its reader waits for that child too. Start one child at a
        // time.
        static SPAWNING: Mutex<()> = Mutex::new(());
        let _one = SPAWNING.lock().unwrap_or_else(PoisonError::into_inner);
        command.spawn().map_err(|error| {
            let program = self.program.clone();
            match error.kind() {
                ErrorKind::NotFound | ErrorKind::NotADirectory
                    if !Path::new(&self.cwd).is_dir() =>
                {
                    ToolError::NoWorkingFolder {
                        program,
                        cwd: self.cwd.clone(),
                    }
                }
                _ => ToolError::ProcessSpawn {
                    program,
                    message: error.to_string(),
                },
            }
        })
    }
}

fn non_empty(
    tool: &'static str,
    args: &Map<String, Value>,
    field: &str,
) -> Result<String, ToolError> {
    match args.get(field).and_then(Value::as_str) {
        None | Some("") => Err(ToolError::bad_args(
            tool,
            format!("missing required non-empty string field `{field}`"),
        )),
        Some(text) => Ok(text.to_owned()),
    }
}

/// `{ present, milliseconds }`, because MAG has no optional fields.
fn timeout(value: Option<&Value>) -> Result<Option<Duration>, &'static str> {
    let value = value.ok_or("missing required object field `timeout`")?;
    let fields = value.as_object().ok_or("`timeout` must be an object")?;
    let present = fields.get("present").and_then(Value::as_bool);
    let present = present.ok_or("`timeout.present` must be a boolean")?;
    let milliseconds = fields.get("milliseconds").and_then(Value::as_u64);
    let milliseconds =
        milliseconds.ok_or("`timeout.milliseconds` must be a non-negative integer")?;
    match (present, milliseconds) {
        (false, 0) => Ok(None),
        (false, _) => Err("`timeout.milliseconds` must be 0 when `timeout.present` is false"),
        (true, 0) => Err("`timeout.milliseconds` must be positive when `timeout.present` is true"),
        (true, _) => Ok(Some(Duration::from_millis(milliseconds))),
    }
}

async fn stopped(cancelled: oneshot::Receiver<()>, timeout: Option<Duration>) -> Stopped {
    let too_late = async {
        match timeout {
            Some(timeout) => {
                tokio::time::sleep(timeout).await;
                Stopped::TimedOut(timeout)
            }
            None => pending().await,
        }
    };
    tokio::select! {
        cancelled = cancelled => cancelled.map_or(Stopped::Quit, |()| Stopped::Cancelled),
        stopped = too_late => stopped,
    }
}

/// Everything about the pipes of a command.
async fn printed(
    stdout: impl Future<Output = io::Result<String>>,
    stderr: impl Future<Output = io::Result<String>>,
    fed: impl Future<Output = io::Result<()>>,
) -> Result<(String, String), ToolError> {
    let (stdout, stderr, fed) = tokio::join!(stdout, stderr, fed);
    let stdout = stdout.map_err(process_io("reading stdout"))?;
    let stderr = stderr.map_err(process_io("reading stderr"))?;
    fed.map_err(process_io("writing stdin"))?;
    Ok((stdout, stderr))
}

/// Closes the pipe afterwards.
async fn feed(pipe: Option<ChildStdin>, text: Option<String>) -> io::Result<()> {
    if let (Some(mut pipe), Some(text)) = (pipe, text) {
        pipe.write_all(text.as_bytes()).await?;
    }
    Ok(())
}

fn process_io(doing: &'static str) -> impl Fn(io::Error) -> ToolError {
    move |error| ToolError::ProcessIo {
        doing,
        message: error.to_string(),
    }
}

fn termination(status: ExitStatus) -> Value {
    match status.code() {
        Some(code) => json!({ "kind": "code", "code": code }),
        None => json!({ "kind": "signal", "signal": status.signal() }),
    }
}

/// The process group of a command, by the ID of its first process, which must not be reaped
/// yet: otherwise the ID could name another group.
struct Group(Option<u32>);

impl Group {
    /// macOS misses a child that is being forked at that moment, so repeat it until nobody is
    /// alive. Linux doesn't finish a fork while a kill is pending, and counts the dead too.
    async fn kill(&mut self) {
        while self.kill_once() && cfg!(target_os = "macos") {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        self.0 = None;
    }

    /// Whether there was somebody to kill.
    fn kill_once(&self) -> bool {
        let Some(group) = self.0 else {
            return false;
        };
        // SAFETY: it only takes numbers.
        unsafe { libc::killpg(group as libc::pid_t, libc::SIGKILL) == 0 }
    }
}

/// When the program fails and stops waiting for its commands.
impl Drop for Group {
    fn drop(&mut self) {
        self.kill_once();
    }
}
