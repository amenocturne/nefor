//! Starts nefor the way a script does, with a model that answers from a Lua file, and gives
//! back what can be seen from outside: what it prints, how it ends, and what it saved.
//!
//! ```ignore
//! let nefor = Nefor::new(REMEMBERS);
//! let first = nefor.ask("hello");
//! assert_eq!(first.answer(), "hello");
//! assert_eq!(nefor.resume(&first.session(), "again").answer(), "hello / again");
//! ```
//!
//! The programs are the real ones. Only the model differs, and where `da` is taken from.

use super::{deadline, example_wrapper, mag_checkout};
use serde_json::Value;
use std::{
    cell::Cell,
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::{fs::symlink, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, RecvTimeoutError},
        Arc, Mutex, OnceLock,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// Answers with everything the person has said, " / " between the messages.
pub(super) const REMEMBERS: &str = include_str!("models/remembers.lua");
/// Makes the tool calls that a prompt lists, and answers with the list of their results.
pub(super) const OBEYS: &str = include_str!("models/obeys.lua");

const PREPARED: &str = "NEFOR_HEADLESS_TESTS";
const MAG: &str = "NEFOR_TEST_MAG_DIR";

pub(super) fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_owned()
}

fn target() -> PathBuf {
    root().join(env::var_os("CARGO_TARGET_DIR").unwrap_or("target".into()))
}

fn copy(from: &Path, to: &Path) {
    let copied = Command::new("/bin/cp")
        .arg("-R")
        .args([from, to])
        .status()
        .unwrap();
    assert!(copied.success(), "copy {}", from.display());
}

/// What all tests of a run share, in a folder that the next run removes: the example, and the
/// lead's graph, which takes longer to compile than everything else a test waits for.
fn prepared() -> &'static Path {
    static FOLDER: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    FOLDER
        .get_or_init(|| env::var_os(PREPARED).map_or_else(prepare, |folder| Ok(folder.into())))
        .as_ref()
        .unwrap()
}

fn prepare() -> Result<PathBuf, String> {
    let tmp = root().join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    for entry in fs::read_dir(&tmp).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap_or_default();
        let run = name.strip_prefix("headless-").map(str::parse);
        if run.is_some_and(|pid| pid.is_ok_and(|pid| !alive(pid))) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    let folder = tmp.join(format!("headless-{}", std::process::id()));
    fs::create_dir_all(folder.join("da/bin")).unwrap();
    let da = env::var_os("NEFOR_TEST_REAL_DA")
        .expect("set NEFOR_TEST_REAL_DA to the da 0.3.0 executable");
    symlink(da, folder.join("da/bin/da")).unwrap();
    copy(
        &root().join("examples/nefor-agent"),
        &folder.join("example"),
    );
    example_wrapper::install(&folder.join("example"));
    let first = Nefor::at(folder.join("first"), &folder, REMEMBERS);
    let running = first.start(&["--one-shot", "hello"]);
    let (ended, end) = mpsc::channel::<()>();
    let pid = running.child.id();
    thread::spawn(move || {
        if end.recv_timeout(deadline::LIMIT) == Err(RecvTimeoutError::Timeout) {
            // The programs too: until they end, somebody can still write what is read here.
            for pid in programs_below(pid)
                .into_iter()
                .map(|(pid, _)| pid)
                .chain([pid])
            {
                // SAFETY: kill takes any numbers; one that has ended meanwhile is no problem.
                unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
            }
        }
    });
    let seen = running.ends();
    drop(ended);
    if !seen.status.success() {
        return Err(format!("the example doesn't work at all: {seen:?}"));
    }
    fs::rename(first.graphs(), folder.join("graphs")).unwrap();
    Ok(folder)
}

/// Asking Cargo where MAG is takes a while, so it is asked once.
fn mag() -> PathBuf {
    env::var_os(MAG).map_or_else(|| mag_checkout::root().to_owned(), PathBuf::from)
}

/// What the process that starts a test (deadline.rs) hands to it.
pub(super) fn prepared_environment() -> [(&'static str, PathBuf); 2] {
    [(PREPARED, prepared().to_owned()), (MAG, mag())]
}

/// A folder with nothing in it but what nefor and the test put there. nefor is started in it as
/// often as the test likes, and keeps its sessions there. It stays when the test fails.
pub(super) struct Nefor {
    folder: PathBuf,
    config: PathBuf,
    hooks: Cell<usize>,
}

impl Nefor {
    /// `model` says what the model answers (lua/libs/mock-provider).
    pub(super) fn new(model: &str) -> Self {
        static MADE: AtomicUsize = AtomicUsize::new(0);
        let n = MADE.fetch_add(1, Ordering::Relaxed);
        let prepared = prepared();
        let folder = prepared.join(format!("{}-{n}", std::process::id()));
        let nefor = Self::at(folder, prepared, model);
        fs::create_dir_all(nefor.graphs().parent().unwrap()).unwrap();
        copy(&prepared.join("graphs"), &nefor.graphs());
        nefor
    }

    fn at(folder: PathBuf, prepared: &Path, model: &str) -> Self {
        let nefor = Self {
            folder,
            config: prepared.join("example"),
            hooks: Cell::new(0),
        };
        fs::create_dir_all(nefor.path("home")).unwrap();
        nefor.model(model);
        nefor.write(
            "hook-0.lua",
            &format!(
                "return function(phase, value)\n\
                 if phase == 'package-checkouts' then value.da = {:?} end\n\
                 return value\nend",
                prepared.join("da")
            ),
        );
        nefor
    }

    fn graphs(&self) -> PathBuf {
        self.path("data/nefor/mag/cache")
    }

    /// Where nefor is started.
    pub(super) fn folder(&self) -> &Path {
        &self.folder
    }

    pub(super) fn path(&self, name: impl AsRef<Path>) -> PathBuf {
        self.folder.join(name)
    }

    pub(super) fn read(&self, name: impl AsRef<Path>) -> String {
        let path = self.path(name);
        fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
    }

    pub(super) fn write(&self, name: impl AsRef<Path>, text: &str) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// Another model, from the next start on.
    pub(super) fn model(&self, model: &str) {
        self.write("model.lua", model);
    }

    /// Lua that runs in the config at each phase of tests/fixtures/example-wrapper.lua, after
    /// what was given before: `return function(phase, value) … return value end`.
    pub(super) fn hook(&self, lua: &str) {
        let before = self.hooks.get();
        self.hooks.set(before + 1);
        let own = self.path(format!("hook-{before}-own.lua"));
        fs::write(&own, lua).unwrap();
        self.write(
            format!("hook-{}.lua", before + 1),
            &format!(
                "local before, own = dofile({:?}), dofile({own:?})\n\
                 return function(phase, value) return own(phase, before(phase, value)) end",
                self.path(format!("hook-{before}.lua"))
            ),
        );
    }

    /// A file of the config, to change it for this test only.
    pub(super) fn config(&mut self, name: &str) -> PathBuf {
        let own = self.path("example");
        if self.config != own {
            copy(&self.config, &own);
            self.config = own;
        }
        self.config.join(name)
    }

    /// Change which tools the agents have.
    pub(super) fn toolsets(&mut self, change: impl FnOnce(&mut Value)) {
        let path = self.config("mag/lib/nefor/toolsets.json");
        let mut sets = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        change(&mut sets);
        fs::write(path, sets.to_string()).unwrap();
    }

    /// Give the lead one more tool.
    pub(super) fn lead_may(&mut self, tool: &str) {
        self.toolsets(|sets| {
            let tools = sets["lead"]["tools"].as_array_mut().unwrap();
            tools.push(tool.into());
        });
    }

    /// `nefor exec` with these arguments, until it ends.
    pub(super) fn exec(&self, args: &[&str]) -> Seen {
        self.start(args).ends()
    }

    /// One question in a new session.
    pub(super) fn ask(&self, prompt: &str) -> Seen {
        self.exec(&["--one-shot", "--json", prompt])
    }

    /// One more question in a saved session, to a new nefor.
    pub(super) fn resume(&self, session: &str, prompt: &str) -> Seen {
        self.exec(&["--one-shot", "--json", "resume", session, prompt])
    }

    /// `nefor exec` with these arguments, which goes on beside the test.
    pub(super) fn start(&self, args: &[&str]) -> Running {
        deadline::waiting_for(format!("the start of nefor exec {args:?}"));
        let mut child = Command::new(target().join("debug/nefor"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            // Who starts a program in another folder often forgets to say so here.
            .env("PWD", "/")
            .env("HOME", self.path("home"))
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("XDG_DATA_HOME", self.path("data"))
            .env("XDG_CACHE_HOME", self.path("cache"))
            .env("NEFOR_DEV_DIR", root())
            .env("CARGO_TARGET_DIR", target())
            .env("GIT_ALLOW_PROTOCOL", "file")
            // The checkout around all this is not the project of the test.
            .env("GIT_CEILING_DIRECTORIES", self.folder.parent().unwrap())
            .env("OPENAI_PROVIDER_API_KEY", "offline-sentinel")
            .env(MAG, mag())
            .env("NEFOR_MOCK_PROVIDER_SCRIPT", self.path("model.lua"))
            .env(
                "NEFOR_TEST_EXAMPLE_FIXTURE",
                self.path(format!("hook-{}.lua", self.hooks.get())),
            )
            .arg("--config")
            .arg(&self.config)
            .arg("exec")
            .args(args)
            .current_dir(&self.folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        let errors = Arc::new(Mutex::new(String::new()));
        let kept = Arc::clone(&errors);
        Running {
            input: child.stdin.take(),
            output: BufReader::new(child.stdout.take().unwrap()),
            heard: String::new(),
            errors,
            all_errors: thread::spawn(move || {
                let mut line = String::new();
                while stderr.read_line(&mut line).unwrap() > 0 {
                    kept.lock().unwrap().push_str(&line);
                    line.clear();
                }
            }),
            child,
        }
    }

    /// The file of a session, in the test's folder.
    pub(super) fn journal(&self, session: &str) -> PathBuf {
        self.path(format!("data/nefor/sessions/{session}.jsonl"))
    }

    /// The messages in it.
    pub(super) fn saved(&self, session: &str) -> Vec<Value> {
        messages(&self.read(self.journal(session)))
    }

    /// The one session, when nobody was left to say its id.
    pub(super) fn only_session(&self) -> String {
        let mut sessions: Vec<_> = fs::read_dir(self.path("data/nefor/sessions"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter_map(|name| name.strip_suffix(".jsonl").map(str::to_owned))
            .collect();
        assert_eq!(sessions.len(), 1, "{sessions:?}");
        sessions.remove(0)
    }

    /// Wait until a program has written this line to a file, and read it.
    pub(super) fn wait_for_line(&self, name: &str) -> String {
        deadline::waiting_for(format!("a line in {name}"));
        loop {
            match fs::read_to_string(self.path(name)) {
                Ok(text) if text.ends_with('\n') => return text.trim_end().to_owned(),
                _ => thread::sleep(Duration::from_millis(10)),
            }
        }
    }
}

impl Drop for Nefor {
    fn drop(&mut self) {
        if thread::panicking() {
            eprintln!("what it did is in {}", self.folder.display());
        } else {
            let _ = fs::remove_dir_all(&self.folder);
        }
    }
}

/// The messages in the text of a session's file.
pub(super) fn messages(text: &str) -> Vec<Value> {
    text.lines()
        .filter_map(|line| {
            let row: Value = serde_json::from_str(line).unwrap();
            // The first line only names the session.
            let mut message: Value = serde_json::from_str(row["payload"].as_str()?).unwrap();
            Some(message["body"].take())
        })
        .collect()
}

/// A nefor that has ended, and all it printed.
#[derive(Debug)]
pub(super) struct Seen {
    pub(super) status: ExitStatus,
    pub(super) stdout: String,
    pub(super) stderr: String,
}

impl Seen {
    pub(super) fn code(&self) -> Option<i32> {
        self.status.code()
    }

    /// What `--json` printed: one event in each line. What is meant for a screen has a kind and
    /// no type, and is printed only when somebody asks for it.
    pub(super) fn events(&self) -> Vec<Value> {
        let events = self.stdout.lines().map(|line| {
            let event: Value = serde_json::from_str(line).unwrap();
            assert!(event["type"].is_string(), "{event}");
            event
        });
        events.collect()
    }

    /// The one turn that ended.
    pub(super) fn turn(&self) -> Value {
        let mut turns = self.events();
        turns.retain(|event| event["type"] == "turn_finished");
        assert_eq!(turns.len(), 1, "{self:?}");
        turns.remove(0)
    }

    pub(super) fn session(&self) -> String {
        self.turn()["session_id"].as_str().unwrap().to_owned()
    }

    /// The answer, when all went well.
    pub(super) fn answer(&self) -> String {
        assert_eq!(self.code(), Some(0), "{self:?}");
        let turn = self.turn();
        assert_eq!(turn["status"], "success", "{self:?}");
        turn["answer"].as_str().unwrap().trim_end().to_owned()
    }
}

/// A nefor that runs beside the test.
pub(super) struct Running {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    heard: String,
    errors: Arc<Mutex<String>>,
    all_errors: JoinHandle<()>,
}

impl Running {
    /// Write a line to its stdin.
    pub(super) fn tell(&mut self, line: impl std::fmt::Display) {
        writeln!(self.input.as_mut().unwrap(), "{line}").unwrap();
    }

    /// Its stdin ends.
    pub(super) fn hang_up(&mut self) {
        self.input = None;
    }

    /// The next event with this text in it.
    pub(super) fn hear(&mut self, text: &str) -> Value {
        hear(&mut self.output, &mut self.heard, text)
    }

    pub(super) fn next_turn(&mut self) -> Value {
        self.hear("turn_finished")
    }

    /// Wait until its stderr has this text.
    pub(super) fn complains(&self, text: &str) {
        deadline::waiting_for(format!("{text:?} on stderr"));
        while !self.errors.lock().unwrap().contains(text) {
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub(super) fn signal(&self, signal: i32) {
        kill(self.child.id(), signal);
    }

    /// Every program below it, as it is now: the pid and the command.
    pub(super) fn programs(&self) -> Vec<(u32, String)> {
        programs_below(self.child.id())
    }

    /// The pid of a program it has started, or will.
    pub(super) fn program(&self, name: &str) -> u32 {
        deadline::waiting_for(format!("the program {name}"));
        let is_it = |command: &str| {
            let path = command.split_whitespace().next().unwrap_or_default();
            Path::new(path).file_name().is_some_and(|file| file == name)
        };
        loop {
            match self.programs().iter().find(|(_, command)| is_it(command)) {
                Some((pid, _)) => return *pid,
                None => thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    /// Wait until it has ended by itself.
    pub(super) fn ends(mut self) -> Seen {
        self.hang_up();
        deadline::waiting_for("the end of what nefor prints");
        self.output.read_to_string(&mut self.heard).unwrap();
        self.all_errors.join().unwrap();
        deadline::waiting_for("the end of nefor");
        Seen {
            status: self.child.wait().unwrap(),
            stdout: self.heard,
            stderr: self.errors.lock().unwrap().clone(),
        }
    }
}

/// The next line with this text in it, of a stream of events. `heard` gets all lines.
pub(super) fn hear(stream: &mut impl BufRead, heard: &mut String, text: &str) -> Value {
    deadline::waiting_for(format!("an event with {text:?}"));
    loop {
        let start = heard.len();
        assert_ne!(stream.read_line(heard).unwrap(), 0, "no {text}: {heard}");
        if heard[start..].contains(text) {
            return serde_json::from_str(&heard[start..]).unwrap();
        }
    }
}

pub(super) struct Process {
    pub(super) pid: u32,
    parent: u32,
    command: String,
}

pub(super) fn processes() -> Vec<Process> {
    let ps = Command::new("/bin/ps")
        .args(["-axo", "pid=,ppid=,command="])
        .output()
        .unwrap();
    String::from_utf8_lossy(&ps.stdout)
        .lines()
        .filter_map(|line| {
            let (pid, rest) = line.trim_start().split_once(' ')?;
            let (parent, command) = rest.trim_start().split_once(' ')?;
            Some(Process {
                pid: pid.parse().ok()?,
                parent: parent.parse().ok()?,
                command: command.trim_start().to_owned(),
            })
        })
        .collect()
}

fn programs_below(pid: u32) -> Vec<(u32, String)> {
    let all = processes();
    let mut below = vec![(pid, String::new())];
    let mut at = 0;
    while let Some(&(parent, _)) = below.get(at) {
        below.extend(
            all.iter()
                .filter(|process| process.parent == parent)
                .map(|process| (process.pid, process.command.clone())),
        );
        at += 1;
    }
    below.split_off(1)
}

pub(super) fn kill(pid: u32, signal: i32) {
    // SAFETY: kill takes any numbers; the caller knows whose pid it is.
    assert_eq!(unsafe { libc::kill(pid as libc::pid_t, signal) }, 0);
}

fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only asks whether there is such a process.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// Wait until these programs have ended, though not for long.
pub(super) fn all_end(programs: impl IntoIterator<Item = u32>) {
    let mut left: Vec<_> = programs.into_iter().collect();
    assert!(!left.is_empty());
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(20) {
        left.retain(|&pid| alive(pid));
        if left.is_empty() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    left.iter().for_each(|&pid| kill(pid, libc::SIGKILL));
    panic!("still running without nefor: {left:?}");
}
