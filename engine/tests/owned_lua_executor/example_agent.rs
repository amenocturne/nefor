use super::*;
use std::{path::{Path, PathBuf}, sync::atomic::Ordering};

pub(super) async fn example_agent_child() {
    let mut args = std::env::args().skip(2);
    let init = PathBuf::from(args.next().unwrap());
    let data_dir = DataDir::new(args.next().unwrap().into());
    let engine_executable = args.next().unwrap().into();
    let (reader, writer) = application_protocol();
    tracing_subscriber::fmt().with_writer(io::stderr).with_ansi(false).with_max_level(tracing::Level::WARN).init();
    let result = executor::run_config(
        Box::pin(reader), Box::pin(writer), init, args.collect(),
        ExecutorConfig {
            data_dir,
            engine_executable,
            append_budget: Duration::from_secs(2),
            delivery_capacity: NonZeroUsize::new(1024).unwrap(),
            shutdown_grace: Duration::from_secs(1),
        },
    ).await;
    if !matches!(result, Ok(LuaExecutorEnd::Transport(StdioEnd::Read(ReaderEnd::Eof)))) {
        eprintln!("example-agent executor: {result:?}");
        std::process::exit(25);
    }
}

pub(super) async fn example_agent() {
    tracing_subscriber::fmt().with_writer(io::stderr).with_ansi(false).with_max_level(tracing::Level::WARN).init();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let target = PathBuf::from(std::env::var_os("CARGO_TARGET_DIR").unwrap());
    let data = PathBuf::from(std::env::var_os("NEFOR_DATA_DIR").unwrap());
    let shared = Arc::new(Mutex::new(BrokerShared::new()));
    let broker = Broker::new_detached(Arc::clone(&shared));
    let (code, accepted) = broker.requested_exit_code_handle();
    let shutdown = broker.shutdown_handle();
    let mut command = argv("example-agent-child");
    command.extend([
        root.join("examples/nefor-agent/init.lua").display().to_string(),
        data.display().to_string(),
        target.join("debug/nefor").display().to_string(),
    ]);
    command.extend(std::env::args().skip(2));
    let run = broker.run_with_config_boot_inheriting_output(name("config-lua"), command, vec![], TEST_LIMIT);
    tokio::pin!(run);
    let end = match timeout(Duration::from_secs(40), &mut run).await {
        Ok(result) => result.unwrap(),
        Err(_) => {
            shutdown.shutdown(2000).await;
            panic!("example agent timed out: {:?}", run.await);
        }
    };
    assert!(matches!(end, BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
        outcome: Some(ExitOutcome::CleanExit), forced: false, ..
    })), "{end:?}");
    assert!(accepted.load(Ordering::SeqCst));
    let requested = code.load(Ordering::SeqCst);

    let state = shared.lock().unwrap();
    let bodies: Vec<_> = state.event_log.iter()
        .filter_map(|row| serde_json::from_str::<Value>(&row.payload).ok())
        .filter_map(|mut row| row.get_mut("body").map(Value::take))
        .collect();
    let once = |kind: &str| {
        let mut rows = bodies.iter().enumerate().filter(|(_, body)| body["kind"] == kind);
        let row = rows.next().unwrap_or_else(|| panic!("missing {kind}"));
        assert!(rows.next().is_none(), "duplicate {kind}");
        row
    };
    let (completed_at, completed) = once("agentic_loop.request_completed");
    let (flushed_at, flushed) = once("sessions.flush_done");
    assert!(completed_at < flushed_at);
    assert!(completed["request_id"].is_string());
    assert_eq!(completed["request_id"], flushed["request_id"]);
    for plugin in ["config-lua", "basic-tools", "git-worktree", "mag", "mock-plugin", "tool-gate"] {
        let waits: Vec<_> = bodies.iter().filter(|body| body["kind"] == "engine.plugin_process_terminated" && body["plugin"] == plugin).collect();
        assert_eq!(waits.len(), 1, "wait for {plugin}");
        assert_eq!(waits[0]["outcome"], json!({"kind":"clean_exit"}), "wait for {plugin}");
    }
    drop(state);
    std::process::exit(requested);
}

pub(super) fn application_protocol() -> (tokio::net::unix::OwnedReadHalf, tokio::net::unix::OwnedWriteHalf) {
    use std::{os::fd::AsRawFd, os::unix::net::UnixStream};

    let endpoint = UnixStream::from(io::stdin().as_fd().try_clone_to_owned().unwrap());
    endpoint.peer_addr().expect("expected private connected Unix socket on stdin");
    let null = std::fs::File::open("/dev/null").unwrap();
    // SAFETY: this explicit entry takes the socket before Lua or any native
    // child runs. The cloned endpoint is close-on-exec; fd 0 becomes EOF.
    assert_eq!(unsafe { libc::dup2(null.as_raw_fd(), libc::STDIN_FILENO) }, libc::STDIN_FILENO);
    endpoint.set_nonblocking(true).unwrap();
    tokio::net::UnixStream::from_std(endpoint).unwrap().into_split()
}

pub(super) async fn output_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let shared = Arc::new(Mutex::new(BrokerShared::new()));
    let broker = Broker::new_detached(Arc::clone(&shared));
    let (code, accepted) = broker.requested_exit_code_handle();
    let mut command = argv("example-agent-child");
    command.extend([
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/owned_lua_executor/config/output.lua").into(),
        dir.path().display().to_string(),
        "/bin/sh".into(),
    ]);
    let end = broker.run_with_config_boot_inheriting_output(name("config-lua"), command, vec![], Duration::from_secs(3)).await.unwrap();
    assert!(matches!(end, BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
        outcome: Some(ExitOutcome::CleanExit), forced: false, ..
    })), "{end:?}");
    assert!(accepted.load(Ordering::SeqCst));
    assert_eq!(code.load(Ordering::SeqCst), 17);
    assert!(!shared.lock().unwrap().event_log.iter().any(|row| row.payload.contains("boot_ready")));
    drop(dir);
    std::process::exit(17);
}
