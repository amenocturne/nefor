//! `nefor.process` — async subprocesses, timers, and Unix line sockets.
//!
//! Spawns a child process via `tokio::process::Command`. Stdout/stderr are
//! line-buffered into an mpsc channel. A per-process serializer preserves
//! stdout/stderr/exit order and forwards callbacks to the executor-owned Lua
//! callback queue.
//!
//! ## Serialization story
//!
//! Async tasks never enter Lua. They enqueue [`RuntimeCallback`] values on
//! an unbounded channel so the executor invokes callbacks on the same thread
//! that hosts the Lua VM.
//!
//! ## Process userdata
//!
//! `nefor.process.spawn(...)` returns a userdata with synchronous `kill()`
//! and `write_stdin(bytes)` methods. They enqueue requests; only Tokio tasks
//! touch the child and its stdin. Completion is reported through `on_exit`.
//! A child that cannot be started is returned as `nil, err`.
//!
//! ## Stdin policy
//!
//! Stdin defaults to `/dev/null`. A pipe is opened only when the caller
//! explicitly asks for one — either by passing a `stdin = "<string>"`
//! payload (pre-write + close) or `stdin_piped = true` (keep open for
//! `proc:write_stdin(bytes)`). `claude -p <prompt>` and similar children
//! that don't read stdin silently open it otherwise and print a spurious
//! "no stdin data received" warning after a few seconds.

use std::future::{poll_fn, Future};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as SyncMutex};
use std::time::Duration;

use mlua::{Function, Lua, RegistryKey, Table, UserData, UserDataMethods};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot, watch};

use super::super::callback_error::raised;

/// Work queued by native tasks for the Lua executor to invoke.
pub enum RuntimeCallback {
    Timer {
        handler: RegistryKey,
        canceled: Arc<AtomicBool>,
    },
    ProcessLine {
        handler: Arc<RegistryKey>,
        line: String,
        stream: &'static str,
    },
    ProcessExit {
        handler: Arc<RegistryKey>,
        code: i32,
    },
}

pub type RuntimeCallbackSender = mpsc::UnboundedSender<RuntimeCallback>;
pub type RuntimeCallbackReceiver = mpsc::UnboundedReceiver<RuntimeCallback>;
pub type RuntimeProcessRegistry = Arc<SyncMutex<RuntimeProcesses>>;

#[derive(Default)]
pub struct RuntimeProcesses {
    stopped: bool,
    controls: Vec<RuntimeProcessControl>,
}

struct RuntimeProcessControl {
    stop: watch::Sender<Option<ProcessStop>>,
    group: Arc<SyncMutex<Option<u32>>>,
    reaped: oneshot::Receiver<()>,
}

#[derive(Clone, Copy)]
enum ProcessStop {
    Kill,
    Quit,
}

/// Serialize EOF with spawning and with the wait that can recycle the PGID.
/// Signal every still-owned group before awaiting any leader. Lua is not part
/// of this path and cannot register another job after stdin closes.
pub(crate) async fn stop_and_reap(registry: &RuntimeProcessRegistry) {
    let controls = {
        let mut registry = lock(registry);
        registry.stopped = true;
        let controls = std::mem::take(&mut registry.controls);
        for control in &controls {
            let group = lock(&control.group);
            signal_group(*group, libc::SIGKILL);
            let _ = control.stop.send(Some(ProcessStop::Quit));
        }
        controls
    };
    for control in controls {
        let _ = control.reaped.await;
    }
}

fn lock<T>(mutex: &SyncMutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Install `nefor.process` onto `nefor_tbl`.
pub fn install_process(
    lua: &Lua,
    nefor_tbl: &Table,
    runtime_callbacks: RuntimeCallbackSender,
    runtime_processes: RuntimeProcessRegistry,
) -> mlua::Result<()> {
    let process = lua.create_table()?;
    super::unix_lines::install(lua, &process, runtime_callbacks.clone())?;

    let timer_callbacks = runtime_callbacks.clone();
    process.set(
        "after",
        lua.create_function(move |lua, (delay_ms, callback): (u32, Function)| {
            let handler = lua.create_registry_value(callback)?;
            let canceled = Arc::new(AtomicBool::new(false));
            let elapsed = RuntimeCallback::Timer {
                handler,
                canceled: Arc::clone(&canceled),
            };
            let callbacks = timer_callbacks.clone();
            let at = tokio::time::Instant::now() + Duration::from_millis(u64::from(delay_ms));
            let timer = tokio::spawn(async move {
                tokio::time::sleep_until(at).await;
                let _ = callbacks.send(elapsed);
            });
            lua.create_function(move |_, ()| {
                // A timer can already be queued when the owner cancels it.
                canceled.store(true, Ordering::Relaxed);
                timer.abort();
                Ok(())
            })
        })?,
    )?;

    // This clone is used only while registering handler functions. Detached
    // tasks retain registry keys but never use the Lua handle itself.
    let spawn_lua = lua.clone();
    let spawn_fn = lua.create_function(move |_, opts: Table| {
        let runtime_callbacks = runtime_callbacks.clone();
        let runtime_processes = Arc::clone(&runtime_processes);
        let cmd_name: String = opts.get("cmd").map_err(|e| {
            mlua::Error::runtime(format!(
                "nefor.process.spawn: missing or invalid 'cmd' field: {e}"
            ))
        })?;
        if cmd_name.is_empty() {
            return Err(mlua::Error::runtime(
                "nefor.process.spawn: 'cmd' must be a non-empty string",
            ));
        }

        let args: Vec<String> = opts
            .get::<Option<Vec<String>>>("args")
            .unwrap_or(None)
            .unwrap_or_default();
        let cwd: Option<String> = opts.get::<Option<String>>("cwd").unwrap_or(None);
        let env_tbl: Option<Table> = opts.get::<Option<Table>>("env").unwrap_or(None);
        let stdin_string: Option<String> = opts.get::<Option<String>>("stdin").unwrap_or(None);
        let stdin_piped: bool = opts
            .get::<Option<bool>>("stdin_piped")
            .unwrap_or(None)
            .unwrap_or(false);

        let on_stdout = opts.get::<Option<Function>>("on_stdout").unwrap_or(None);
        let on_stderr = opts.get::<Option<Function>>("on_stderr").unwrap_or(None);
        let on_exit = opts.get::<Option<Function>>("on_exit").unwrap_or(None);

        let stdin_cfg = if stdin_string.is_some() || stdin_piped {
            Stdio::piped()
        } else {
            Stdio::null()
        };

        let mut cmd = Command::new(&cmd_name);
        cmd.args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(stdin_cfg)
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        if let Some(env) = env_tbl {
            for pair in env.pairs::<String, String>() {
                let (k, v) = pair?;
                cmd.env(k, v);
            }
        }

        let on_stdout_key = stash_fn(&spawn_lua, on_stdout)?;
        let on_stderr_key = stash_fn(&spawn_lua, on_stderr)?;
        let on_exit_key = stash_fn(&spawn_lua, on_exit)?;

        let mut registry = lock(&runtime_processes);
        if registry.stopped {
            return Ok(Err("engine input closed".to_owned()));
        }
        registry.controls.retain(|control| !control.stop.is_closed());
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => return Ok(Err(format!("failed to spawn {cmd_name:?}: {e}"))),
        };

        // Readers enqueue output without waiting for the Lua callback.
        let (tx, mut rx) = mpsc::unbounded_channel::<DispatchMsg>();

        let stdout_reader = child.stdout.take().map(|stdout| {
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stdout).lines();
                loop {
                    match reader.next_line().await {
                        Ok(Some(line)) => {
                            if tx.send(DispatchMsg::Stdout(line)).is_err() {
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            tracing::warn!(error = %e, "process stdout read error");
                            break;
                        }
                    }
                }
            })
        });

        let stderr_reader = child.stderr.take().map(|stderr| {
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stderr).lines();
                loop {
                    match reader.next_line().await {
                        Ok(Some(line)) => {
                            if tx.send(DispatchMsg::Stderr(line)).is_err() {
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            tracing::warn!(error = %e, "process stderr read error");
                            break;
                        }
                    }
                }
            })
        });

        let (stdin_tx, stdin_writer) = match (child.stdin.take(), stdin_string) {
            (Some(mut pipe), Some(payload)) => (
                None,
                Some(tokio::spawn(async move {
                    if let Err(e) = pipe.write_all(payload.as_bytes()).await {
                        tracing::warn!(error = %e, "process stdin pre-write failed");
                    }
                    // Drop the pipe to signal EOF, even with stdin_piped = true.
                })),
            ),
            (Some(mut pipe), None) => {
                let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
                let writer = tokio::spawn(async move {
                    while let Some(bytes) = rx.recv().await {
                        if let Err(e) = pipe.write_all(&bytes).await {
                            tracing::warn!(error = %e, "process write_stdin failed");
                            break;
                        }
                    }
                });
                (Some(tx), Some(writer))
            }
            (None, _) => (None, None),
        };

        let (terminate_tx, mut terminate_rx) = watch::channel(None);
        let (reap_tx, reaped) = oneshot::channel();
        let group = Arc::new(SyncMutex::new(child.id()));
        registry.controls.push(RuntimeProcessControl {
            stop: terminate_tx.clone(),
            group: Arc::clone(&group),
            reaped,
        });
        drop(registry);
        let tx_exit = tx.clone();
        tokio::spawn(async move {
            let mut child = child;
            let group = OwnedGroup(group);
            // Keep the leader unreaped while descendants can still hold the
            // output pipes. This keeps its group ID reserved and lets kill or
            // shutdown stop the group even after the leader itself exits.
            let mut stdout_reader = stdout_reader;
            let mut stderr_reader = stderr_reader;
            loop {
                tokio::select! {
                    biased;
                    changed = terminate_rx.changed() => {
                        if changed.is_ok() {
                            let stop = *terminate_rx.borrow_and_update();
                            if let Some(ProcessStop::Quit) = stop {
                                if let Some(reader) = stdout_reader.take() { reader.abort(); }
                                if let Some(reader) = stderr_reader.take() { reader.abort(); }
                            }
                            if stop.is_some() {
                                terminate_process_tree(&mut child, &group.0).await;
                            }
                        }
                        if let Some(writer) = &stdin_writer { writer.abort(); }
                    }
                    _ = async { stdout_reader.as_mut().unwrap().await }, if stdout_reader.is_some() => { stdout_reader = None; }
                    _ = async { stderr_reader.as_mut().unwrap().await }, if stderr_reader.is_some() => { stderr_reader = None; }
                    else => break,
                }
                if stdout_reader.is_none() && stderr_reader.is_none() { break; }
            }

            // A wait can reap the leader in the same poll that reports exit.
            // Serialize it with group signals so a recycled PGID is never used.
            let status = tokio::select! {
                biased;
                changed = terminate_rx.changed() => {
                    let stop = *terminate_rx.borrow_and_update();
                    if changed.is_ok() && stop.is_some() {
                        terminate_process_tree(&mut child, &group.0).await;
                    }
                    wait_owned_child(&mut child, &group.0).await
                }
                status = wait_owned_child(&mut child, &group.0) => status,
            };
            if let Some(writer) = stdin_writer {
                writer.abort();
                let _ = writer.await;
            }
            let code = match status {
                Ok(status) => {
                    let _ = reap_tx.send(());
                    status.code().unwrap_or(-1)
                }
                Err(e) => {
                    tracing::warn!(error = %e, "process wait failed");
                    -1
                }
            };
            // Both readers have finished. The handle is no longer live
            // by the time Lua sees the terminal callback.
            drop(terminate_rx);
            let _ = tx_exit.send(DispatchMsg::Exit(code));
        });
        // Preserve stream order when forwarding callbacks to the executor queue;
        // registry keys drop once both this task and queued callbacks release them.
        tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                match msg {
                    DispatchMsg::Stdout(line) => {
                        if let Some(k) = &on_stdout_key {
                            let _ = runtime_callbacks.send(RuntimeCallback::ProcessLine {
                                handler: Arc::clone(k),
                                line,
                                stream: "on_stdout",
                            });
                        }
                    }
                    DispatchMsg::Stderr(line) => {
                        if let Some(k) = &on_stderr_key {
                            let _ = runtime_callbacks.send(RuntimeCallback::ProcessLine {
                                handler: Arc::clone(k),
                                line,
                                stream: "on_stderr",
                            });
                        }
                    }
                    DispatchMsg::Exit(code) => {
                        if let Some(k) = &on_exit_key {
                            let _ = runtime_callbacks.send(RuntimeCallback::ProcessExit {
                                handler: Arc::clone(k),
                                code,
                            });
                        }
                        // Exit is terminal; all output was already queued.
                        break;
                    }
                }
            }
        });

        Ok(Ok(ProcessHandle {
            stdin: stdin_tx,
            terminate: terminate_tx,
        }))
    })?;
    process.set("spawn", spawn_fn)?;

    nefor_tbl.set("process", process)?;
    Ok(())
}

struct OwnedGroup(Arc<SyncMutex<Option<u32>>>);

impl Drop for OwnedGroup {
    fn drop(&mut self) {
        *lock(&self.0) = None;
    }
}

async fn wait_owned_child(
    child: &mut tokio::process::Child,
    group: &SyncMutex<Option<u32>>,
) -> std::io::Result<std::process::ExitStatus> {
    let mut wait = std::pin::pin!(child.wait());
    poll_fn(|cx| {
        let mut group = lock(group);
        let result = wait.as_mut().poll(cx);
        if result.is_ready() {
            *group = None;
        }
        result
    })
    .await
}

/// Kill every process of the group, whose leader is still unreaped. On macOS
/// a kill misses a child that a member is forking at that moment, so repeat it
/// until it finds nobody alive. Linux doesn't finish a fork while a kill is
/// pending.
async fn terminate_process_tree(child: &mut tokio::process::Child, group: &SyncMutex<Option<u32>>) {
    while signal_group(*lock(group), libc::SIGKILL) {
        if !cfg!(target_os = "macos") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let _ = child.start_kill();
}

/// Whether the signal found a process. A group of zombies counts on Linux;
/// macOS answers EPERM for it.
fn signal_group(group: Option<u32>, signal: libc::c_int) -> bool {
    #[cfg(unix)]
    if let Some(group) = group {
        if unsafe { libc::killpg(group as libc::pid_t, signal) } == 0 {
            return true;
        }
        let error = std::io::Error::last_os_error();
        let only_zombies = cfg!(target_os = "macos") && error.raw_os_error() == Some(libc::EPERM);
        if error.raw_os_error() != Some(libc::ESRCH) && !only_zombies {
            tracing::warn!(%error, group, signal, "could not signal owned Lua process group");
        }
        return false;
    }
    #[cfg(not(unix))]
    let _ = (group, signal);
    false
}

enum DispatchMsg {
    Stdout(String),
    Stderr(String),
    Exit(i32),
}

fn stash_fn(lua: &Lua, f: Option<Function>) -> mlua::Result<Option<Arc<RegistryKey>>> {
    match f {
        Some(func) => {
            let key = lua.create_registry_value(func)?;
            Ok(Some(Arc::new(key)))
        }
        None => Ok(None),
    }
}

/// Run a bounded turn of native callbacks on the VM owner, never on a reader task.
pub(crate) fn invoke_callback_turn(
    lua: &Lua,
    callbacks: &mut RuntimeCallbackReceiver,
    first: RuntimeCallback,
) {
    const MAX_CALLBACKS_PER_TURN: usize = 256;
    invoke_runtime_callback(lua, first);
    for _ in 1..MAX_CALLBACKS_PER_TURN {
        let Ok(callback) = callbacks.try_recv() else {
            break;
        };
        invoke_runtime_callback(lua, callback);
    }
}

pub fn invoke_runtime_callback(lua: &Lua, callback: RuntimeCallback) {
    match callback {
        RuntimeCallback::Timer { handler, canceled } => {
            if !canceled.load(Ordering::Relaxed) {
                let result = lua
                    .registry_value::<Function>(&handler)
                    .and_then(|f| f.call::<()>(()));
                if let Err(error) = result {
                    raised(lua, "timer", &error);
                }
            }
        }
        RuntimeCallback::ProcessLine {
            handler,
            line,
            stream,
        } => invoke_line_handler(lua, &handler, &line, stream),
        RuntimeCallback::ProcessExit { handler, code } => {
            invoke_exit_handler(lua, &handler, code);
        }
    }
}

fn invoke_line_handler(lua: &Lua, key: &RegistryKey, line: &str, which: &str) {
    let func: Function = match lua.registry_value(key) {
        Ok(f) => f,
        Err(e) => {
            tracing::error!(error = %e, handler = which, "process handler missing from registry");
            return;
        }
    };
    if let Err(error) = func.call::<()>(line.to_owned()) {
        raised(lua, which, &error);
    }
}

fn invoke_exit_handler(lua: &Lua, key: &RegistryKey, code: i32) {
    let func: Function = match lua.registry_value(key) {
        Ok(f) => f,
        Err(e) => {
            tracing::error!(error = %e, "process on_exit handler missing from registry");
            return;
        }
    };
    if let Err(error) = func.call::<()>(code) {
        raised(lua, "on_exit", &error);
    }
}

/// Lua-visible handle returned by `nefor.process.spawn`.
/// `write_stdin` reports queue acceptance, not delivery to the child.
/// `kill` requests group termination on Unix (child-only elsewhere).
/// Neither operation waits for I/O or exit.
pub struct ProcessHandle {
    stdin: Option<mpsc::UnboundedSender<Vec<u8>>>,
    terminate: watch::Sender<Option<ProcessStop>>,
}

impl UserData for ProcessHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("write_stdin", |_, this, data: mlua::String| {
            Ok(this.terminate.borrow().is_none()
                && this
                    .stdin
                    .as_ref()
                    .is_some_and(|stdin| stdin.send(data.as_bytes().to_vec()).is_ok()))
        });
        methods.add_method("kill", |_, this, ()| {
            Ok(this.terminate.send(Some(ProcessStop::Kill)).is_ok())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    fn setup() -> (Lua, RuntimeCallbackReceiver) {
        let lua = Lua::new();
        let nefor = lua.create_table().unwrap();
        let (callback_tx, callback_rx) = mpsc::unbounded_channel();
        install_process(&lua, &nefor, callback_tx, RuntimeProcessRegistry::default()).unwrap();
        lua.globals().set("nefor", nefor).unwrap();
        (lua, callback_rx)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn runtime_shutdown_stops_descendants_even_after_leader_exits() {
        for (command, leader_exits) in [
            ("sleep 100 & echo $!; wait", false),
            (
                "(trap '' TERM; echo ready; exec sleep 100) & echo $!; exit",
                true,
            ),
        ] {
            let lua = Lua::new();
            let nefor = lua.create_table().unwrap();
            let (tx, mut rx) = mpsc::unbounded_channel();
            let processes = RuntimeProcessRegistry::default();
            install_process(&lua, &nefor, tx, Arc::clone(&processes)).unwrap();
            lua.globals().set("nefor", nefor).unwrap();
            lua.globals().set("command", command).unwrap();
            lua.load(
                r#"
                nefor.process.spawn({ cmd = "sh", args = { "-c", command },
                    on_stdout = function(line) end })
            "#,
            )
            .exec()
            .unwrap();
            let group = lock(&lock(&processes).controls[0].group).unwrap();
            struct KillFixture(u32);
            impl Drop for KillFixture {
                fn drop(&mut self) {
                    signal_group(Some(self.0), libc::SIGKILL);
                }
            }
            let _fixture = KillFixture(group);
            let pid = tokio::time::timeout(Duration::from_secs(2), async {
                let mut pid = None;
                let mut ready = !leader_exits;
                loop {
                    let Some(RuntimeCallback::ProcessLine { line, .. }) = rx.recv().await else {
                        panic!("expected fixture stdout");
                    };
                    if line == "ready" {
                        ready = true;
                    } else {
                        pid = Some(line.parse::<u32>().unwrap());
                    }
                    if let Some(pid) = pid.filter(|_| ready) {
                        break pid;
                    }
                }
            })
            .await
            .unwrap();
            let state = |pid: u32| {
                let out = std::process::Command::new("ps")
                    .args(["-o", "stat=", "-p", &pid.to_string()])
                    .output()
                    .unwrap();
                String::from_utf8(out.stdout).unwrap().trim().to_owned()
            };
            if leader_exits {
                // Confirm the leader is gone before asking the executor to
                // stop the still-running, TERM-resistant descendant.
                tokio::time::timeout(Duration::from_secs(2), async {
                    while !state(group).starts_with('Z') {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .unwrap();
            }
            stop_and_reap(&processes).await;
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let stat = state(pid);
                    if stat.is_empty() || stat.starts_with('Z') {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("executor left a running descendant");
        }
    }

    #[tokio::test]
    async fn timer_cancellation_suppresses_queued_owner_callback() {
        let (lua, mut callbacks) = setup();
        lua.load("called = 0; cancel = nefor.process.after(1, function() called = called + 1 end)")
            .exec()
            .unwrap();
        let first = tokio::time::timeout(Duration::from_secs(2), callbacks.recv())
            .await
            .unwrap()
            .unwrap();
        lua.load("cancel(); nefor.process.after(1, function() called = called + 1 end)")
            .exec()
            .unwrap();
        invoke_runtime_callback(&lua, first);
        assert_eq!(lua.globals().get::<u32>("called").unwrap(), 0);
        let second = tokio::time::timeout(Duration::from_secs(2), callbacks.recv())
            .await
            .unwrap()
            .unwrap();
        invoke_runtime_callback(&lua, second);
        assert_eq!(lua.globals().get::<u32>("called").unwrap(), 1);
    }

    #[tokio::test]
    async fn echo_emits_stdout_line_and_zero_exit() {
        let (lua, mut callback_rx) = setup();

        let lines = Arc::new(StdMutex::new(Vec::<String>::new()));
        let exit = Arc::new(StdMutex::new(None::<i32>));

        let lines_c = Arc::clone(&lines);
        let on_stdout = lua
            .create_function(move |_, line: String| {
                lines_c.lock().unwrap().push(line);
                Ok(())
            })
            .unwrap();
        let exit_c = Arc::clone(&exit);
        let on_exit = lua
            .create_function(move |_, code: i32| {
                *exit_c.lock().unwrap() = Some(code);
                Ok(())
            })
            .unwrap();
        lua.globals().set("on_stdout", on_stdout).unwrap();
        lua.globals().set("on_exit", on_exit).unwrap();

        lua.load(
            r#"
            proc = nefor.process.spawn({
                cmd = "sh",
                args = { "-c", "echo hello" },
                on_stdout = on_stdout,
                on_exit = on_exit,
            })
            "#,
        )
        .exec()
        .unwrap();

        pump_to_exit(&lua, &mut callback_rx).await;

        let lines = lines.lock().unwrap().clone();
        let exit = *exit.lock().unwrap();
        assert_eq!(lines, vec!["hello".to_string()]);
        assert_eq!(exit, Some(0));
    }

    #[tokio::test]
    async fn exit_callback_follows_all_short_lived_multiline_output() {
        type Observed = (Vec<String>, Vec<String>, Option<(i32, usize, usize)>);

        let (lua, mut callback_rx) = setup();
        let observed = Arc::new(StdMutex::new(Observed::default()));

        let stdout_observed = Arc::clone(&observed);
        let on_stdout = lua
            .create_function(move |_, line: String| {
                stdout_observed.lock().unwrap().0.push(line);
                Ok(())
            })
            .unwrap();
        let stderr_observed = Arc::clone(&observed);
        let on_stderr = lua
            .create_function(move |_, line: String| {
                stderr_observed.lock().unwrap().1.push(line);
                Ok(())
            })
            .unwrap();
        let exit_observed = Arc::clone(&observed);
        let on_exit = lua
            .create_function(move |_, code: i32| {
                let mut observed = exit_observed.lock().unwrap();
                observed.2 = Some((code, observed.0.len(), observed.1.len()));
                Ok(())
            })
            .unwrap();
        lua.globals().set("on_stdout", on_stdout).unwrap();
        lua.globals().set("on_stderr", on_stderr).unwrap();
        lua.globals().set("on_exit", on_exit).unwrap();

        lua.load(
            r#"
            proc = nefor.process.spawn({
                cmd = "sh",
                args = { "-c", [[
                    i=1
                    while [ "$i" -le 64 ]; do
                        printf 'out-%s\n' "$i"
                        printf 'err-%s\n' "$i" >&2
                        i=$((i + 1))
                    done
                ]] },
                on_stdout = on_stdout,
                on_stderr = on_stderr,
                on_exit = on_exit,
            })
            "#,
        )
        .exec()
        .unwrap();

        pump_to_exit(&lua, &mut callback_rx).await;

        let observed = observed.lock().unwrap();
        assert_eq!(observed.0.len(), 64);
        assert_eq!(observed.1.len(), 64);
        assert_eq!(observed.2, Some((0, 64, 64)));
        assert_eq!(observed.0.first().map(String::as_str), Some("out-1"));
        assert_eq!(observed.0.last().map(String::as_str), Some("out-64"));
        assert_eq!(observed.1.first().map(String::as_str), Some("err-1"));
        assert_eq!(observed.1.last().map(String::as_str), Some("err-64"));
    }

    #[tokio::test]
    async fn missing_cmd_errors() {
        let (lua, _callback_rx) = setup();
        let err = lua
            .load(r#"nefor.process.spawn({ cmd = "" })"#)
            .exec()
            .expect_err("empty cmd must error");
        assert!(err.to_string().contains("non-empty"));
    }

    #[tokio::test]
    async fn a_missing_binary_is_an_error_value() {
        let (lua, _callback_rx) = setup();
        let (child, err): (mlua::Value, String) = lua
            .load(
                r#"return nefor.process.spawn({ cmd = "definitely-not-a-real-binary-xxxyyyzzz" })"#,
            )
            .eval()
            .unwrap();
        assert!(child.is_nil() && err.contains("failed to spawn"), "{err}");
    }

    async fn pump_to_exit(lua: &Lua, rx: &mut RuntimeCallbackReceiver) {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let callback = rx.recv().await.expect("process callback channel closed");
                let exited = matches!(callback, RuntimeCallback::ProcessExit { .. });
                invoke_runtime_callback(lua, callback);
                if exited {
                    break;
                }
            }
        })
        .await
        .expect("process callbacks stalled");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn synchronous_handlers_echo_and_stop_group_without_waiting_for_stdin() {
        let (lua, mut callback_rx) = setup();
        lua.load(
            r#"
            local proc
            stderr = {}
            local function start()
                proc = nefor.process.spawn({
                    cmd = "sh",
                    args = { "-c", [[
                        IFS= read -r one; IFS= read -r two
                        printf '%s/%s\n' "$one" "$two"
                        # Only the grandchild prints ready. It never reads
                        # stdin and holds stdout open until the group stops.
                        grandchild() { printf 'tail' >&2; echo ready; exec sleep 30; }
                        (grandchild & wait) &
                        wait
                    ]] },
                    stdin_piped = true,
                    on_stdout = function(line)
                        if line == "ready" then
                            assert(proc:write_stdin(string.rep("x", 1024 * 1024)))
                            stopped = proc:kill()
                        else
                            echo = line
                        end
                    end,
                    on_stderr = function(line) stderr[#stderr + 1] = line end,
                    on_exit = function(code)
                        status = code
                        stderr_at_exit = table.concat(stderr)
                        accepted_after_exit = proc:write_stdin("late")
                        stopped_after_exit = proc:kill()
                    end,
                })
                assert(proc:write_stdin("first\n"))
                assert(proc:write_stdin("second\n"))
            end
            start()
        "#,
        )
        .exec()
        .unwrap();
        pump_to_exit(&lua, &mut callback_rx).await;
        let observed: (String, bool, i32, String, bool, bool) = lua
            .load("return echo, stopped, status, stderr_at_exit, accepted_after_exit, stopped_after_exit")
            .eval()
            .unwrap();
        assert_eq!(
            observed,
            ("first/second".into(), true, -1, "tail".into(), false, false)
        );
    }

    // Several runs, because each one kills the group at an arbitrary point of
    // its members' forks.
    #[cfg(unix)]
    #[tokio::test]
    async fn kill_and_shutdown_reach_children_that_are_being_forked() {
        for shutdown in [false, true].repeat(5) {
            let lua = Lua::new();
            let nefor = lua.create_table().unwrap();
            let (tx, mut rx) = mpsc::unbounded_channel();
            let processes = RuntimeProcessRegistry::default();
            install_process(&lua, &nefor, tx, Arc::clone(&processes)).unwrap();
            lua.globals().set("nefor", nefor).unwrap();
            lua.load(
                r#"
                proc = nefor.process.spawn({ cmd = "sh", args = { "-c", [[
                    f() { i=0; while [ $i -lt 100 ]; do sleep 30 & i=$((i+1)); done; wait; }; f & f & f & echo $$; wait
                ]] }, on_stdout = function(line) group = tonumber(line) end, on_exit = function() end })
            "#,
            )
            .exec()
            .unwrap();
            let started = tokio::time::timeout(Duration::from_secs(5), rx.recv());
            invoke_runtime_callback(&lua, started.await.unwrap().unwrap());
            let group: libc::pid_t = lua.globals().get("group").unwrap();
            if shutdown {
                stop_and_reap(&processes).await;
            } else {
                lua.load("proc:kill()").exec().unwrap();
                pump_to_exit(&lua, &mut rx).await;
            }
            // Killed children stay zombies until init reaps them.
            tokio::time::timeout(Duration::from_secs(5), async {
                while unsafe { libc::killpg(group, 0) } == 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("a child escaped the kill");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn runtime_teardown_terminates_unretained_process_tree() {
        let lua = Lua::new();
        let nefor = lua.create_table().unwrap();
        let (callback_tx, _callback_rx) = mpsc::unbounded_channel();
        let registry = RuntimeProcessRegistry::default();
        install_process(&lua, &nefor, callback_tx, Arc::clone(&registry)).unwrap();
        lua.globals().set("nefor", nefor).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("runtime-descendant.pid");
        let script = format!("sleep 30 & echo $! > '{}'; wait", pid_file.display());
        lua.globals().set("script", script).unwrap();
        lua.load(
            r#"
            nefor.process.spawn({ cmd = "sh", args = { "-c", script } })
            collectgarbage("collect")
        "#,
        )
        .exec()
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let pid: i32 = loop {
            match std::fs::read_to_string(&pid_file) {
                Ok(contents) if !contents.trim().is_empty() => {
                    break contents
                        .trim()
                        .parse()
                        .expect("descendant PID is not an integer");
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => panic!("reading descendant PID: {error}"),
            }
            assert!(
                std::time::Instant::now() < deadline,
                "descendant did not write its PID"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        assert_eq!(lock(&registry).controls.len(), 1);
        stop_and_reap(&registry).await;
        assert!(lock(&registry).controls.is_empty());
        // The orphaned descendant is a zombie until init reaps it.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "engine teardown left an unretained runtime descendant alive"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }
}
