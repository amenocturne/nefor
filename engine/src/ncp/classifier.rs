//! Private, one-shot classification. The request never describes a process to run.
//!
//! The live executor supplies its next runtime request ID, a policy preset and
//! exact stdin (a JSON array of octets). A cancel uses a fresh runtime request
//! ID and names the outstanding classification ID; only the classification
//! receives an outcome. These frames are neither journaled nor replayed. On
//! generation cutoff the broker stops replying and still accounts for its child.

use std::{
    fs::{self, File, Metadata},
    future::{pending, Future},
    io::{self, Read},
    num::NonZeroU64,
    os::unix::{fs::MetadataExt, process::ExitStatusExt},
    path::{Path, PathBuf},
    pin::Pin,
    process::{ExitStatus, Stdio},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStderr, Command},
    sync::oneshot,
    time::{sleep_until, timeout, Instant},
};

pub(super) const CLASSIFY: &str = "engine.executor.classify";
pub(super) const CANCEL: &str = "engine.executor.classify_cancel";
pub(super) const OUTCOME: &str = "engine.executor.classify_outcome";
const MAX_INPUT: usize = 1024 * 1024;
const MAX_DIAGNOSTIC: usize = 4096;
const REAP_BUDGET: Duration = Duration::from_secs(2);

/// The `bin/da` member of the SHA-256-pinned v0.3.0 Apple Silicon release archive.
/// No override digest or alternative executable is accepted by the private broker.
const DA_030_DARWIN_ARM64: &str =
    "f0777c2f59180dc2bfad1c3c7a70dd1b21c7b4ec8870067437349903e092d6f3";

/// Proof for an explicitly selected package artifact. Composition must keep the
/// canonical package path immutable for this generation; it is not a PATH lookup.
#[derive(Debug)]
pub struct VerifiedDa {
    path: PathBuf,
    identity: Identity,
}

impl VerifiedDa {
    pub fn from_package(path: &Path) -> io::Result<Self> {
        if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            return Err(io::Error::other("no attested da release for this platform"));
        }
        if !path.is_absolute() || path != path.canonicalize()? {
            return Err(io::Error::other(
                "da requires a canonical absolute package path",
            ));
        }
        let mut file = File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.mode() & 0o111 == 0 || metadata.len() != 87_679_872 {
            return Err(io::Error::other("not the attested da executable"));
        }
        let identity = Identity::of(&metadata);
        let mut digest = Sha256::new();
        io::copy(&mut (&mut file).take(metadata.len() + 1), &mut digest)?;
        if format!("{:x}", digest.finalize()) != DA_030_DARWIN_ARM64 {
            return Err(io::Error::other(
                "da executable digest does not match the approved release",
            ));
        }
        let da = Self {
            path: path.into(),
            identity,
        };
        da.check_identity()?;
        Ok(da)
    }

    fn check_identity(&self) -> io::Result<()> {
        if self.path != self.path.canonicalize()?
            || self.identity != Identity::of(&fs::symlink_metadata(&self.path)?)
        {
            return Err(io::Error::other("verified da package changed"));
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Identity {
    device: u64,
    inode: u64,
    size: u64,
    changed: (i64, i64),
}

impl Identity {
    fn of(meta: &Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.len(),
            changed: (meta.ctime(), meta.ctime_nsec()),
        }
    }
}

#[derive(Deserialize)]
pub(super) enum Policy {
    ReadOnly,
    Default,
}

impl Policy {
    fn args(&self) -> &'static [&'static str] {
        match self {
            Self::ReadOnly => &[
                "--read-only",
                "--macos-only",
                "--help-bypass",
                "--git",
                "read",
            ],
            Self::Default => &[
                "--read-only",
                "--macos-only",
                "--help-bypass",
                "--git",
                "read,add,commit,restore-staged,tag,fetch,pull,push",
                "--cargo",
                "local",
                "--ml",
            ],
        }
    }
}

pub(super) struct Request {
    pub request_id: NonZeroU64,
    pub policy: Policy,
    pub stdin: Vec<u8>,
}

impl Request {
    pub(super) fn decode(id: NonZeroU64, body: &serde_json::Value) -> Result<Self, Outcome> {
        let invalid = || Outcome::unavailable("invalid classifier request");
        if body.as_object().is_none_or(|body| body.len() != 4) {
            return Err(invalid());
        }
        let policy =
            Policy::deserialize(body.get("policy").ok_or_else(invalid)?).map_err(|_| invalid())?;
        let stdin = body.get("stdin").ok_or_else(invalid)?;
        if stdin
            .as_array()
            .is_none_or(|a| a.is_empty() || a.len() > MAX_INPUT)
        {
            return Err(Outcome::unavailable("invalid classifier stdin length"));
        }
        let stdin = Vec::<u8>::deserialize(stdin).map_err(|_| invalid())?;
        Ok(Self {
            request_id: id,
            policy,
            stdin,
        })
    }
}

pub(super) fn cancellation(body: &serde_json::Value) -> Option<NonZeroU64> {
    if body.as_object()?.len() != 3 {
        return None;
    }
    NonZeroU64::new(body.get("classification_id")?.as_u64()?)
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum Outcome {
    Safe,
    Unsure,
    Denied,
    Unavailable { detail: String },
}

impl Outcome {
    pub fn unavailable(detail: impl Into<String>) -> Self {
        Self::Unavailable {
            detail: detail.into(),
        }
    }

    fn observe(status: ExitStatus, stderr: Vec<u8>) -> Self {
        match status.code() {
            Some(0) => Self::Safe,
            Some(1) => Self::Unsure,
            Some(2) => Self::Denied,
            other => {
                let mut detail = other.map_or_else(
                    || {
                        format!(
                            "the classifier was terminated by signal {}",
                            status.signal().unwrap_or_default()
                        )
                    },
                    |code| format!("the classifier exited with the unknown status {code}"),
                );
                if !stderr.is_empty() {
                    detail.push_str(": ");
                    detail.push_str(&String::from_utf8_lossy(&stderr));
                }
                Self::unavailable(detail)
            }
        }
    }
}

pub(super) struct Service {
    artifact: VerifiedDa,
    budget: Duration,
    flight: Option<Flight>,
    unconfirmed: Option<Child>,
    closed: bool,
}

type Wait = Pin<Box<dyn Future<Output = (Outcome, Option<Child>)> + Send>>;

struct Flight {
    id: NonZeroU64,
    #[cfg(test)]
    pid: u32,
    cancel: Option<oneshot::Sender<()>>,
    wait: Wait,
}

impl Service {
    pub(super) fn new(artifact: VerifiedDa, budget: Duration) -> Self {
        Self {
            artifact,
            budget,
            flight: None,
            unconfirmed: None,
            closed: false,
        }
    }

    pub(super) fn admit(&mut self, request: Request) -> Result<(), Outcome> {
        if self.closed || self.unconfirmed.is_some() {
            return Err(Outcome::unavailable("classifier is closed"));
        }
        if self.flight.is_some() {
            return Err(Outcome::unavailable(
                "classifier already has a pending request",
            ));
        }
        if request.stdin.is_empty() || request.stdin.len() > MAX_INPUT {
            return Err(Outcome::unavailable("invalid classifier stdin length"));
        }
        let deadline = Instant::now() + self.budget;
        self.artifact
            .check_identity()
            .map_err(|e| Outcome::unavailable(e.to_string()))?;
        if Instant::now() >= deadline {
            return Err(Outcome::unavailable("classifier deadline expired"));
        }
        // Both children inherit the broker's launch cwd and environment. In
        // particular the action's cwd is not part of this private exchange.
        let child = Command::new(&self.artifact.path)
            .args(request.policy.args())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| Outcome::unavailable(format!("starting classifier: {e}")))?;
        let (cancel, canceled) = oneshot::channel();
        self.flight = Some(Flight {
            id: request.request_id,
            #[cfg(test)]
            pid: child.id().expect("new child has a pid"),
            cancel: Some(cancel),
            wait: Box::pin(run_child(child, request.stdin, deadline, canceled)),
        });
        Ok(())
    }

    pub(super) fn cancel(&mut self, id: NonZeroU64) {
        if let Some(cancel) = self
            .flight
            .as_mut()
            .filter(|flight| flight.id == id)
            .and_then(|flight| flight.cancel.take())
        {
            let _ = cancel.send(());
        }
    }

    #[cfg(test)]
    pub(super) fn child_pid(&self) -> Option<u32> {
        self.flight.as_ref().map(|flight| flight.pid)
    }

    pub(super) fn close(&mut self) {
        self.closed = true;
        if let Some(id) = self.flight.as_ref().map(|flight| flight.id) {
            self.cancel(id);
        }
    }

    /// Cancellation-safe to poll inside the broker select: the child and I/O
    /// future stay in the slot even when other broker work wins that turn.
    pub(super) async fn next(&mut self) -> (NonZeroU64, Outcome) {
        let Some(flight) = &mut self.flight else {
            return pending().await;
        };
        let (outcome, unconfirmed) = (&mut flight.wait).await;
        let id = flight.id;
        self.flight = None;
        self.unconfirmed = unconfirmed;
        (id, outcome)
    }

    pub(super) async fn finish(&mut self) -> bool {
        self.close();
        if let Some(child) = &mut self.unconfirmed {
            return kill_and_wait(child).await;
        }
        if self.flight.is_some() {
            self.next().await;
        }
        self.unconfirmed.is_none()
    }
}

async fn run_child(
    mut child: Child,
    input: Vec<u8>,
    deadline: Instant,
    mut canceled: oneshot::Receiver<()>,
) -> (Outcome, Option<Child>) {
    let stdin = child.stdin.take();
    let stderr = child.stderr.take();
    let completed = async {
        let input = async {
            let mut pipe = stdin.ok_or_else(|| io::Error::other("missing classifier stdin"))?;
            pipe.write_all(&input).await
        };
        let (input, stderr, status) = tokio::join!(input, read_diagnostic(stderr), child.wait());
        // The reference CLI uses the actual wait even if da closed its read end early.
        // Other input errors cannot be passed off as a classification.
        let status = status?;
        if let Err(e) = input {
            if e.kind() != io::ErrorKind::BrokenPipe {
                return Ok(Outcome::unavailable(format!(
                    "writing classifier stdin: {e}"
                )));
            }
        }
        Ok::<_, io::Error>(match stderr {
            Ok(stderr) => Outcome::observe(status, stderr),
            Err(e) => Outcome::unavailable(format!("reading classifier stderr: {e}")),
        })
    };
    let failure = tokio::select! {
        biased;
        _ = &mut canceled => "classifier canceled".into(),
        _ = sleep_until(deadline) => "classifier deadline expired".into(),
        result = completed => match result {
            Ok(outcome) if Instant::now() < deadline => return (outcome, None),
            Ok(_) => return (Outcome::unavailable("classifier deadline expired"), None),
            Err(e) => format!("waiting for classifier: {e}"),
        },
    };
    if kill_and_wait(&mut child).await {
        (Outcome::unavailable(failure), None)
    } else {
        (
            Outcome::unavailable(format!("{failure}; classifier wait unconfirmed")),
            Some(child),
        )
    }
}

async fn kill_and_wait(child: &mut Child) -> bool {
    if child.try_wait().is_ok_and(|status| status.is_some()) {
        return true;
    }
    let _ = child.start_kill();
    timeout(REAP_BUDGET, child.wait())
        .await
        .is_ok_and(|status| status.is_ok())
}

async fn read_diagnostic(stderr: Option<ChildStderr>) -> io::Result<Vec<u8>> {
    let mut pipe = stderr.ok_or_else(|| io::Error::other("missing classifier stderr"))?;
    let mut kept = Vec::new();
    let mut buf = [0; 4096];
    loop {
        let n = pipe.read(&mut buf).await?;
        if n == 0 {
            return Ok(kept);
        }
        kept.extend_from_slice(&buf[..n.min(MAX_DIAGNOSTIC - kept.len())]);
    }
}
