//! The Lua executor as the engine's initial command: real processes, one bus.
//!
//! Each case runs the bus in a subprocess of this executable (`engine` mode),
//! the way `nefor-engine` does, with the real `nefor-lua-executor` binary as
//! its initial command. The Lua fixture reports what it saw into the case
//! directory and selects the engine exit code.

#[cfg(not(unix))]
fn main() {}

#[cfg(unix)]
fn main() {
    unix::run();
}

#[cfg(unix)]
mod unix {
    use std::{
        io::{self, Read, Write},
        path::{Path, PathBuf},
        process::{ExitStatus, Stdio},
        time::Duration,
    };

    use serde::Deserialize;
    use serde_json::{json, Value};
    use tokio::{process::Command, time::timeout};

    const TEST_LIMIT: Duration = Duration::from_secs(10);
    const FIXTURE_DIR: &str = "OWNED_FIXTURE_DIR";

    pub(crate) fn run() {
        let args: Vec<String> = std::env::args().collect();
        match args.get(1).map(String::as_str) {
            Some("engine") => engine(&args[2..]),
            Some(mode) if mode.starts_with("owned-") => peer(mode, &args[2..]),
            _ => tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(cases()),
        }
    }

    async fn cases() {
        let case = Case::new();
        let mut local = case.command("../../fixtures/local_surface.lua", false, &[]);
        let status = timeout(TEST_LIMIT, local.status()).await.unwrap().unwrap();
        assert_eq!(status.code(), Some(17));
        println!("ok: subscriptions and deferred work survive a handler error");
        let spawned = Case::new();
        let mut spawn = spawned.command("spawn.lua", false, &[]);
        let result = timeout(TEST_LIMIT, spawn.output()).await.unwrap().unwrap();
        assert_eq!(
            result.status.code(),
            Some(23),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stderr).contains("raw stderr\n\nend!"));
        callback_errors().await;
        println!("ok: every kind of raised callback publishes one report");
        output().await;
        println!("ok: protocol-shaped Lua stdout and raw native output stayed byte-exact and outside the bus; Lua chose exit 17");
        process_observation().await;
        println!(
            "ok: real final stdout published and dispatched before observed exit; no live fact row"
        );
        live_subscription().await;
        println!("ok: saved prefix, late subscribers catch up from position 1, live attachment without an append");
        cascade().await;
        println!("ok: a handler cascade, including a late subscriber, runs to the end without more peer traffic");
        timer_flood().await;
        println!("ok: a pending timer fires during a flood of the composition's own appends");
        peer_flood().await;
        println!("ok: a peer that outruns a slow composition loses no line");
        mag_exit().await;
        println!("ok: lead-workflow folds a MAG terminal before that peer's clean exit and loses authority once");
        actor_turn().await;
        println!("ok: one peer input drives the actor, defer and native callbacks in the executor");
        ingress().await;
        println!("ok: peer stdout batches and a lone line reach Lua in order");
        membership().await;
        println!("ok: live membership follows spawn and OS exit");
        raw_send().await;
        println!("ok: executor Lua send contract and ordered rows");
        blocked().await;
        println!("ok: peer output written while Lua was blocked arrives afterwards, in order");
        native_job_on_eof().await;
        println!(
            "ok: engine SIGKILL closes the executor's pipe; it kills its owned job group and exits"
        );
        eof_while_blocked().await;
        println!("ok: EOF while Lua is blocked in a native call still ends the executor");
        config_crash().await;
        println!("ok: a crashed config ends the engine with its status and starts nothing again");
        delivery().await;
        println!("ok: directed single/batch delivery, typed refusals, exact peer bytes, EOF on request and no delivery rows");
    }

    /// The bus process: the same entry `nefor-engine` has, minus its launch checks.
    fn engine(args: &[String]) {
        let [config, data, argv @ ..] = args else {
            panic!("engine mode needs config and data directories");
        };
        let mut command = vec![
            env!("CARGO_BIN_EXE_nefor-lua-executor").to_owned(),
            "--private-executor-child-v1".to_owned(),
            config.clone(),
            data.clone(),
            "--".to_owned(),
        ];
        command.extend(argv.iter().cloned());
        let code = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let mut broker = nefor::bus::Broker::new();
                broker.start(command).unwrap();
                broker.run().await.unwrap()
            });
        std::process::exit(code);
    }

    struct Case {
        dir: tempfile::TempDir,
    }

    #[derive(Debug, Deserialize)]
    struct Row {
        payload: String,
        origin: String,
        target: Option<String>,
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/owned_lua_executor/config")
            .join(name)
    }

    fn lua_string(value: &str) -> String {
        json!(value).to_string()
    }

    impl Case {
        fn new() -> Self {
            Self {
                dir: tempfile::tempdir().unwrap(),
            }
        }

        fn path(&self) -> &Path {
            self.dir.path()
        }

        fn marker(&self, name: &str) -> PathBuf {
            self.path().join(name)
        }

        fn has(&self, name: &str) -> bool {
            self.marker(name).exists()
        }

        fn read(&self, name: &str) -> String {
            std::fs::read_to_string(self.marker(name))
                .unwrap_or_else(|error| panic!("reading {name}: {error}"))
        }

        fn rows(&self) -> Vec<Row> {
            serde_json::from_str(&self.read("rows.json")).unwrap()
        }

        /// The conventional fixture argv: mode, case directory, this
        /// executable for peers, and the fixture directory.
        fn argv(&self, mode: &str) -> Vec<String> {
            vec![
                mode.into(),
                self.path().display().to_string(),
                std::env::current_exe().unwrap().display().to_string(),
                fixture("").canonicalize().unwrap().display().to_string(),
            ]
        }

        /// Write `init.lua`. A wrapped fixture runs under the harness prelude,
        /// which turns an error in init or in a top-level hook into exit 1.
        fn configure(&self, name: &str, wrapped: bool) -> (PathBuf, PathBuf) {
            let config = self.path().join("config");
            let data = self.path().join("data");
            std::fs::create_dir_all(&config).unwrap();
            std::fs::create_dir_all(&data).unwrap();
            let path = lua_string(&fixture(name).display().to_string());
            let init = if wrapped {
                format!(
                    "local fixture_path = {path}\n{}",
                    include_str!("owned_lua_executor/harness.lua")
                )
            } else {
                format!("dofile({path})\n")
            };
            std::fs::write(config.join("init.lua"), init).unwrap();
            (config, data)
        }

        fn command(&self, name: &str, wrapped: bool, argv: &[String]) -> Command {
            let (config, data) = self.configure(name, wrapped);
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .arg("engine")
                .arg(config)
                .arg(data)
                .args(argv)
                .env(FIXTURE_DIR, self.path())
                .env_remove("NEFOR_LOG_STDERR")
                .env_remove("NEFOR_LOG_FILE")
                .env_remove("NEFOR_DEV_DIR")
                .stdin(Stdio::null())
                .kill_on_drop(true);
            command
        }

        /// Run a wrapped fixture until Lua selects the engine exit.
        async fn exit_status(&self, name: &str, mode: &str) -> ExitStatus {
            let mut child = self.command(name, true, &self.argv(mode)).spawn().unwrap();
            match timeout(TEST_LIMIT, child.wait()).await {
                Ok(status) => status.unwrap(),
                Err(_) => {
                    let _ = child.start_kill();
                    panic!(
                        "{name} did not select an engine exit\n{}",
                        self.diagnostics()
                    );
                }
            }
        }

        async fn succeeds(&self, name: &str, mode: &str) {
            let status = self.exit_status(name, mode).await;
            assert_eq!(
                status.code(),
                Some(0),
                "{name}: {status}\n{}",
                self.diagnostics()
            );
        }

        fn diagnostics(&self) -> String {
            let failure = std::fs::read_to_string(self.marker("failure")).unwrap_or_default();
            format!("fixture failure: {failure}")
        }

        async fn wait_for(&self, name: &str) {
            let path = self.marker(name);
            if timeout(TEST_LIMIT, async {
                while !path.exists() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .is_err()
            {
                panic!("missing marker {name}\n{}", self.diagnostics());
            }
        }

        async fn wait_for_pid(&self, name: &str) -> libc::pid_t {
            self.wait_for(name).await;
            loop {
                if let Ok(pid) = self.read(name).trim().parse() {
                    return pid;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    }

    fn alive(pid: libc::pid_t) -> bool {
        // SAFETY: signal 0 only checks that the process or group exists.
        let found = unsafe { libc::kill(pid, 0) } == 0;
        found || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }

    async fn gone(pid: libc::pid_t, what: &str) {
        let waited = timeout(Duration::from_secs(3), async {
            while alive(pid) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(waited.is_ok(), "{what} ({pid}) is still running");
    }

    async fn callback_errors() {
        let case = Case::new();
        let mut child = case.command("callback_errors.lua", false, &case.argv("errors"));
        let status = timeout(TEST_LIMIT, child.status()).await.unwrap().unwrap();
        assert_eq!(status.code(), Some(0));
        let mut reports: Vec<String> = serde_json::from_str(&case.read("reports.json")).unwrap();
        for report in &mut reports {
            *report = report.lines().next().unwrap().to_owned();
        }
        reports.sort();
        let expected = [
            "defer",
            "entry",
            "event\u{fffd}",
            "exit",
            "observation",
            "plugin output",
            "predicate",
            "stderr",
            "stdout",
            "timer",
        ];
        assert_eq!(
            reports,
            expected.map(|text| format!("runtime error: {text}"))
        );
    }

    async fn output() {
        let case = Case::new();
        let argv = [
            "".to_owned(),
            "--literal=空 白".to_owned(),
            "line\nnext".to_owned(),
        ];
        let output = timeout(
            TEST_LIMIT,
            case.command("output.lua", false, &argv)
                .env("RUST_LOG", "off")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output(),
        )
        .await
        .expect("output fixture did not exit")
        .unwrap();
        assert_eq!(output.status.code(), Some(17), "{output:?}");
        assert_eq!(
            output.stdout,
            b"{\"type\":\"event\",\"body\":{\"kind\":\"engine.executor.boot_ready\"}}\n lua\0\xffnative-tail"
        );
        assert_eq!(output.stderr, b"lua diagnostic\r\nnative diagnostic\0");
        assert!(!case.has("data/logs/nefor.log"));

        let traced = timeout(
            TEST_LIMIT,
            case.command("output.lua", false, &argv)
                .env("RUST_LOG", "nefor::lua=error")
                .env("NEFOR_LOG_FILE", case.marker("selected.log"))
                .output(),
        )
        .await
        .expect("traced output fixture did not exit")
        .unwrap();
        assert_eq!(traced.status.code(), Some(17), "{traced:?}");
        assert_eq!(traced.stdout, output.stdout);
        let stderr = String::from_utf8_lossy(&traced.stderr);
        assert_eq!(
            stderr.matches("executor-trace-marker").count(),
            1,
            "{stderr}"
        );
        assert!(!case.has("selected.log"));
        assert!(!case.has("data/logs/nefor.log"));
    }

    async fn process_observation() {
        let case = Case::new();
        case.succeeds("process_observation.lua", "process-observation")
            .await;
        assert!(case.has("observation-done"));
        let rows = case.rows();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].payload, "last result");
    }

    async fn live_subscription() {
        let case = Case::new();
        case.succeeds("live_subscription.lua", "subscription-real")
            .await;
        assert!(case.has("snapshot-observed"));
        assert!(case.has("caught-up-without-append"));
        assert!(!case.has("unexpected-handler"));
        let rows = case.rows();
        assert_eq!(rows.len(), 4, "attachment appends no row: {rows:?}");
        assert_eq!(rows[0].payload, rows[1].payload);
        assert_eq!(rows[1].payload, rows[3].payload);
        assert_eq!(rows[2].payload, "fence");
    }

    async fn cascade() {
        let case = Case::new();
        case.succeeds("cascade.lua", "cascade").await;
        assert!(case.has("cascade-done"));
        let cascade = case
            .rows()
            .iter()
            .filter(|row| row.payload.contains("test.cascade"))
            .count();
        // Seq 7 comes only from the late subscriber catching up on test.start.
        assert_eq!(cascade, 20);
    }

    async fn timer_flood() {
        let case = Case::new();
        case.succeeds("timer_flood.lua", "timer-flood").await;
        assert!(
            !case.has("flood-ended") && case.has("timer-fired"),
            "the 20 ms timer waited for the whole 3000-row flood"
        );
    }

    async fn peer_flood() {
        let case = Case::new();
        case.succeeds("peer_flood.lua", "peer-flood").await;
        assert_eq!(case.read("flood-complete"), "400");
    }

    async fn mag_exit() {
        let case = Case::new();
        case.succeeds("mag_exit.lua", "mag-exit").await;
        assert!(case.has("mag-exit-folded"));
    }

    async fn actor_turn() {
        let case = Case::new();
        case.succeeds("actor_turn.lua", "actor-turn").await;
        assert!(case.has("peer-exited"));
        let rows = case.rows();
        assert_eq!(rows.len(), 5, "{rows:?}");
        let kinds = [
            "fixture.admitted",
            "fixture.deferred",
            "fixture.stdout",
            "fixture.stderr",
            "fixture.finished",
        ];
        for (row, kind) in rows.iter().zip(kinds) {
            let env: Value = serde_json::from_str(&row.payload).unwrap();
            assert_eq!(row.origin, "step");
            assert_eq!(row.target, None);
            assert_eq!(env["body"], json!({"kind":kind,"token":"turn-token"}));
        }
    }

    async fn ingress() {
        let case = Case::new();
        case.succeeds("ingress.lua", "ingress").await;
        assert!(case.has("peer-exited"));
        let rows = case.rows();
        assert_eq!(
            rows.len(),
            4,
            "raw ingress and directed replies are not logged: {rows:?}"
        );
        assert_eq!(
            rows[1..4]
                .iter()
                .map(|row| row.payload.as_str())
                .collect::<Vec<_>>(),
            ["effect-1", "effect-2", "deferred"]
        );
    }

    async fn membership() {
        let case = Case::new();
        case.succeeds("membership.lua", "membership").await;
        let rows = case.rows();
        assert_eq!(
            rows.iter()
                .map(|row| row.payload.as_str())
                .collect::<Vec<_>>(),
            ["membership-start", "membership-done"]
        );
    }

    async fn delivery() {
        let case = Case::new();
        case.succeeds("delivery.lua", "delivery-real").await;
        assert_eq!(
            std::fs::read(case.marker("received")).unwrap(),
            " Ж\0raw \nfirst\nsecond\n".as_bytes()
        );
        let rows = case.rows();
        assert_eq!(
            rows.iter()
                .map(|row| row.payload.as_str())
                .collect::<Vec<_>>(),
            ["route", "delivery-done"]
        );
    }

    async fn raw_send() {
        let case = Case::new();
        case.succeeds("raw_send.lua", "raw-send").await;
        let rows = case.rows();
        assert_eq!(rows.len(), 6, "{rows:?}");
        assert_eq!(rows[0].payload, "replay");
        assert_eq!(
            (rows[1].payload.as_str(), rows[1].target.as_deref()),
            ("plain", None)
        );
        assert_eq!(
            (rows[2].payload.as_str(), rows[2].target.as_deref()),
            ("truthy", None)
        );
        assert_eq!(
            (rows[3].payload.as_str(), rows[3].target.as_deref()),
            ("  {\"raw\": \"ø\"}  \0tail", Some("peer"))
        );
        assert_eq!(rows[4].payload, "");
        assert!(rows[4].target.is_none());
        assert_eq!(rows[5].payload, "\0".repeat(3));
        assert!(rows.iter().all(|row| row.origin == "step"));
    }

    async fn blocked() {
        let case = Case::new();
        case.succeeds("blocked.lua", "blocked").await;
        assert!(case.has("released"));
    }

    async fn native_job_on_eof() {
        let case = Case::new();
        let mut engine = case
            .command("native_eof.lua", true, &case.argv("native-eof"))
            .spawn()
            .unwrap();
        let executor = case.wait_for_pid("executor-pid").await;
        let group = case.wait_for_pid("job-group").await;
        assert!(alive(-group), "job group missing before EOF");
        engine.start_kill().unwrap();
        engine.wait().await.unwrap();
        gone(-group, "owned job group").await;
        gone(executor, "executor").await;
        assert!(
            !case.has("job-exit-callback"),
            "EOF cleanup ran a Lua callback"
        );
    }

    async fn eof_while_blocked() {
        let case = Case::new();
        let gate = case.marker("gate");
        let path = std::ffi::CString::new(gate.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: path is a live NUL-terminated string.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        let mut engine = case
            .command("blocked_eof.lua", true, &case.argv("blocked-eof"))
            .spawn()
            .unwrap();
        let executor = case.wait_for_pid("executor-pid").await;
        case.wait_for("entered").await;
        engine.start_kill().unwrap();
        engine.wait().await.unwrap();
        gone(executor, "executor blocked in a native call").await;
        // Release the orphaned blocking command.
        std::fs::OpenOptions::new()
            .write(true)
            .open(&gate)
            .unwrap()
            .write_all(b"release\n")
            .unwrap();
    }

    async fn config_crash() {
        let case = Case::new();
        let mut engine = case
            .command("crash.lua", false, &case.argv("crash"))
            .spawn()
            .unwrap();
        let executor = case.wait_for_pid("executor-pid").await;
        gone(executor, "crashed executor").await;
        // Nothing can send Exit once the executor is gone, so the engine
        // ends with the executor's status instead of idling.
        let status = timeout(Duration::from_secs(3), engine.wait())
            .await
            .expect("the engine outlived its crashed config")
            .unwrap();
        assert_eq!(status.code(), Some(1), "{status}");
        assert_eq!(
            case.read("starts"),
            "start\n",
            "the config was started again"
        );
    }

    fn send(line: &str) {
        let mut out = io::stdout().lock();
        writeln!(out, "{line}").unwrap();
        out.flush().unwrap();
    }

    fn read_line() -> String {
        let mut line = String::new();
        io::stdin().read_line(&mut line).unwrap();
        line
    }

    fn peer(mode: &str, args: &[String]) {
        match mode {
            "owned-delivery-peer" => {
                let dir = PathBuf::from(&args[0]);
                send("route");
                let mut bytes = Vec::new();
                io::stdin().read_to_end(&mut bytes).unwrap();
                assert_eq!(bytes, " Ж\0raw \nfirst\nsecond\n".as_bytes());
                std::fs::write(dir.join("received"), bytes).unwrap();
            }
            "owned-subscription-peer" => {
                send("begin");
                assert_eq!(io::stdin().read_line(&mut String::new()).unwrap(), 0);
            }
            "owned-blocked-peer" => {
                let dir = PathBuf::from(&args[0]);
                while !dir.join("entered").exists() {
                    std::thread::sleep(Duration::from_millis(5));
                }
                // Each line exceeds a pipe buffer, so the writes finish only
                // while the engine keeps reading.
                for turn in 0..3 {
                    send(&turn.to_string().repeat(256 * 1024));
                }
                std::fs::write(dir.join("wrote"), []).unwrap();
                assert_eq!(io::stdin().read_line(&mut String::new()).unwrap(), 0);
            }
            "owned-turn-peer" => {
                send(r#"{"kind":"fixture.start","token":"turn-token"}"#);
                assert_eq!(read_line(), "turn-token\n");
                std::process::exit(19);
            }
            "owned-ingress-peer" => {
                let mut out = io::stdout().lock();
                for seq in [1, 2] {
                    writeln!(out, "{}", json!({"kind":"fixture.input", "seq":seq})).unwrap();
                }
                out.flush().unwrap();
                drop(out);
                assert_eq!(read_line().trim_end(), "finish");
                // A lone line must still reach Lua as a one-element batch.
                send(&json!({"kind":"fixture.input", "seq":3}).to_string());
                assert_eq!(read_line().trim_end(), "done");
                std::process::exit(19);
            }
            "owned-flood-peer" => {
                let lines: u32 = args[0].parse().unwrap();
                // One flushed line at a time, so the engine sees many batches.
                for seq in 1..=lines {
                    send(&json!({"kind":"fixture.input", "seq":seq}).to_string());
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert_eq!(read_line().trim_end(), "done");
                std::process::exit(19);
            }
            "owned-mag-exit-peer" => {
                send(
                    r#"{"kind":"mag.run_result","run_id":"mag-run-finished","status":"completed","duration_ms":1,"result":{"text":"usable result"}}"#,
                );
            }
            "owned-membership-peer" => {
                assert_eq!(read_line(), "finish\n");
                std::process::exit(19);
            }
            other => panic!("unknown peer mode {other}"),
        }
    }
}
