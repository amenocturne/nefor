//! `process.exec` and `shell.script`: a command with all the processes it starts.

use std::future::{pending, Future};
use std::io::{self, ErrorKind};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use rustix::process::{kill_process_group, Pid, Signal};
use serde_json::{json, Map, Value};
use tokio::process::Child;
use tokio::sync::{oneshot, watch};

use crate::error::{object, ToolError};
use crate::output::follow;
use crate::Call;

pub(crate) struct Command {
    program: String,
    arguments: Vec<String>,
    cwd: String,
    timeout: Option<Duration>,
}

/// Why a command was killed.
enum Stopped {
    Cancelled,
    TimedOut(Duration),
    /// The program quits.
    Quit,
}

enum Ended {
    ByItself(ExitStatus),
    Stopped(Stopped),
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
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let (running, ended) = watch::channel(());
        let (end, stdout, stderr) = tokio::join!(
            end_of(child, stopped(cancelled, self.timeout), running),
            follow(stdout, "stdout", call, most_output, ended.clone()),
            follow(stderr, "stderr", call, most_output, ended),
        );
        let stdout = stdout.map_err(process_io("reading stdout"))?;
        let stderr = stderr.map_err(process_io("reading stderr"))?;
        let termination = match end? {
            Ended::ByItself(status) => termination(status),
            Ended::Stopped(Stopped::Quit) => return Ok(None),
            Ended::Stopped(Stopped::Cancelled) => {
                return Err(ToolError::ProcessCancelled { stdout, stderr })
            }
            Ended::Stopped(Stopped::TimedOut(timeout)) => {
                json!({"kind": "timeout", "milliseconds": timeout.as_millis()})
            }
        };
        Ok(Some(json!({
            "stdout": stdout, "stderr": stderr, "termination": termination,
        })))
    }

    fn spawn(&self) -> Result<Child, ToolError> {
        let mut command = tokio::process::Command::new(&self.program);
        command
            .args(&self.arguments)
            .current_dir(&self.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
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

/// Waits for the end of the command. If it is `stopped` before, its process group is killed.
/// What it started and left running is on its own when it ends by itself, and always if it has
/// left the group. Dropping `_running` says that the command has ended.
async fn end_of(
    mut child: Child,
    stopped: impl Future<Output = Stopped>,
    _running: watch::Sender<()>,
) -> Result<Ended, ToolError> {
    let mut group = Group(child.id().and_then(|id| Pid::from_raw(id as i32)));
    let stopped = tokio::select! {
        status = child.wait() => {
            // It has been reaped, so its ID can name another group now.
            group.0 = None;
            return status
                .map(Ended::ByItself)
                .map_err(process_io("waiting for process"));
        }
        stopped = stopped => stopped,
    };
    group.kill().await;
    child
        .wait()
        .await
        .map_err(process_io("reaping process after termination"))?;
    Ok(Ended::Stopped(stopped))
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
struct Group(Option<Pid>);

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
        kill_process_group(group, Signal::KILL).is_ok()
    }
}

/// When the program fails and stops waiting for its commands.
impl Drop for Group {
    fn drop(&mut self) {
        self.kill_once();
    }
}
