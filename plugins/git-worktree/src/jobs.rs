//! Git commands run as jobs the plugin can stop when it quits.
//!
//! Each command leads its own process group. Its group stays listed until the
//! leader has exited and is about to be reaped, so [`quit`] can kill every
//! live group, including a hook's descendants, without signalling a reused
//! PID. After [`quit`], new commands are refused. Effects already made stay.

use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::process::{Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

struct Jobs {
    quitting: bool,
    live: Vec<u32>,
}

static JOBS: Mutex<Jobs> = Mutex::new(Jobs {
    quitting: false,
    live: Vec::new(),
});

fn jobs() -> MutexGuard<'static, Jobs> {
    JOBS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) enum JobError {
    Quitting,
    Io(io::Error),
}

impl From<io::Error> for JobError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Run `command` to completion in its own process group, collecting its output.
pub(crate) fn run(command: &mut Command) -> Result<Output, JobError> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = {
        let mut jobs = jobs();
        if jobs.quitting {
            return Err(JobError::Quitting);
        }
        let child = command.spawn()?;
        jobs.live.push(child.id());
        child
    };
    let group = child.id();
    let (Some(mut stdout_pipe), Some(mut stderr)) = (child.stdout.take(), child.stderr.take())
    else {
        unreachable!("spawned git has piped stdout and stderr");
    };
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr.read_to_end(&mut bytes).map(|_| bytes)
    });
    let mut stdout = Vec::new();
    let read = stdout_pipe.read_to_end(&mut stdout);
    let stderr = reader
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    let exited = wait_without_reaping(group);
    jobs().live.retain(|&live| live != group);
    let status = child.wait()?;
    read?;
    exited?;
    Ok(Output {
        status,
        stdout,
        stderr: stderr?,
    })
}

/// Kill every live Git job's process group and refuse new ones.
pub fn quit() {
    let mut jobs = jobs();
    jobs.quitting = true;
    for &group in &jobs.live {
        // On macOS a kill misses a child that a member is forking at that
        // moment, so repeat it until it finds nobody alive. Linux doesn't
        // finish a fork while a kill is pending, and counts zombies as found.
        while kill_group(group) && cfg!(target_os = "macos") {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// Whether the kill found a process.
fn kill_group(group: u32) -> bool {
    // SAFETY: the group's leader is unreaped while listed, so the ID still
    // names that group.
    #[allow(unsafe_code)]
    unsafe {
        libc::killpg(group as libc::pid_t, libc::SIGKILL) == 0
    }
}

fn wait_without_reaping(pid: u32) -> io::Result<()> {
    loop {
        // SAFETY: siginfo_t is plain data and waitid only writes into it.
        #[allow(unsafe_code)]
        let result = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        if result == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}
