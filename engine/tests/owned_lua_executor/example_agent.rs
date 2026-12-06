use super::*;
use std::path::PathBuf;

pub(super) async fn example_agent_child() {
    let mut args = std::env::args().skip(2);
    let init = PathBuf::from(args.next().unwrap());
    let data_dir = DataDir::new(args.next().unwrap().into());
    let engine_executable = args.next().unwrap().into();
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .init();
    let result = nefor_lua_executor::lua::executor_child::run(
        init,
        args.collect(),
        ExecutorConfig {
            data_dir,
            engine_executable,
            append_budget: Duration::from_secs(2),
            delivery_capacity: NonZeroUsize::new(1024).unwrap(),
            shutdown_grace: Duration::from_secs(1),
        },
    )
    .await;
    if !matches!(
        result,
        Ok(LuaExecutorEnd::ShutdownFinished)
    ) {
        eprintln!("example-agent executor: {result:?}");
        std::process::exit(25);
    }
}

pub(super) async fn example_agent(tui: bool) {
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .init();
    let mut args = std::env::args().skip(2);
    let init = args.next().unwrap();
    let engine = args.next().unwrap();
    let data = std::env::var("NEFOR_DATA_DIR").unwrap();
    let shared = Arc::new(Mutex::new(BrokerShared::new()));
    let mut command = argv("example-agent-child");
    command.extend([init, data, engine]);
    command.extend(args);
    let report =
        nefor::ncp::private_broker::run(Arc::clone(&shared), name("config-lua"), command, TEST_LIMIT)
            .await;
    if tui {
        eprintln!("{report:?}");
        assert_eq!(report.requested_status, Some(0));
    }
    let requested = fixture_status(&report).unwrap_or_else(|| panic!("{report:?}"));

    let state = shared.lock().unwrap();
    let bodies: Vec<_> = state
        .event_log
        .iter()
        .filter_map(|row| serde_json::from_str::<Value>(&row.payload).ok())
        .filter_map(|mut row| row.get_mut("body").map(Value::take))
        .collect();
    let once = |kind: &str| {
        let mut rows = bodies
            .iter()
            .enumerate()
            .filter(|(_, body)| body["kind"] == kind);
        let row = rows.next().unwrap_or_else(|| panic!("missing {kind}"));
        assert!(rows.next().is_none(), "duplicate {kind}");
        row
    };
    let (completed_at, completed) = once("agentic_loop.request_completed");
    assert!(completed["request_id"].is_string());
    if tui {
        // The TUI run also flushes for its own openings; the turn's completion
        // must still be followed by the flush for that same request.
        assert!(
            bodies[completed_at + 1..].iter().any(|body| body["kind"] == "sessions.flush_done"
                && body["request_id"] == completed["request_id"]),
            "no flush for the completed TUI request"
        );
    } else {
        let (flushed_at, flushed) = once("sessions.flush_done");
        assert!(completed_at < flushed_at);
        assert_eq!(completed["request_id"], flushed["request_id"]);
    }
    let plugins = [
        "config-lua",
        "basic-tools",
        "git-worktree",
        "mag",
        "mock-plugin",
        "tool-gate",
    ];
    for plugin in plugins.into_iter().chain(tui.then_some("nefor-tui")) {
        let waits: Vec<_> = bodies
            .iter()
            .filter(|body| {
                body["kind"] == "engine.plugin_process_terminated" && body["plugin"] == plugin
            })
            .collect();
        assert_eq!(waits.len(), 1, "wait for {plugin}");
        assert_eq!(
            waits[0]["outcome"],
            json!({"kind":"clean_exit"}),
            "wait for {plugin}"
        );
    }
    drop(state);
    std::process::exit(requested);
}

// Fixture-only projection; no production process-status policy here.
fn fixture_status(report: &nefor::ncp::private_broker::RunReport) -> Option<i32> {
    match &report.stop {
        Ok(BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
            host_finished: true, outcome: Some(ExitOutcome::CleanExit), forced: false, ..
        })) => report.requested_status,
        _ => None,
    }
}

pub(super) async fn output_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let shared = Arc::new(Mutex::new(BrokerShared::new()));
    let mut command = argv("example-agent-child");
    command.extend([
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/owned_lua_executor/config/output.lua").into(),
        dir.path().display().to_string(),
        "/bin/sh".into(),
    ]);
    command.extend(["".into(), "--literal=空 白".into(), "line\nnext".into()]);
    let report = nefor::ncp::private_broker::run(Arc::clone(&shared), name("config-lua"), command, Duration::from_secs(3)).await;
    assert_eq!(fixture_status(&report), Some(17), "{report:?}");
    assert!(!shared.lock().unwrap().event_log.iter().any(|row| row.payload.contains("boot_ready")));
    drop(dir);
    std::process::exit(17);
}

pub(super) async fn private_status_cases() {
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let init = dir.path().join("init.lua");
    let marker = dir.path().join("entries");
    std::fs::write(&init, r#"
local argv = nefor.runtime.argv
local marker = assert(io.open(argv[1], 'a'))
marker:write('entry\n')
marker:close()
local mode = argv[2]
function dispatch() end
local peer = mode == 'forced' and 'printf "begin\\n"; exec sleep 60' or 'printf "begin\\n"; cat >/dev/null'
nefor.plugins.spawn { name = 'status-peer', command = { '/bin/sh', '-c', peer } }
local function run_local_child()
  nefor.process.spawn { cmd = '/usr/bin/true', on_exit = function(code)
    assert(code == 0)
    os.exit(29)
  end }
end
if mode == 'local-spawn-boot' then run_local_child() end
local started = false
function invoke_from_plugin_batch()
  if mode == 'local-spawn-boot' then return end
  if mode == 'local-spawn-live' then
    if not started then
      started = true
      run_local_child()
    end
    return
  end
  if mode == 'loss' then os.exit(0) end
  nefor.engine.shutdown { code = 0, reason = 'status fixture', grace_ms = (mode == 'forced' or mode == 'timeout') and 250 or 1000 }
  if mode == 'abnormal' then os.exit(29) end
  if mode == 'absent' then os.exit(0) end
  if mode == 'timeout' then while true do end end
end
"#).unwrap();
    let command = |mode: &str| {
        let mut command = argv("example-agent-child");
        command.extend([
            init.display().to_string(), dir.path().display().to_string(),
            "/bin/sh".into(), marker.display().to_string(), mode.into(),
        ]);
        command
    };
    let argv = command("loss");
    let output = timeout(TEST_LIMIT, tokio::process::Command::new(&argv[0]).args(&argv[1..])
        .stdin(Stdio::null()).kill_on_drop(true).output()).await.unwrap().unwrap();
    assert_eq!(output.status.code(), Some(25), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("Protocol"));
    assert!(!marker.exists(), "invalid stdin ran init.lua");

    for (mode, requested, host_finished, expected_wait, forced) in [
        ("loss", None, false, ExitOutcome::CleanExit, false),
        ("local-spawn-boot", None, false, ExitOutcome::ExitCode(29), false),
        ("local-spawn-live", None, false, ExitOutcome::ExitCode(29), false),
        ("abnormal", Some(0), false, ExitOutcome::ExitCode(29), false),
        ("absent", Some(0), false, ExitOutcome::CleanExit, false),
        ("timeout", Some(0), false, ExitOutcome::Signal(libc::SIGKILL), true),
        ("forced", Some(0), true, ExitOutcome::CleanExit, true),
    ] {
        let report = timeout(TEST_LIMIT, nefor::ncp::private_broker::run(
            Arc::new(Mutex::new(BrokerShared::new())), name("config-lua"), command(mode), TEST_LIMIT,
        )).await.unwrap();
        assert_eq!(report.requested_status, requested, "{report:?}");
        assert!(matches!(&report.stop, Ok(BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
            host_finished: finished, outcome: Some(wait), forced: observed, ..
        })) if *finished == host_finished && *observed == forced && *wait == expected_wait), "{report:?}");
        use nefor_protocol::private_executor::{Drain, ExecutorWait};
        let status = report.status();
        if mode.starts_with("local-spawn-") {
            assert_eq!(status.wait, ExecutorWait::Exit(29));
            assert_eq!(status.drain, Drain::Unknown);
            assert!(!status.allows_replacement());
        } else if mode == "loss" {
            assert_eq!(status.wait, ExecutorWait::Exit(0));
            assert_eq!(status.drain, Drain::Completed);
            assert!(status.allows_replacement());
        }
        assert_eq!(fixture_status(&report), None, "{report:?}");
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "entry\n");
        std::fs::remove_file(&marker).unwrap();
        println!("ok: one config launch, with independent requested status, OS wait and drain ({mode})");
    }
}

pub(super) async fn wrapper_status_fixture() {
    use std::io::Write;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let args: Vec<_> = std::env::args().skip(2).collect();
    assert_eq!(&args[..6], &["--config", &args[1], "--data-dir", &args[3], "run", "--channel"]);
    let data = PathBuf::from(&args[3]);
    let report_path = std::env::var_os("NEFOR_PRIVATE_EXECUTOR_REPORT").unwrap();
    let mut launches = std::fs::OpenOptions::new().create(true).append(true)
        .open(data.join("launches")).unwrap();
    writeln!(launches, "{}", json!(&args[7..])).unwrap();
    let mut display = BufReader::new(tokio::net::UnixStream::connect(&args[6]).await.unwrap());
    let (text, expected) = if args[7..].starts_with(&["--resume".into(), "saved".into()]) {
        ("replacement", "quit")
    } else {
        ("original", "lose")
    };
    display.write_all(format!("{}\n", json!({"screen": text})).as_bytes()).await.unwrap();
    let mut input = String::new();
    display.read_line(&mut input).await.unwrap();
    assert_eq!(serde_json::from_str::<Value>(&input).unwrap(), json!({"input": expected}));
    let init = PathBuf::from(&args[1]).join("init.lua");
    let mut command = argv("example-agent-child");
    command.extend([init.display().to_string(), args[3].clone(), "/bin/sh".into(), expected.into()]);
    let report = nefor::ncp::private_broker::run(
        Arc::new(Mutex::new(BrokerShared::new())), name("config-lua"), command, TEST_LIMIT,
    ).await;
    let mut output = std::fs::File::create_new(report_path).unwrap();
    writeln!(output, "{}", serde_json::to_string(&report.status()).unwrap()).unwrap();
    // Deliberately different from the first executor's exit 29.
    std::process::exit(if expected == "lose" { 19 } else { 0 });
}
