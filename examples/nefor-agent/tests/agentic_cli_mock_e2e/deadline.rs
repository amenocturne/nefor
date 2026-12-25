use std::io;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};
use std::{env, fs, thread};

pub(super) const LIMIT: Duration = Duration::from_secs(180);
const WAIT_FILE: &str = "NEFOR_HEADLESS_TEST_WAIT";

pub(super) fn waiting_for(what: impl AsRef<str>) {
    if let Some(file) = env::var_os(WAIT_FILE) {
        fs::write(file, what.as_ref()).unwrap();
    }
}

// A blocked read or a pipe held open after wrapper exit cannot poll a timer.
// Run just this test in a private session: the engine, plugins and actions
// make their own process groups and can outlive their parents.
pub(super) fn supervise() -> bool {
    if env::var_os(WAIT_FILE).is_some() {
        waiting_for("fixture setup");
        return false;
    }
    let prepared = super::nefor::prepared_environment();
    let started = Instant::now();
    let current = thread::current();
    let name = current.name().expect("libtest test name");
    let dir = tempfile::tempdir().unwrap();
    let wait = dir.path().join("wait");
    let log = dir.path().join("output");
    let file = fs::File::create(&log).unwrap();
    let mut cmd = Command::new(env::current_exe().unwrap());
    cmd.args(["--exact", name, "--include-ignored", "--nocapture"])
        .env(WAIT_FILE, &wait)
        .envs(prepared)
        .stdout(file.try_clone().unwrap())
        .stderr(file);
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut child = cmd.spawn().expect("start isolated headless test");
    let failure = loop {
        if let Some(status) = child.try_wait().unwrap() {
            if status.success() && wait.exists() {
                eprintln!("{name} finished in {:?}", started.elapsed());
                return true;
            }
            break format!("isolated test exited with {status}");
        }
        if started.elapsed() >= LIMIT {
            break format!("exceeded {LIMIT:?}");
        }
        thread::sleep(Duration::from_millis(20));
    };
    let sid = child.id() as libc::pid_t;
    let _ = child.kill();
    for _ in 0..3 {
        let mut found = false;
        for process in super::nefor::processes() {
            let pid = process.pid as libc::pid_t;
            // SAFETY: only signal live members of this test's session, even after reparenting.
            unsafe {
                if pid > 0 && libc::getsid(pid) == sid {
                    found = true;
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        }
        if !found {
            break;
        }
    }
    let _ = child.wait();
    let what = fs::read_to_string(wait).unwrap_or_else(|_| "isolated test startup".into());
    panic!(
        "{name}: {failure}; waiting for {what}\n{}",
        String::from_utf8_lossy(&fs::read(log).unwrap())
    );
}
