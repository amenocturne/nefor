//! Explicit child activation exists only in this test executable.

#[cfg(not(unix))]
fn main() {}

#[cfg(unix)]
fn main() {
    unix::run();
}

#[cfg(unix)]
mod unix {
    use std::{
        io::{self, Write},
        num::NonZeroUsize,
        os::fd::AsFd,
        sync::{Arc, Mutex},
        time::Duration,
    };

    use nefor::ncp::{
        broker::{BrokerStopReason, ConfigBootFailure, ConfigBootRunError, ExecutorRunOutcome},
        runner::spawn_plugin,
        transport::{BoxedReader, BoxedWriter, ExitOutcome},
        Broker, BrokerOps, BrokerShared, PluginKind, PluginRegistry, PluginSpec, TerminalMode,
    };
    use nefor_lua_executor::{
        events::EventBus,
        executor_stdio::StdioEnd,
        lua::{
            bindings::{EngineOps, SendTarget},
            executor::{self, ExecutorConfig, LuaExecutorEnd},
            LuaHost,
        },
        paths::DataDir,
    };
    use nefor_protocol::{
        event_log::{LogEntry, Origin},
        frame::ReaderEnd,
        Envelope, PluginName, Timestamp,
    };
    use serde_json::{json, Value};
    use tokio::{
        io::{duplex, split, AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::{unix::pipe, UnixStream},
        time::timeout,
    };

    mod example_agent {
        include!("owned_lua_executor/example_agent.rs");
    }
    use example_agent::{example_agent, example_agent_child};

    const TEST_LIMIT: Duration = Duration::from_secs(10);

    const DRAIN_EXECUTOR_LOSS: &str = "drain-action-executor-loss";
    const DRAIN_INTERLEAVED: &str = "drain-action-interleaved";
    const DRAIN_RECEIPT_LOSS: &str = "drain-action-receipt-loss";

    const RAW_API: &str = include_str!("owned_lua_executor/raw_api.lua");

    pub(crate) fn run() {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            match std::env::args().nth(1).as_deref() {
                Some("owned-child-committed") => {
                    assert!(matches!(child(include_str!("owned_lua_executor/committed.lua"), Duration::from_secs(4)).await, LuaExecutorEnd::CallbackStopped));
                    // Fixture status only; exercise a real nonzero OS wait fact.
                    std::process::exit(23);
                }
Some("owned-child-stalled") => std::future::pending::<()>().await,
Some("owned-child-overflow") => {
    assert!(matches!(child(include_str!("owned_lua_executor/unconfirmed.lua"), Duration::from_secs(4)).await, LuaExecutorEnd::Transport(StdioEnd::DeliveryOverflow)));
}
Some("owned-child-deadline") => {
                    assert!(matches!(child(include_str!("owned_lua_executor/unconfirmed.lua"), Duration::from_millis(500)).await, LuaExecutorEnd::CallbackStopped));
                }
                Some("owned-child-eof") => {
                    assert!(matches!(child(include_str!("owned_lua_executor/unconfirmed.lua"), Duration::from_secs(4)).await, LuaExecutorEnd::Transport(StdioEnd::Read(ReaderEnd::Eof))));
                }
                Some(mode @ ("owned-child-blocked" | "owned-child-blocked-eof")) => {
                    let directory = std::env::args().nth(2).unwrap();
                    let source = format!("gate_dir = {}\n{}", json!(directory), include_str!("owned_lua_executor/blocked.lua"));
                    let end = child(&source, Duration::from_secs(4)).await;
                    if mode == "owned-child-blocked-eof" {
                        assert!(matches!(end, LuaExecutorEnd::OwnerUnresponsive(StdioEnd::Read(ReaderEnd::Eof))));
                        std::process::exit(24);
                    }
                    assert!(matches!(end, LuaExecutorEnd::CallbackStopped));
                }
                Some("owned-child-raw") => {
                    let source = format!("{RAW_API}\n{}", include_str!("owned_lua_executor/raw_child.lua"));
                    assert!(matches!(child(&source, Duration::from_secs(8)).await, LuaExecutorEnd::CallbackStopped));
                }
                Some(mode @ ("owned-child-raw-deadline" | "owned-child-raw-eof")) => {
                    let eof = mode.ends_with("eof");
                    let reason = if eof { "disconnected" } else { "deadline" };
                    let source = format!("local expected_reason = {reason:?}\n{}", include_str!("owned_lua_executor/raw_unknown.lua"));
                    let end = child(&source, if eof { Duration::from_secs(4) } else { Duration::from_millis(500) }).await;
                    if eof {
                        assert!(matches!(end, LuaExecutorEnd::Transport(StdioEnd::Read(ReaderEnd::Eof))));
                    } else {
                        assert!(matches!(end, LuaExecutorEnd::CallbackStopped));
                    }
                }
                Some("owned-delivery-peer") => {
                    let dir = std::path::PathBuf::from(std::env::args().nth(2).unwrap());
                    println!("route");
                    io::stdout().flush().unwrap();
                    let mut bytes = Vec::new();
                    io::Read::read_to_end(&mut io::stdin(), &mut bytes).unwrap();
                    assert_eq!(bytes, " Ж\0raw \nfirst\nsecond\n".as_bytes());
                    std::fs::write(dir.join("received"), bytes).unwrap();
                }
                Some("owned-subscription-peer") => {
                    println!("begin");
                    io::stdout().flush().unwrap();
                    assert_eq!(io::stdin().read_line(&mut String::new()).unwrap(), 0);
                }
                Some("owned-native-term-child") => {
                    use tokio::signal::unix::{signal, SignalKind};
                    let mut term = signal(SignalKind::terminate()).unwrap();
                    let dir = std::path::PathBuf::from(std::env::args().nth(2).unwrap());
                    println!("{}", std::process::id());
                    io::stdout().flush().unwrap();
                    // Self-expire if the parent fails the test without signaling us.
                    assert_eq!(timeout(TEST_LIMIT, term.recv()).await.unwrap(), Some(()));
                    std::fs::write(dir.join("native-received-term"), []).unwrap();
                    std::process::exit(42);
                }
                #[cfg(feature = "private-executor")]
                Some("private-session-finalization") => private_session_finalization().await,
                Some("drain-action-witness") => action_drain_witness(None).await,
                Some(mode @ (DRAIN_RECEIPT_LOSS | DRAIN_INTERLEAVED | DRAIN_EXECUTOR_LOSS)) => action_drain_witness(Some(mode)).await,
                Some("owned-drain-action-peer") => action_drain_peer().await,
                Some("owned-shutdown-peer") => {
                    let dir = std::path::PathBuf::from(std::env::args().nth(2).unwrap());
                    std::fs::write(dir.join("peer-started"), []).unwrap();
                    wait_for_marker(&dir, "request-close").await;
                    println!("request-close");
                    io::stdout().flush().unwrap();
                    assert_eq!(io::stdin().read_line(&mut String::new()).unwrap(), 0);
                    println!("post-cutoff");
                    io::stdout().flush().unwrap();
                    std::fs::write(dir.join("peer-eof"), []).unwrap();
                    wait_for_marker(&dir, "peer-exit").await;
                    std::process::exit(19);
                }
                Some("owned-turn-peer") => {
                    println!(r#"{{"type":"system","body":{{"kind":"ready","protocol_version":"0.1"}}}}"#);
                    io::stdout().flush().unwrap();
                    let mut line = String::new();
                    let stdin = io::stdin();
                    stdin.read_line(&mut line).unwrap();
                    assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["body"]["kind"], "ready_ok");
                    println!(r#"{{"type":"event","body":{{"kind":"fixture.start","token":"turn-token"}}}}"#);
                    io::stdout().flush().unwrap();
                    line.clear();
                    stdin.read_line(&mut line).unwrap();
                    assert_eq!(line, "turn-token\n");
                    std::process::exit(19);
                }
                Some("owned-ingress-peer") => {
                    println!(r#"{{"type":"system","body":{{"kind":"ready","protocol_version":"0.1"}}}}"#);
                    io::stdout().flush().unwrap();
                    let mut line = String::new();
                    let stdin = io::stdin();
                    stdin.read_line(&mut line).unwrap();
                    let ready: Value = serde_json::from_str(&line).unwrap();
                    assert_eq!(ready["body"]["kind"], "ready_ok");
                    let mut out = io::stdout().lock();
                    for seq in [1, 2] {
                        writeln!(out, "{}", json!({"type":"event", "body":{"kind":"fixture.input", "seq":seq}})).unwrap();
                    }
                    out.flush().unwrap();
                    line.clear();
                    stdin.read_line(&mut line).unwrap();
                    assert_eq!(line.trim_end(), "finish");
                    // A lone line must still reach Lua as a one-element batch.
                    println!("{}", json!({"type":"event", "body":{"kind":"fixture.input", "seq":3}}));
                    io::stdout().flush().unwrap();
                    line.clear();
                    stdin.read_line(&mut line).unwrap();
                    assert_eq!(line.trim_end(), "done");
                    std::process::exit(19);
                }
                Some("owned-flood-peer") => {
                    let lines: u32 = std::env::args().nth(2).unwrap().parse().unwrap();
                    println!(r#"{{"type":"system","body":{{"kind":"ready","protocol_version":"0.1"}}}}"#);
                    io::stdout().flush().unwrap();
                    let mut line = String::new();
                    let stdin = io::stdin();
                    stdin.read_line(&mut line).unwrap();
                    assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["body"]["kind"], "ready_ok");
                    // One flushed line at a time, so the broker sees many batches.
                    for seq in 1..=lines {
                        println!("{}", json!({"type":"event", "body":{"kind":"fixture.input", "seq":seq}}));
                        io::stdout().flush().unwrap();
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    line.clear();
                    stdin.read_line(&mut line).unwrap();
                    assert_eq!(line.trim_end(), "done");
                    std::process::exit(19);
                }
                Some("owned-mag-exit-peer") => {
                    println!(r#"{{"type":"system","body":{{"kind":"ready","protocol_version":"0.1"}}}}"#);
                    io::stdout().flush().unwrap();
                    let mut line = String::new();
                    io::stdin().read_line(&mut line).unwrap();
                    assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["body"]["kind"], "ready_ok");
                    println!(r#"{{"type":"event","from":"mag","body":{{"kind":"mag.run_result","run_id":"mag-run-finished","status":"completed","duration_ms":1,"result":{{"text":"usable result"}}}}}}"#);
                    io::stdout().flush().unwrap();
                }
                Some("owned-membership-peer") => {
                    let mut line = String::new();
                    io::stdin().read_line(&mut line).unwrap();
                    assert_eq!(line, "finish\n");
                    std::process::exit(19);
                }
                Some("output-fixture") => example_agent::output_fixture().await,
                Some("example-agent-child") => example_agent_child().await,
                Some("example-agent") => example_agent(false).await,
                Some("example-agent-tui") => example_agent(true).await,
                Some("wrapper-status-fixture") => example_agent::wrapper_status_fixture().await,
                Some("owned-config-child") => config_child().await,
                Some("owned-config-peer") => {
                    let dir = std::path::PathBuf::from(std::env::args().nth(2).unwrap());
                    let marker = std::env::args().nth(3).unwrap();
                    let mut evidence = std::fs::OpenOptions::new().write(true).create_new(true).open(dir.join(&marker)).unwrap();
                    std::io::Write::write_all(&mut evidence, b"yes").unwrap();
                    assert_eq!(std::fs::read_to_string(dir.join("configured")).unwrap(), "configured\n");
                    if marker == "launched" {
                        println!("live-input");
                        io::stdout().flush().unwrap();
                    }
                    std::io::copy(&mut io::stdin(), &mut io::sink()).unwrap();
                }
                Some("owned-config-wrong-phase") => {
                    println!("{}", nefor_protocol::PluginOutgoing::event(
                        json!({"kind": "engine.executor.append", "request_id": 1,
                               "event": {"kind": "fixture.not-live"}}).as_object().unwrap().clone()
                    ).to_line());
                    io::stdout().flush().unwrap();
                    std::future::pending::<()>().await;
                }
                _ => {
                    let output = timeout(TEST_LIMIT, tokio::process::Command::new(std::env::current_exe().unwrap())
                        .arg("output-fixture").kill_on_drop(true).output()).await.unwrap().unwrap();
                    assert_eq!(output.status.code(), Some(17), "{output:?}");
                    assert_eq!(output.stdout, b"{\"type\":\"event\",\"body\":{\"kind\":\"engine.executor.boot_ready\"}}\n lua\0\xffnative-tail");
                    assert_eq!(output.stderr, b"lua diagnostic\r\nnative diagnostic\0");
                    println!("ok: protocol-shaped Lua stdout and raw native output stayed byte-exact and outside NCP");
                    example_agent::private_status_cases().await;
                    for mode in ["fresh", "seeded", "attachment", "seed-error", "register-refused", "error", "missing", "stall", "wrong-phase"] {
                        timeout(TEST_LIMIT, config_boot(mode)).await.expect("config boot did not settle");
                        println!("ok: owned config boot ({mode})");
                    }
                    for mode in ["tail-eof", "tail-timeout"] {
                        timeout(TEST_LIMIT, missing_tail_receipt(mode)).await.expect("attachment did not settle");
                        println!("ok: {mode} leaves attachment unknown, with no retry or readiness");
                    }
                    timeout(TEST_LIMIT, real_live_subscription()).await.expect("live subscription did not settle");
                    timeout(TEST_LIMIT, real_cascade()).await.expect("handler cascade did not settle");
                    println!("ok: a handler cascade, including a late subscriber, runs to the end without more peer traffic");
                    timeout(TEST_LIMIT, timer_during_flood()).await.expect("timer flood did not settle");
                    println!("ok: a pending timer fires during a flood of the composition's own appends");
                    timeout(TEST_LIMIT, peer_flood_while_lua_is_slow()).await.expect("peer flood did not settle");
                    println!("ok: a peer that outruns a slow composition loses no line and no session");
                    timeout(TEST_LIMIT, real_mag_exit()).await.expect("MAG exit fold did not settle");
                    println!("ok: lead-workflow folds a MAG terminal before that peer's clean exit and loses authority once");
                    println!("ok: live attachment catches up identical occurrences at their canonical cutoffs");
                    for mode in ["subscription-refused", "subscription-timeout", "subscription-eof"] {
                        timeout(TEST_LIMIT, unconfirmed_live_subscription(mode)).await.expect("live attachment outcome did not settle");
                        println!("ok: {mode} did not install a handler or retry");
                    }
                    action_drain_witness(None).await;
                    timeout(TEST_LIMIT, real_shutdown()).await.expect("detached shutdown did not settle");
                    println!("ok: owned Lua requested shutdown and reaped its native child; receipt, OS waits and drain are separate");
                    timeout(TEST_LIMIT, native_cleanup_after_eof()).await.expect("detached native cleanup on EOF did not settle");
                    println!("ok: detached Lua cooperatively stops and reaps its owned native child on EOF");
                    for mode in ["shutdown-timeout", "shutdown-eof"] {
                        timeout(TEST_LIMIT, missing_shutdown_reply(mode)).await.expect("unconfirmed shutdown did not settle");
                        println!("ok: {mode} leaves shutdown unknown, with no retry");
                    }
                    timeout(TEST_LIMIT, actor_turn_parity()).await.expect("actor turn did not settle");
                    println!("ok: one admitted peer input drives the same actor, defer and native callbacks in both hosts");
                    timeout(TEST_LIMIT, real_peer_ingress()).await.expect("detached ingress did not settle");
                    println!("ok: owned peer stdout reaches the original NCP wrapper in detached Lua");
                    timeout(TEST_LIMIT, real_membership()).await.expect("detached membership did not settle");
                    println!("ok: real detached Lua sees live membership and OS exit without an embedded host");
                    timeout(TEST_LIMIT, real_directed_delivery()).await.expect("directed admission did not settle");
                    println!("ok: real Lua directed single/batch, typed refusals, exact peer bytes and no delivery rows");
                    for mode in ["delivery-controlled", "delivery-eof", "delivery-timeout"] {
                        timeout(TEST_LIMIT, controlled_directed_delivery(mode)).await.expect("controlled delivery did not settle");
                        println!("ok: {mode} correlates only actual outcomes, without retry or callback reentry");
                    }
                    timeout(TEST_LIMIT, raw_send_parity()).await.expect("raw send parity did not finish");
                    println!("ok: same embedded and detached Lua send contract, ordered rows and exact targeted bytes");
                    for eof in [false, true] {
                        timeout(TEST_LIMIT, raw_unknown(eof)).await.expect("unconfirmed raw send did not finish");
                        println!("ok: missing raw receipt (eof={eof}) raises unknown after one submission");
                    }
                    timeout(TEST_LIMIT, blocked_callback(false)).await.expect("blocked Lua prevented pipe progress");
                    println!("ok: real stdio advanced while synchronous Lua exec was blocked; callbacks ran in order after settlement");
                    timeout(TEST_LIMIT, blocked_callback(true)).await.expect("blocked Lua prevented EOF shutdown");
                    println!("ok: EOF while native Lua call is blocked exhausts owner grace and child exits");
                    timeout(TEST_LIMIT, real_broker()).await.expect("broker and Lua child did not finish");
                    println!("ok: owned Lua child, authoritative row, ordered history/live, OS status and drain");
                    timeout(TEST_LIMIT, stalled_pipe()).await.expect("stalled child was not reaped");
                    println!("ok: blocked replay pipe fails closed and actual wait reports signal");
                    for (mode, reason) in [("owned-child-deadline", "deadline"), ("owned-child-eof", "disconnected"), ("owned-child-overflow", "overflow")] {
                        timeout(TEST_LIMIT, controlled_endpoint(mode, reason)).await.expect("endpoint and Lua child did not finish");
                        println!("ok: {reason} is unknown with one submission");
                    }
                }
            }
        });
    }

    fn protocol_pipes() -> (pipe::Receiver, pipe::Sender) {
        let input = io::stdin().as_fd().try_clone_to_owned().unwrap();
        let output = io::stdout().as_fd().try_clone_to_owned().unwrap();
        let null = std::fs::File::open("/dev/null").unwrap();
        use std::os::fd::AsRawFd;
        // SAFETY: the explicit child is still single-threaded; retain the
        // private pipe handles and reserve ordinary stdio for Lua diagnostics.
        unsafe {
            assert_eq!(
                libc::dup2(null.as_raw_fd(), libc::STDIN_FILENO),
                libc::STDIN_FILENO
            );
            assert_eq!(
                libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO),
                libc::STDOUT_FILENO
            );
        }
        let reader = pipe::Receiver::from_owned_fd(input).unwrap();
        let writer = pipe::Sender::from_owned_fd(output).unwrap();
        (reader, writer)
    }

    async fn lose_drain_receipt(
        reader: pipe::Receiver,
        mut writer: pipe::Sender,
        proxy: UnixStream,
    ) -> Value {
        let (from_host, mut to_host) = proxy.into_split();
        let inbound = async {
            let mut reader = BufReader::new(reader);
            let mut line = Vec::new();
            loop {
                line.clear();
                assert_ne!(
                    reader.read_until(b'\n', &mut line).await.unwrap(),
                    0,
                    "broker EOF before settlement receipt"
                );
                assert_eq!(line.last(), Some(&b'\n'));
                let env: Value = serde_json::from_slice(&line).unwrap();
                if env["body"]["kind"] == "engine.executor.append_outcome"
                    && env["body"]["outcome"]["kind"] == "action_recorded"
                {
                    assert_eq!(env["from"], "engine");
                    // Do not deliver any bytes of the receipt. Give the real
                    // reader socket EOF while keeping the other half observable.
                    to_host.shutdown().await.unwrap();
                    return env;
                }
                to_host.write_all(&line).await.unwrap();
            }
        };
        let outbound = async {
            let mut reader = BufReader::new(from_host);
            let mut line = Vec::new();
            let mut settlement = None;
            loop {
                line.clear();
                if reader.read_until(b'\n', &mut line).await.unwrap() == 0 {
                    return settlement.expect("one settlement request");
                }
                assert_eq!(line.last(), Some(&b'\n'));
                let env: Value = serde_json::from_slice(&line).unwrap();
                match env["body"]["kind"].as_str() {
                    Some("engine.executor.action_settle") => {
                        assert!(
                            settlement.replace(env["body"].clone()).is_none(),
                            "settlement retry"
                        );
                    }
                    Some("engine.executor.shutdown_finished") => {
                        panic!("sent a clean finish without a settlement receipt")
                    }
                    _ => {}
                }
                writer.write_all(&line).await.unwrap();
            }
        };
        let (receipt, settlement) = tokio::join!(inbound, outbound);
        assert_eq!(receipt["body"]["request_id"], settlement["request_id"]);
        assert_eq!(settlement["settlement"]["record"], true);
        json!({"receipt": receipt["body"], "native_id": settlement["settlement"]["subject"]["settlement"]})
    }

    async fn config_child() {
        let mut args = std::env::args().skip(2);
        let dir = std::path::PathBuf::from(args.next().unwrap());
        let mode = args.next().unwrap();
        let expected_cwd = args.next().unwrap();
        assert_eq!(
            std::env::current_dir()
                .unwrap()
                .canonicalize()
                .unwrap()
                .display()
                .to_string(),
            expected_cwd
        );
        let init = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/owned_lua_executor/config")
            .join(if mode.starts_with("delivery-") {
                "delivery.lua"
            } else if mode.starts_with("subscription-") {
                "live_subscription.lua"
            } else if mode.starts_with("shutdown-") {
                "shutdown.lua"
            } else if mode == "drain-action-reopen" {
                "drain_reopen.lua"
            } else if mode.starts_with("drain-action-") {
                "drain_action.lua"
            } else if mode == "actor-turn" {
                "actor_turn.lua"
            } else if mode == "ingress" {
                "ingress.lua"
            } else if mode == "membership" {
                "membership.lua"
            } else if mode == "cascade" {
                "cascade.lua"
            } else if mode == "timer-flood" {
                "timer_flood.lua"
            } else if mode == "peer-flood" {
                "peer_flood.lua"
            } else if mode == "mag-exit" {
                "mag_exit.lua"
            } else {
                "init.lua"
            });
        let (reader, writer) = protocol_pipes();
        let run = |reader: BoxedReader, writer: BoxedWriter| {
            executor::run_config(
                reader,
                writer,
                init.clone(),
                vec![
                    mode.clone(),
                    dir.display().to_string(),
                    std::env::current_exe()
                        .unwrap()
                        .into_os_string()
                        .into_string()
                        .unwrap(),
                    init.parent()
                        .unwrap()
                        .canonicalize()
                        .unwrap()
                        .display()
                        .to_string(),
                ],
                ExecutorConfig {
                    data_dir: DataDir::new(dir.clone()),
                    engine_executable: "/bin/sh".into(),
                    append_budget: if matches!(
                        mode.as_str(),
                        "tail-timeout"
                            | "delivery-timeout"
                            | "shutdown-timeout"
                            | "subscription-timeout"
                    ) {
                        Duration::from_millis(500)
                    } else {
                        Duration::from_secs(2)
                    },
                    delivery_capacity: NonZeroUsize::new(8).unwrap(),
                    shutdown_grace: Duration::from_millis(250),
                },
            )
        };
        let end = if mode == DRAIN_RECEIPT_LOSS {
            let (host, proxy) = UnixStream::pair().unwrap();
            let (host_read, host_write) = host.into_split();
            let (end, evidence) = tokio::join!(
                run(Box::pin(host_read), Box::pin(host_write)),
                lose_drain_receipt(reader, writer, proxy),
            );
            std::fs::write(dir.join("lost-receipt"), evidence.to_string()).unwrap();
            assert!(
                matches!(&end, Err(error) if error.to_string().contains("action settlement not confirmed")),
                "{end:?}"
            );
            end
        } else {
            run(Box::pin(reader), Box::pin(writer)).await
        };
        match end {
            Ok(LuaExecutorEnd::Transport(StdioEnd::BootRequestDeadline))
                if mode == "tail-timeout" => {}
            Ok(LuaExecutorEnd::ShutdownFinished)
                if mode == "shutdown-real" || mode.starts_with("drain-action-") => {}
            Ok(LuaExecutorEnd::Transport(StdioEnd::Read(ReaderEnd::Eof)))
                if mode != "shutdown-real" => {}
            Err(error) => {
                if mode == "drain-action-reopen" {
                    std::fs::write(dir.join("reopen-error"), error.to_string()).unwrap();
                }
                eprintln!("{error}");
                std::process::exit(25);
            }
            other => {
                // The parent cannot see this process's stderr; leave the end for it.
                std::fs::write(dir.join("executor-end"), format!("{other:?}")).unwrap();
                panic!("unexpected config executor end: {other:?}")
            }
        }
        if matches!(mode.as_str(), "shutdown-real" | "shutdown-native-eof") {
            assert!(dir.join("native-received-term").exists());
            assert!(!dir.join("native-exit-callback").exists());
            let pid: libc::pid_t = std::fs::read_to_string(dir.join("native-pid"))
                .unwrap()
                .parse()
                .unwrap();
            assert!(pid > 0);
            let mut status = 0;
            // We are the parent. A live child returns 0; a zombie returns
            // its PID and is reaped here, which would also fail the assertion.
            assert_eq!(
                unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) },
                -1
            );
            assert_eq!(
                io::Error::last_os_error().raw_os_error(),
                Some(libc::ECHILD)
            );
        }
    }

    fn delivery_config(dir: &std::path::Path, mode: &str) -> Vec<String> {
        let mut command = argv("owned-config-child");
        command.extend([
            dir.display().to_string(),
            mode.into(),
            std::env::current_dir()
                .unwrap()
                .canonicalize()
                .unwrap()
                .display()
                .to_string(),
        ]);
        command
    }

    async fn wait_for_marker(dir: &std::path::Path, marker: &str) {
        timeout(Duration::from_secs(3), async {
            while !dir.join(marker).exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("missing marker {marker}"));
    }

    async fn real_live_subscription() {
        let shared = Arc::new(Mutex::new(BrokerShared::new()));
        let broker = Broker::new_detached(Arc::clone(&shared));
        let shutdown = broker.shutdown_handle();
        let dir = tempfile::tempdir().unwrap();
        let run = broker.run_with_config_boot(
            name("config-lua"),
            delivery_config(dir.path(), "subscription-real"),
            vec![],
            Duration::from_secs(2),
        );
        tokio::pin!(run);
        tokio::select! {
            end = &mut run => panic!("broker stopped before catch-up: {end:?}"),
            () = wait_for_marker(dir.path(), "caught-up-without-append") => {}
        }
        assert!(dir.path().join("snapshot-observed").exists());
        assert!(!dir.path().join("unexpected-handler").exists());
        {
            let state = shared.lock().unwrap();
            let rows = &state.event_log;
            assert_eq!(rows.len(), 4, "attachment appends no row");
            assert!(rows[0].historical);
            assert_eq!(rows[0].payload, rows[1].payload);
            assert_eq!(rows[1].payload, rows[3].payload);
            assert_eq!(rows[2].payload, "fence");
        }
        let (end, ()) = tokio::join!(&mut run, shutdown.shutdown(1000));
        assert!(matches!(
            end.unwrap(),
            BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                outcome: Some(ExitOutcome::CleanExit),
                forced: false,
                ..
            })
        ));
    }

    async fn real_mag_exit() {
        let shared = Arc::new(Mutex::new(BrokerShared::new()));
        let broker = Broker::new_detached(Arc::clone(&shared));
        let shutdown = broker.shutdown_handle();
        let dir = tempfile::tempdir().unwrap();
        let run = broker.run_with_config_boot(
            name("config-lua"),
            delivery_config(dir.path(), "mag-exit"),
            vec![],
            Duration::from_secs(2),
        );
        tokio::pin!(run);
        tokio::select! {
            end = &mut run => panic!("broker stopped before the MAG exit was folded: {end:?}"),
            () = wait_for_marker(dir.path(), "mag-exit-folded") => {}
        }
        let (end, ()) = tokio::join!(&mut run, shutdown.shutdown(1000));
        assert!(matches!(
            end.unwrap(),
            BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                outcome: Some(ExitOutcome::CleanExit),
                forced: false,
                ..
            })
        ));
    }

    async fn real_cascade() {
        let shared = Arc::new(Mutex::new(BrokerShared::new()));
        let broker = Broker::new_detached(Arc::clone(&shared));
        let shutdown = broker.shutdown_handle();
        let dir = tempfile::tempdir().unwrap();
        let run = broker.run_with_config_boot(
            name("config-lua"),
            delivery_config(dir.path(), "cascade"),
            vec![],
            Duration::from_secs(2),
        );
        tokio::pin!(run);
        tokio::select! {
            end = &mut run => panic!("broker stopped before the cascade ended: {end:?}"),
            () = wait_for_marker(dir.path(), "cascade-done") => {}
        }
        {
            let state = shared.lock().unwrap();
            let cascade = state
                .event_log
                .iter()
                .filter(|row| row.payload.contains("test.cascade"))
                .count();
            // Seq 7 comes only from the late subscriber catching up on test.start.
            assert_eq!(cascade, 20);
        }
        let (end, ()) = tokio::join!(&mut run, shutdown.shutdown(1000));
        assert!(matches!(
            end.unwrap(),
            BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                outcome: Some(ExitOutcome::CleanExit),
                forced: false,
                ..
            })
        ));
    }

    // A native timer must get a turn while the composition keeps appending and
    // folding its own rows; otherwise every grace timer and timeout starves.
    async fn timer_during_flood() {
        let shared = Arc::new(Mutex::new(BrokerShared::new()));
        let broker = Broker::new_detached(Arc::clone(&shared));
        let shutdown = broker.shutdown_handle();
        let dir = tempfile::tempdir().unwrap();
        let run = broker.run_with_config_boot(
            name("config-lua"),
            delivery_config(dir.path(), "timer-flood"),
            vec![],
            Duration::from_secs(2),
        );
        tokio::pin!(run);
        let fired = dir.path().join("timer-fired");
        let ended = dir.path().join("flood-ended");
        tokio::select! {
            end = &mut run => panic!("broker stopped during the flood: {end:?}"),
            () = async {
                while !fired.exists() && !ended.exists() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            } => {}
        }
        assert!(
            !ended.exists() && fired.exists(),
            "the 20 ms timer waited for the whole 3000-row flood"
        );
        let (end, ()) = tokio::join!(&mut run, shutdown.shutdown(1000));
        end.unwrap();
    }

    async fn peer_flood_while_lua_is_slow() {
        let shared = Arc::new(Mutex::new(BrokerShared::new()));
        let broker = Broker::new_detached(Arc::clone(&shared));
        let shutdown = broker.shutdown_handle();
        let dir = tempfile::tempdir().unwrap();
        let run = broker.run_with_config_boot(
            name("config-lua"),
            delivery_config(dir.path(), "peer-flood"),
            vec![],
            Duration::from_secs(2),
        );
        tokio::pin!(run);
        let complete = dir.path().join("flood-complete");
        tokio::select! {
            end = &mut run => panic!(
                "broker stopped during the peer flood: {end:?}; executor end: {:?}",
                std::fs::read_to_string(dir.path().join("executor-end"))
            ),
            () = async {
                while !complete.exists() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            } => {}
        }
        assert_eq!(std::fs::read_to_string(&complete).unwrap(), "400");
        let (end, ()) = tokio::join!(&mut run, shutdown.shutdown(1000));
        assert!(
            matches!(
                end.unwrap(),
                BrokerStopReason::ExecutorEnded(ExecutorRunOutcome { forced: false, .. })
            ),
            "the executor did not end cleanly after the flood"
        );
    }

    async fn unconfirmed_live_subscription(mode: &str) {
        let dir = tempfile::tempdir().unwrap();
        let transport = spawn_plugin(&PluginSpec {
            name: name("controlled-subscription"),
            terminal: TerminalMode::Detached,
            kind: PluginKind::Command(delivery_config(dir.path(), mode)),
        })
        .unwrap();
        let _terminate = transport.terminate;
        let mut reads = BufReader::new(transport.reader).lines();
        let mut writer = transport.writer;
        let ready: Value =
            serde_json::from_str(&reads.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(ready["body"], json!({"kind": "engine.executor.boot_ready"}));
        let acceptance = envelope(
            PluginName::engine(),
            json!({"kind": "engine.executor.boot_accepted"}),
        );
        let marker = log_delivery(json!({"phase": "snapshot_end", "through": 0}));
        let live = |position, payload| {
            log_delivery(json!({"phase": "live", "position": position,
            "row": {"ts": Timestamp::now().to_iso8601(), "origin": "step", "payload": payload}}))
        };
        let trigger = live(1, "register");
        writer
            .write_all(format!("{acceptance}\n{marker}\n{trigger}\n").as_bytes())
            .await
            .unwrap();
        let request: Value =
            serde_json::from_str(&reads.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(
            request["body"],
            json!({"kind": "engine.executor.log_tail", "request_id": 1})
        );
        let response = |origin, request_id, admission| {
            envelope(
                origin,
                json!({
                    "kind": "engine.executor.log_tail_outcome", "request_id": request_id, "admission": admission
                }),
            )
        };
        for (origin, request_id) in [(PluginName::engine(), 2), (name("ordinary-peer"), 1)] {
            let wrong = response(
                origin,
                request_id,
                json!({"status": "attached", "through": 1}),
            );
            writer
                .write_all(format!("{wrong}\n").as_bytes())
                .await
                .unwrap();
        }
        if mode == "subscription-refused" {
            let refused = response(
                PluginName::engine(),
                1,
                json!({"status": "invalid_request"}),
            );
            writer
                .write_all(format!("{refused}\n").as_bytes())
                .await
                .unwrap();
        }
        if mode != "subscription-eof" {
            wait_for_marker(dir.path(), "settled").await;
            // Even a matching success after settlement must not install a handler.
            let late = response(
                PluginName::engine(),
                1,
                json!({"status": "attached", "through": 1}),
            );
            let later = live(2, "later");
            writer
                .write_all(format!("{late}\n{later}\n").as_bytes())
                .await
                .unwrap();
            wait_for_marker(dir.path(), "later-dispatched").await;
        }
        drop(writer);
        assert_eq!(
            reads.next_line().await.unwrap(),
            None,
            "no retry or fallback append"
        );
        assert_eq!(transport.exit.unwrap().await, ExitOutcome::CleanExit);
        assert!(dir.path().join("settled").exists());
        assert!(!dir.path().join("unexpected-handler").exists());
    }

    async fn action_drain_peer() {
        let mut args = std::env::args().skip(2);
        let dir = std::path::PathBuf::from(args.next().unwrap());
        let mode = args.next().unwrap();
        let stdin = io::stdin();
        let read = || {
            let mut line = String::new();
            stdin.read_line(&mut line).unwrap();
            line
        };
        let send = |body: Value| {
            println!("{}", json!({"type":"event", "body":body}));
            io::stdout().flush().unwrap();
        };
        println!(r#"{{"type":"system","body":{{"kind":"ready","protocol_version":"0.1"}}}}"#);
        io::stdout().flush().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&read()).unwrap()["body"]["kind"],
            "ready_ok"
        );
        if mode == "exit-between" {
            wait_for_marker(&dir, "release-exit-between").await;
            return;
        }
        send(json!({"kind":"basic-tools.hello"}));
        if mode == "drain-action-reopen" {
            // Read through actual shutdown EOF; an invocation is evidence even
            // if it would fail before producing a second effect.
            let mut trace = String::new();
            loop {
                let line = read();
                if line.is_empty() {
                    break;
                }
                trace.push_str(&line);
            }
            std::fs::write(dir.join("reopen-peer-trace"), trace).unwrap();
            return;
        }
        let request: Value = serde_json::from_str(&read()).unwrap();
        let body = &request["body"];
        assert_eq!(body["kind"], "basic-tools.capability.invoke");
        assert_eq!(body["capability"], "write_file");
        let id = body["id"].as_str().filter(|id| !id.is_empty()).unwrap();
        std::fs::write(dir.join("peer-invocation"), request.to_string()).unwrap();
        let path = dir.join("effect");
        assert_eq!(body["args"]["path"], path.to_str().unwrap());
        assert_eq!(body["args"]["new_string"], "written");
        let second = if mode == DRAIN_INTERLEAVED {
            let request: Value = serde_json::from_str(&read()).unwrap();
            let body = &request["body"];
            assert_eq!(body["kind"], "basic-tools.capability.invoke");
            assert_eq!(body["capability"], "write_file");
            assert_eq!(
                body["args"]["path"],
                dir.join("effect-second").to_str().unwrap()
            );
            assert_eq!(body["args"]["new_string"], "written");
            Some(body["id"].as_str().unwrap().to_owned())
        } else {
            None
        };
        if !matches!(mode.as_str(), "drain-action-live" | DRAIN_EXECUTOR_LOSS) {
            send(json!({"kind":"fixture.action_received"}));
            assert!(read().is_empty(), "another dispatch before shutdown EOF");
        }
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .unwrap()
            .write_all(b"written")
            .unwrap();
        if mode == DRAIN_EXECUTOR_LOSS {
            // The real executor exits only after the accepted effect. Withhold
            // the terminal permanently, but allow the peer to drain normally.
            send(json!({"kind":"fixture.action_received"}));
            assert!(read().is_empty(), "another dispatch after executor loss");
            std::process::exit(19);
        }
        // The first reply matching the registration settles, as on the live
        // path; the engine does not validate its shape.
        if mode == "drain-action-invalid" {
            send(json!({"kind":"capability.result", "id":id, "output":"bad", "error":"also bad"}));
            send(
                json!({"kind":"capability.result", "id":id, "caller":"fixture-caller", "output":"bad"}),
            );
            send(
                json!({"kind":"capability.result", "id":"native-action-99999", "output":"unregistered"}),
            );
            send(json!({"kind":"capability.stream", "id":id, "stream":"stdout", "text":"stray"}));
        }
        if mode == "drain-action-deadline" {
            std::fs::write(dir.join("reply-written"), id).unwrap();
            std::future::pending::<()>().await;
        }
        if mode != "drain-action-invalid" {
            send(json!({"kind":"capability.result", "id":id, "output":"written"}));
        }
        if mode == "drain-action-claim" {
            send(json!({"kind":"capability.result", "id":id, "error":"duplicate"}));
        }
        if mode == "drain-action-live" {
            assert!(read().is_empty(), "another dispatch before shutdown EOF");
        }
        std::fs::write(dir.join("reply-written"), id).unwrap();
        if let Some(second) = second {
            wait_for_marker(&dir, "release-second").await;
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dir.join("effect-second"))
                .unwrap()
                .write_all(b"written")
                .unwrap();
            send(json!({"kind":"capability.result", "id":second, "output":"written"}));
        }
        // Exit is deliberately separate from final stdout.
        wait_for_marker(&dir, "peer-exit").await;
        std::process::exit(19);
    }

    #[cfg(feature = "private-executor")]
    async fn private_session_finalization() {
        use nefor::ncp::private_broker;
        use nefor_protocol::private_executor::{Drain, ExecutorWait, Persistence};
        use std::path::Path;

        for mode in [
            "no-work",
            "empty",
            "never-open",
            "pending",
            "deadline",
            "receipt-stall",
            "unconfirmed",
            "invalid-body",
        ] {
            let root = tempfile::tempdir().unwrap();
            let root_path = root.path().canonicalize().unwrap();
            std::fs::write(
                root_path.join("init.lua"),
                include_str!("owned_lua_executor/private_session_finalize.lua"),
            )
            .unwrap();
            let path = |value: &Path| value.to_str().unwrap().to_owned();
            let command = vec![
                path(
                    &Path::new(env!("CARGO_BIN_EXE_nefor-engine"))
                        .with_file_name("nefor-lua-executor")
                        .canonicalize()
                        .unwrap(),
                ),
                "--private-executor-child-v1".into(),
                nefor_launch::version::PRIVATE_REVISION.into(),
                path(
                    &Path::new(env!("CARGO_BIN_EXE_nefor-engine"))
                        .canonicalize()
                        .unwrap(),
                ),
                path(&root_path),
                path(&root_path),
                "--".into(),
                mode.into(),
                path(&root_path),
                path(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../lua")),
                path(&std::env::current_exe().unwrap()),
            ];
            let shared = Arc::new(Mutex::new(BrokerShared::new()));
            let running = private_broker::run(
                Arc::clone(&shared),
                name("config-lua"),
                command,
                Duration::from_secs(3),
            );
            tokio::pin!(running);
            let report = timeout(TEST_LIMIT, async {
                if mode == "pending" {
                    tokio::select! {
                        report = &mut running => panic!("broker stopped before terminal: {report:?}"),
                        () = wait_for_marker(&root_path, "reply-written") => {},
                    }
                                        tokio::select! {
                        report = &mut running => panic!("broker stopped before held peer exited: {report:?}"),
                        () = async {
                            wait_for_marker(&root_path, "settled").await;
                            loop {
                                if shared.lock().unwrap().event_log.iter().any(|entry| entry.payload.contains("sessions.session_end")) {
                                    break;
                                }
                                tokio::time::sleep(Duration::from_millis(5)).await;
                            }
                        } => {},
                    }
                    std::fs::write(root_path.join("peer-exit"), []).unwrap();
                }
                running.await
            }).await.unwrap();
            let status = report.status();
            let no_journal = matches!(mode, "empty" | "never-open");
            let expected_clean = matches!(mode, "no-work" | "pending") || no_journal;
            let has_end = matches!(mode, "no-work" | "pending" | "unconfirmed");
            let persistence = match mode {
                "no-work" | "pending" => Persistence::ConfirmedSynced,
                "empty" | "never-open" => Persistence::ConfirmedNoJournal,
                _ => Persistence::RequestedUnconfirmed,
            };
            assert_eq!(status.persistence, persistence, "{mode}: {report:?}");
            assert_eq!(status.selected_status, Some(0), "{mode}: {report:?}");
            assert_eq!(status.host_finished, expected_clean, "{mode}: {report:?}");
            assert_eq!(
                status.confirmed_shutdown(),
                expected_clean.then_some(0),
                "{mode}: {report:?}"
            );
            if expected_clean {
                assert_eq!(status.wait, ExecutorWait::Exit(0));
                assert_eq!(status.drain, Drain::Completed);
            }
            let journal: Vec<_> = std::fs::read_dir(&root_path)
                .unwrap()
                .map(Result::unwrap)
                .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "jsonl"))
                .collect();
            assert_eq!(journal.len(), usize::from(!no_journal), "{mode}");
            if no_journal {
                assert!(
                    !shared
                        .lock()
                        .unwrap()
                        .event_log
                        .iter()
                        .any(|entry| { entry.payload.contains("sessions.session_end") }),
                    "{mode}"
                );
                println!("private session finalization: {mode} passed");
                continue;
            }
            let text = std::fs::read_to_string(journal[0].path()).unwrap();
            let persisted: Vec<Value> = text
                .lines()
                .skip(1)
                .map(|row| {
                    let value: Value = serde_json::from_str(row).unwrap();
                    serde_json::from_str(value["payload"].as_str().unwrap()).unwrap()
                })
                .collect();
            let rows = shared.lock().unwrap();
            let live = rows
                .event_log
                .iter()
                .filter_map(|row| serde_json::from_str::<Value>(&row.payload).ok());
            let start = persisted
                .iter()
                .find(|env| env["body"]["kind"] == "sessions.session_start")
                .unwrap();
            for observed in [persisted.to_vec(), live.collect()] {
                let ends: Vec<_> = observed
                    .iter()
                    .enumerate()
                    .filter(|(_, env)| env["body"]["kind"] == "sessions.session_end")
                    .collect();
                let result: Vec<_> = observed
                    .iter()
                    .enumerate()
                    .filter(|(_, env)| env["body"]["kind"] == "action.result")
                    .collect();
                assert_eq!(ends.len(), usize::from(has_end), "{mode}");
                assert_eq!(
                    result.len(),
                    usize::from(matches!(mode, "pending" | "receipt-stall")),
                    "{mode}"
                );
                if let Some((index, end)) = ends.first() {
                    assert_eq!(end["from"], "sessions", "{mode}");
                    let end = serde_json::to_value(end).unwrap();
                    let start = serde_json::to_value(start).unwrap();
                    assert_eq!(end["body"]["session_id"], start["body"]["session_id"]);
                    assert_eq!(end["body"]["producer_id"], start["body"]["producer_id"]);
                    if let Some((settled, _)) = result.first() {
                        assert!(settled < index, "{mode}");
                    }
                }
            }
            if mode == "pending" {
                assert_eq!(
                    std::fs::read_to_string(root_path.join("effect")).unwrap(),
                    "written"
                );
            }
            if mode == "receipt-stall" {
                assert!(root_path.join("settled").exists());
            }
            if mode == "unconfirmed" {
                assert!(root_path.join("sync-withheld").exists());
            }
            assert!(!root_path.join("ordinary-after-cutoff").exists(), "{mode}");
            println!("private session finalization: {mode} passed");
        }
    }

    async fn action_drain_witness(selected: Option<&str>) {
        for mode in [
            DRAIN_EXECUTOR_LOSS,
            "drain-action-live",
            "drain-action-cutoff",
            "drain-action-claim",
            "drain-action-post-sync-error",
            DRAIN_RECEIPT_LOSS,
            DRAIN_INTERLEAVED,
            "drain-action-invalid",
            "drain-action-gap",
            "drain-action-callback-error",
            "drain-action-deadline",
        ]
        .into_iter()
        .filter(|mode| selected.is_none_or(|selected| selected == *mode))
        {
            timeout(TEST_LIMIT, async {
                let shared = Arc::new(Mutex::new(BrokerShared::new()));
                let broker = Broker::new_detached(Arc::clone(&shared));
                let dir = tempfile::tempdir().unwrap();
                let run = broker.run_with_config_boot(
                    name("config-lua"),
                    delivery_config(dir.path(), mode),
                    vec![],
                    Duration::from_secs(2),
                );
                tokio::pin!(run);
                let claim = dir.path().join("terminal-claims");
                if mode != DRAIN_EXECUTOR_LOSS {
                    tokio::select! {
                        result = &mut run => panic!("run stopped before mock peer release: {result:?}"),
                        () = wait_for_marker(dir.path(), "reply-written") => {}
                    }
                    assert_eq!(
                        std::fs::read_to_string(dir.path().join("effect")).unwrap(),
                        "written"
                    );
                    if mode == "drain-action-claim" {
                        tokio::select! {
                            result = &mut run => panic!("run stopped before private Actions claim: {result:?}"),
                            () = wait_for_marker(dir.path(), "terminal-receipt") => {}
                        }
                    }
                    if mode == "drain-action-claim" {
                        let journal = std::fs::read_dir(dir.path()).unwrap()
                            .map(|entry| entry.unwrap().path())
                            .find(|path| path.extension().is_some_and(|ext| ext == "jsonl")).unwrap();
                        let text = std::fs::read_to_string(journal).unwrap();
                        assert_eq!(text.matches("action.result").count(), 1, "receipt callback follows the Sessions sync, before peer release");
                    }
                    if mode == "drain-action-gap" {
                        tokio::select! {
                            result = &mut run => panic!("run stopped before gap was installed: {result:?}"),
                            () = wait_for_marker(dir.path(), "terminal-claims") => {}
                        }
                        shared.lock().unwrap().event_log.push(LogEntry {
                            historical: false,
                            origin: Origin::Step,
                            target: None,
                            ts: Timestamp::now().to_iso8601(),
                            payload: r#"{"type":"event","from":"fixture","body":{"kind":"fixture.missed"}}"#.into(),
                        });
                        std::fs::write(dir.path().join("gap-installed"), []).unwrap();
                    }
                    if mode == DRAIN_INTERLEAVED {
                        tokio::select! {
                            result = &mut run => panic!("run stopped before first receipt: {result:?}"),
                            () = wait_for_marker(dir.path(), "terminal-receipt") => {}
                        }
                        std::fs::write(dir.path().join("release-exit-between"), []).unwrap();
                        tokio::select! {
                            result = &mut run => panic!("run stopped before interstitial exit: {result:?}"),
                            () = async {
                                loop {
                                    if shared.lock().unwrap().event_log.iter().any(|row| {
                                        let env: Value = serde_json::from_str(&row.payload).unwrap();
                                        env["body"]["kind"] == "engine.plugin_process_terminated"
                                            && env["body"]["plugin"] == "exit-between"
                                    }) { break; }
                                    tokio::task::yield_now().await;
                                }
                            } => {}
                        }
                        std::fs::write(dir.path().join("release-second"), []).unwrap();
                        tokio::select! {
                            result = &mut run => panic!("run stopped before second receipt: {result:?}"),
                            () = async {
                                while std::fs::read_to_string(dir.path().join("terminal-receipt")).unwrap().lines().count() != 2 {
                                    tokio::task::yield_now().await;
                                }
                            } => {}
                        }
                    }
                    std::fs::write(dir.path().join("peer-exit"), []).unwrap();
                }
                let stop = run.await.unwrap();
                let BrokerStopReason::ExecutorEnded(outcome) = stop else { panic!("{stop:?}"); };
                let should_finish = !matches!(mode, DRAIN_EXECUTOR_LOSS | "drain-action-post-sync-error" | DRAIN_RECEIPT_LOSS | "drain-action-gap" | "drain-action-callback-error" | "drain-action-deadline");
                assert_eq!(outcome.host_finished, should_finish, "{mode}: {outcome:?}");
                if mode == DRAIN_EXECUTOR_LOSS {
                    use nefor::ncp::private_broker::RunReport;
                    use nefor_protocol::private_executor::{Drain, ExecutorWait, Persistence, Settlement};
                    assert!(!dir.path().join("reply-written").exists());
                    let report = RunReport {
                        requested_status: None,
                        stop: Ok(BrokerStopReason::ExecutorEnded(outcome.clone())),
                    }.status();
                    assert_eq!(report.wait, ExecutorWait::Exit(29));
                    assert_eq!(report.drain, Drain::Completed);
                    assert_eq!(report.settlement, Settlement::Unresolved);
                    assert_eq!(report.persistence, Persistence::NotRequested);
                    assert_eq!(report.confirmed_shutdown(), None);
                    assert!(report.allows_replacement());
                }
                if mode == "drain-action-deadline" {
                    assert!(outcome.forced);
                }
                if should_finish {
                    assert_eq!(outcome.outcome, Some(ExitOutcome::CleanExit));
                    assert!(!outcome.forced);
                }
                if matches!(mode, "drain-action-claim" | "drain-action-invalid" | "drain-action-post-sync-error" | DRAIN_RECEIPT_LOSS) {
                    let native = std::fs::read_to_string(dir.path().join("reply-written")).unwrap();
                    assert_eq!(std::fs::read_to_string(claim).unwrap(), format!("{native}\n"));
                } else if mode != DRAIN_INTERLEAVED {
                    assert_eq!(claim.exists(), matches!(mode, "drain-action-gap" | "drain-action-callback-error"));
                }
                // Snapshot the log so no guard is held across the reopen below.
                let event_log = shared.lock().unwrap().event_log.clone();
                let events: Vec<Value> = event_log
                    .iter()
                    .map(|row| serde_json::from_str(&row.payload).unwrap())
                    .collect();
                let results: Vec<_> = events
                    .iter()
                    .filter(|env| env["body"]["kind"] == "action.result")
                    .collect();
                let journal = std::fs::read_dir(dir.path())
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .find(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
                    .expect("a real session journal was opened");
                let journal_path = journal.clone();
                let journal_text = std::fs::read_to_string(&journal).unwrap();
                let mut lines = journal_text.lines();
                let header: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
                assert_eq!(header["_session"], true);
                let journal: Vec<Value> = lines
                    .map(|line| {
                        let row: Value = serde_json::from_str(line).unwrap();
                        serde_json::from_str(row["payload"].as_str().unwrap()).unwrap()
                    })
                    .collect();
                assert!(journal
                    .iter()
                    .any(|env| env["body"]["kind"] == "action.request"));
                let saved: Vec<_> = journal
                    .iter()
                    .filter(|env| env["body"]["kind"] == "action.result")
                    .collect();
                if mode == "drain-action-claim" {
                    let position: usize = std::fs::read_to_string(dir.path().join("terminal-receipt"))
                        .unwrap().trim().parse().unwrap();
                    assert_eq!(results.len(), 1);
                    assert_eq!(results[0], &events[position - 1]);
                    assert_eq!(*results[0], json!({"type":"event", "from":"actions",
                        "ts":results[0]["ts"], "body":{"kind":"action.result", "caller":"fixture-caller",
                       "id":"write-once", "output":"written"}}));
                    assert_eq!(saved, results);
                    assert!(!dir.path().join("ordinary-result").exists());
                } else if mode == "drain-action-invalid" {
                    // Recorded exactly as the live Actions path would settle it.
                    assert_eq!(results.len(), 1);
                    assert_eq!(*results[0], json!({"type":"event", "from":"actions",
                        "ts":results[0]["ts"], "body":{"kind":"action.result", "caller":"fixture-caller",
                       "id":"write-once", "output":"bad", "error":"also bad"}}));
                    assert_eq!(saved, results);
                } else if mode == DRAIN_INTERLEAVED {
                    let positions: Vec<usize> = std::fs::read_to_string(dir.path().join("terminal-receipt"))
                        .unwrap().lines().map(|line| line.parse().unwrap()).collect();
                    let [first, second] = positions[..] else { panic!("two receipts expected") };
                    assert_eq!(second, first + 2);
                    let expected = &events[first - 1..second];
                    assert_eq!(expected[1]["body"]["kind"], "engine.plugin_process_terminated");
                    assert_eq!(expected[1]["body"]["plugin"], "exit-between");
                    for (result, id) in [(&expected[0], "write-once"), (&expected[2], "write-second")] {
                        assert_eq!(*result, json!({"type":"event", "from":"actions", "ts":result["ts"],
                            "body":{"kind":"action.result", "caller":"fixture-caller", "id":id, "output":"written"}}));
                    }
                    assert_eq!(results, [&expected[0], &expected[2]]);
                    assert_eq!(saved, results);
                    let journal_rows: Vec<Value> = journal_text.lines().skip(1)
                        .map(|line| serde_json::from_str(line).unwrap()).collect();
                    let expected_rows: Vec<Value> = event_log[first - 1..second].iter()
                        .map(|row| serde_json::to_value(row).unwrap()).collect();
                    assert!(journal_rows.ends_with(&expected_rows));
                    assert!(!dir.path().join("ordinary-result").exists());
                    assert!(!dir.path().join("ordinary-exit").exists());
                    assert_eq!(std::fs::read(dir.path().join("effect-second")).unwrap(), b"written");
                } else if mode == "drain-action-post-sync-error" {
                    assert_eq!(outcome.outcome, Some(ExitOutcome::ExitCode(25)));
                    assert!(!outcome.forced);
                    assert_eq!(results.len(), 1);
                    assert_eq!(saved, results);
                    assert!(!dir.path().join("terminal-receipt").exists());
                    assert!(!dir.path().join("ordinary-result").exists());
                } else if mode == DRAIN_RECEIPT_LOSS {
                    assert_eq!(outcome.outcome, Some(ExitOutcome::ExitCode(25)));
                    assert!(!outcome.forced);
                    let lost: Value = serde_json::from_slice(&std::fs::read(dir.path().join("lost-receipt")).unwrap()).unwrap();
                    assert_eq!(lost["native_id"], std::fs::read_to_string(dir.path().join("reply-written")).unwrap());
                    let recorded = &lost["receipt"]["outcome"];
                    let range = &recorded["range"];
                    let position = usize::try_from(range["through"].as_u64().unwrap()).unwrap();
                    assert_eq!(range["rows"].as_array().unwrap().last().unwrap()["entry"], serde_json::to_value(&event_log[position - 1]).unwrap());
                    assert_eq!(results, [&events[position - 1]]);
                    assert_eq!(*results[0], json!({"type":"event", "from":"actions",
                        "ts":results[0]["ts"], "body":{"kind":"action.result", "caller":"fixture-caller",
                       "id":"write-once", "output":"written"}}));
                    assert!(saved.is_empty());
                    assert!(!dir.path().join("terminal-receipt").exists());
                    assert!(!dir.path().join("ordinary-result").exists());
                    println!("ok: socket EOF withheld settlement receipt at broker position {position}: {}", results[0]);
                } else if mode == "drain-action-gap" {
                    assert_eq!(results.len(), 1, "the broker receipt precedes journal gap detection");
                    assert!(saved.is_empty());
                    assert!(!dir.path().join("terminal-receipt").exists());
                } else {
                    assert_eq!(saved, results);
                }
                if mode == "drain-action-live" {
                    assert_eq!(results.len(), 1);
                    assert_eq!(results[0]["body"]["output"], "written");
                } else if !matches!(mode, "drain-action-claim" | "drain-action-invalid" | "drain-action-post-sync-error" | DRAIN_RECEIPT_LOSS | DRAIN_INTERLEAVED | "drain-action-gap") {
                    assert!(
                        results.is_empty(),
                        "an unconfirmed action must not acquire a result from shutdown or OS wait"
                    );
                }
                assert!(mode == "drain-action-deadline" || events.iter().any(|env| {
                    env["body"]["kind"] == "engine.plugin_process_terminated"
                        && env["body"]["plugin"] == "basic-tools"
                        && env["body"]["outcome"] == json!({"kind":"exit_code", "code":19})
                }));
                println!(
                    "ok: {mode}: {} broker results, {} session results; {outcome:?}",
                    results.len(), saved.len()
                );
                let result_payloads = if matches!(mode, "drain-action-claim" | "drain-action-post-sync-error" | DRAIN_INTERLEAVED) {
                    event_log.iter().filter(|row| {
                        serde_json::from_str::<Value>(&row.payload).unwrap()["body"]["kind"] == "action.result"
                    }).map(|row| row.payload.clone()).collect()
                } else {
                    Vec::new()
                };
                if matches!(mode, DRAIN_EXECUTOR_LOSS | "drain-action-claim" | "drain-action-post-sync-error" | DRAIN_RECEIPT_LOSS | DRAIN_INTERLEAVED | "drain-action-gap" | "drain-action-deadline") {
                    reopen_action_journal(dir.path(), &journal_path, &journal_text, result_payloads).await;
                }

            })
            .await
            .unwrap();
        }
    }

    async fn reopen_action_journal(
        dir: &std::path::Path,
        journal: &std::path::Path,
        text: &str,
        results: Vec<String>,
    ) {
        let reopen = dir.join("reopen");
        let root = reopen.join("journal");
        std::fs::create_dir_all(&root).unwrap();
        let copied = root.join(journal.file_name().unwrap());
        std::fs::copy(journal, &copied).unwrap();
        assert_eq!(std::fs::read(&copied).unwrap(), text.as_bytes());
        // Selection supplies only the ordinary session ID; no result, broker
        // snapshot, effect file or receipt is copied into the session root.
        std::fs::write(
            reopen.join("selection"),
            journal.file_stem().unwrap().as_encoded_bytes(),
        )
        .unwrap();
        let original_effect = dir.join("effect");
        let invocation = std::fs::read(dir.join("peer-invocation")).unwrap();
        let shared = Arc::new(Mutex::new(BrokerShared::new()));
        let broker = Broker::new_detached(Arc::clone(&shared));
        let stop = broker
            .run_with_config_boot(
                name("config-lua"),
                delivery_config(&reopen, "drain-action-reopen"),
                vec![],
                Duration::from_secs(2),
            )
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "strict reopen: {error:?}; child: {:?}",
                    std::fs::read_to_string(reopen.join("reopen-error"))
                )
            });
        let BrokerStopReason::ExecutorEnded(outcome) = stop else {
            panic!("{stop:?}");
        };
        assert!(
            outcome.host_finished
                && !outcome.forced
                && outcome.outcome == Some(ExitOutcome::CleanExit),
            "strict reopen: {outcome:?}"
        );
        let saved: Vec<Value> = text
            .lines()
            .skip(1)
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let expected_requests: Vec<_> = saved
            .iter()
            .map(|row| row["payload"].as_str().unwrap())
            .filter(|payload| {
                serde_json::from_str::<Value>(payload).unwrap()["body"]["kind"] == "action.request"
            })
            .map(|payload| json!({"payload":payload,"historical":true}))
            .collect();
        let evidence: Value =
            serde_json::from_slice(&std::fs::read(reopen.join("reopened")).unwrap()).unwrap();
        assert_eq!(evidence["replayed"], saved.len());
        assert_eq!(evidence["requests"], json!(expected_requests));
        let expected_results: Vec<_> = results
            .iter()
            .map(|payload| json!({"payload":payload,"historical":true}))
            .collect();
        if !results.is_empty() {
            assert_eq!(evidence["results"], json!(expected_results));
        } else {
            assert!(evidence.get("results").is_none());
        }
        let state = shared.lock().unwrap();
        for (row, saved) in state.event_log.iter().zip(&saved) {
            assert!(row.historical);
            assert_eq!(row.payload, saved["payload"].as_str().unwrap());
        }
        assert_eq!(
            state.event_log.iter().filter(|row| row.historical).count(),
            saved.len()
        );
        for row in state.event_log.iter().skip(saved.len()) {
            let env: Value = serde_json::from_str(&row.payload).unwrap();
            assert!(
                !matches!(
                    env["body"]["kind"].as_str(),
                    Some("action.request" | "action.result" | "engine.actor_handler_failed")
                ),
                "unexpected live row  {env}"
            );
        }
        assert_eq!(
            std::fs::read(reopen.join("reopen-peer-trace")).unwrap(),
            b""
        );
        assert_eq!(
            std::fs::read(dir.join("peer-invocation")).unwrap(),
            invocation
        );
        assert_eq!(std::fs::read(original_effect).unwrap(), b"written");
        assert!(!reopen.join("effect").exists());
        assert_eq!(std::fs::read(journal).unwrap(), text.as_bytes());
        let reopened_bytes = std::fs::read(copied).unwrap();
        assert!(
            reopened_bytes.starts_with(text.as_bytes()),
            "reopen changed saved bytes"
        );
        println!("ok: strict journal-only reopen: {} historical rows, {} action results, zero new peer invocations; saved bytes unchanged", saved.len(), expected_results.len());
    }

    async fn real_shutdown() {
        use std::sync::atomic::Ordering;
        let shared = Arc::new(Mutex::new(BrokerShared::new()));
        let broker = Broker::new_detached(Arc::clone(&shared));
        let (code, accepted) = broker.requested_exit_code_handle();
        let dir = tempfile::tempdir().unwrap();
        let run = broker.run_with_config_boot(
            name("config-lua"),
            delivery_config(dir.path(), "shutdown-real"),
            vec![],
            Duration::from_secs(2),
        );
        tokio::pin!(run);
        let while_peer_is_alive = async {
            wait_for_marker(dir.path(), "peer-started").await;
            wait_for_marker(dir.path(), "native-pid").await;
            assert!(!accepted.load(Ordering::SeqCst));
            assert!(shared.lock().unwrap().event_log.is_empty());
            std::fs::write(dir.path().join("request-close"), []).unwrap();
            wait_for_marker(dir.path(), "accepted").await;
            wait_for_marker(dir.path(), "peer-eof").await;
            wait_for_marker(dir.path(), "shutdown-hook").await;
            wait_for_marker(dir.path(), "native-received-term").await;
            assert!(accepted.load(Ordering::SeqCst));
            assert_eq!(code.load(Ordering::SeqCst), 37);
            let state = shared.lock().unwrap();
            assert_eq!(state.event_log[0].payload, "fixture.before_shutdown");
            assert!(state.event_log.iter().skip(1).all(|row| {
                let env: Value = serde_json::from_str(&row.payload).unwrap();
                env["body"]["kind"] == "engine.plugin_process_terminated"
                    && env["body"]["plugin"] == "config-lua"
            }));
        };
        tokio::select! {
            end = &mut run => panic!("broker finished before the peer was released: {end:?}"),
            () = while_peer_is_alive => {}
        }
        std::fs::write(dir.path().join("peer-exit"), []).unwrap();
        assert!(matches!(
            run.await.unwrap(),
            BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                outcome: Some(ExitOutcome::CleanExit),
                host_finished: true,
                forced: false,
                ..
            })
        ));
        assert!(!dir.path().join("unexpected-deferred").exists());
        assert!(!dir.path().join("unexpected-ingress").exists());
        let state = shared.lock().unwrap();
        assert_eq!(
            state.event_log.len(),
            3,
            "only the confirmed effect and two OS waits"
        );
        let peer = state.event_log[1..]
            .iter()
            .map(|row| serde_json::from_str::<Value>(&row.payload).unwrap())
            .find(|env| env["body"]["plugin"] == "shutdown-peer")
            .unwrap();
        assert_eq!(
            peer["body"]["outcome"],
            json!({"kind": "exit_code", "code": 19})
        );
    }

    async fn native_cleanup_after_eof() {
        let dir = tempfile::tempdir().unwrap();
        let transport = spawn_plugin(&PluginSpec {
            name: name("controlled-native-cleanup"),
            terminal: TerminalMode::Detached,
            kind: PluginKind::Command(delivery_config(dir.path(), "shutdown-native-eof")),
        })
        .unwrap();
        let _terminate = transport.terminate;
        let mut reads = BufReader::new(transport.reader).lines();
        let mut writer = transport.writer;
        let registration: Value =
            serde_json::from_str(&reads.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(
            registration["body"],
            json!({
                "kind": "engine.executor.local_spawn", "request_id": 1,
            })
        );
        assert!(!dir.path().join("native-pid").exists());
        let ack = envelope(
            PluginName::engine(),
            json!({
                "kind": "engine.executor.local_spawn_ack", "request_id": 1,
            }),
        );
        writer
            .write_all(format!("{ack}\n").as_bytes())
            .await
            .unwrap();
        let ready: Value =
            serde_json::from_str(&reads.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(ready["body"], json!({"kind": "engine.executor.boot_ready"}));
        let acceptance = envelope(
            PluginName::engine(),
            json!({"kind": "engine.executor.boot_accepted"}),
        );
        let marker = log_delivery(json!({"phase": "snapshot_end", "through": 0}));
        writer
            .write_all(format!("{acceptance}\n{marker}\n").as_bytes())
            .await
            .unwrap();
        // Lua only writes the PID after the exact child has installed its
        // SIGTERM handler and emitted readiness through its own stdout.
        wait_for_marker(dir.path(), "native-pid").await;
        assert!(!dir.path().join("native-received-term").exists());
        drop(writer);
        assert_eq!(reads.next_line().await.unwrap(), None);
        assert_eq!(transport.exit.unwrap().await, ExitOutcome::CleanExit);
    }

    async fn missing_shutdown_reply(mode: &str) {
        let dir = tempfile::tempdir().unwrap();
        let transport = spawn_plugin(&PluginSpec {
            name: name("controlled-shutdown"),
            terminal: TerminalMode::Detached,
            kind: PluginKind::Command(delivery_config(dir.path(), mode)),
        })
        .unwrap();
        let _terminate = transport.terminate;
        let mut reads = BufReader::new(transport.reader).lines();
        let mut writer = transport.writer;
        let ready: Value =
            serde_json::from_str(&reads.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(ready["body"], json!({"kind": "engine.executor.boot_ready"}));
        let acceptance = envelope(
            PluginName::engine(),
            json!({"kind": "engine.executor.boot_accepted"}),
        );
        let marker = log_delivery(json!({"phase": "snapshot_end", "through": 0}));
        let trigger = log_delivery(json!({"phase": "live", "position": 1,
            "row": {"ts": Timestamp::now().to_iso8601(), "origin": "step", "payload": "request-close"}}));
        writer
            .write_all(format!("{acceptance}\n{marker}\n{trigger}\n").as_bytes())
            .await
            .unwrap();
        let request: Value =
            serde_json::from_str(&reads.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(
            request["body"],
            json!({"kind": "engine.executor.shutdown", "request_id": 1,
            "code": 37, "reason": "fixture requested close", "grace_ms": 1800})
        );
        for (origin, request_id) in [(PluginName::engine(), 2), (name("ordinary-peer"), 1)] {
            let unrelated = envelope(
                origin,
                json!({"kind": "engine.executor.shutdown_outcome",
                "request_id": request_id, "admission": "accepted"}),
            );
            writer
                .write_all(format!("{unrelated}\n").as_bytes())
                .await
                .unwrap();
        }
        if mode == "shutdown-timeout" {
            wait_for_marker(dir.path(), "unknown").await;
        }
        drop(writer);
        assert_eq!(
            reads.next_line().await.unwrap(),
            None,
            "no retry or fallback append"
        );
        assert_eq!(transport.exit.unwrap().await, ExitOutcome::CleanExit);
        assert!(
            dir.path().join("unknown").exists(),
            "Lua saw unknown rather than acceptance"
        );
    }

    async fn actor_turn_parity() {
        let embedded = actor_turn(false).await;
        let detached = actor_turn(true).await;
        assert_eq!(embedded, detached);
    }

    async fn actor_turn(detached: bool) -> Vec<Value> {
        let dir = tempfile::tempdir().unwrap();
        let shared = Arc::new(Mutex::new(BrokerShared::new()));
        let stop = if detached {
            let broker = Broker::new_detached(Arc::clone(&shared));
            let shutdown = broker.shutdown_handle();
            let until_peer_exit = async {
                loop {
                    if shared.lock().unwrap().event_log.iter().any(|row| {
                        serde_json::from_str::<Value>(&row.payload).is_ok_and(|env| {
                            env["body"]["kind"] == "engine.plugin_process_terminated"
                                && env["body"]["plugin"] == "turn-peer"
                        })
                    }) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                shutdown.shutdown(1000).await;
            };
            let run = broker.run_with_config_boot(
                name("config-lua"),
                delivery_config(dir.path(), "actor-turn"),
                vec![],
                Duration::from_secs(2),
            );
            tokio::pin!(run);
            tokio::select! {
                end = &mut run => panic!("actor turn stopped before peer exit: {end:?}"),
                () = until_peer_exit => {}
            }
            run.await.unwrap()
        } else {
            let plugins = Arc::new(Mutex::new(PluginRegistry::new()));
            let mut host = LuaHost::new(
                Arc::new(EventBus::new()),
                Arc::clone(&plugins),
                Arc::new(BrokerOps::new(Arc::clone(&shared))),
                DataDir::new(dir.path().into()),
            )
            .unwrap();
            host.set_runtime_options(&[
                "actor-turn".into(),
                dir.path().display().to_string(),
                std::env::current_exe().unwrap().display().to_string(),
            ]);
            host.load_init(
                &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/owned_lua_executor/config/actor_turn.lua"),
            )
            .await
            .unwrap();
            host.cache_dispatch().unwrap();
            let mut broker = Broker::new(Arc::clone(&shared), host);
            let specs = plugins.lock().unwrap().drain();
            assert_eq!(specs.len(), 1);
            broker.attach_transport(spawn_plugin(&specs[0]).unwrap(), specs[0].name.clone());
            broker.run().await
        };
        if detached {
            assert!(
                matches!(
                    stop,
                    BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                        outcome: Some(ExitOutcome::CleanExit),
                        forced: false,
                        ..
                    })
                ),
                "{stop:?}"
            );
        } else {
            assert!(matches!(stop, BrokerStopReason::AllPluginsGone), "{stop:?}");
        }
        let state = shared.lock().unwrap();
        let rows = &state.event_log;
        assert_eq!(rows.len(), if detached { 7 } else { 6 }, "{rows:?}");
        let kinds = [
            "fixture.admitted",
            "fixture.deferred",
            "fixture.stdout",
            "fixture.stderr",
            "fixture.finished",
        ];
        for (row, kind) in rows.iter().zip(kinds) {
            let env: Value = serde_json::from_str(&row.payload).unwrap();
            assert_eq!(row.origin, Origin::Step);
            assert_eq!(row.target, None);
            assert!(!row.historical);
            assert_eq!(env["body"], json!({"kind":kind,"token":"turn-token"}));
        }
        let exit: Value = serde_json::from_str(&rows[kinds.len()].payload).unwrap();
        assert_eq!(exit["body"]["kind"], "engine.plugin_process_terminated");
        assert_eq!(exit["body"]["plugin"], "turn-peer");
        assert_eq!(
            exit["body"]["outcome"],
            json!({"kind":"exit_code", "code":19})
        );
        rows[..kinds.len()]
            .iter()
            .map(|row| serde_json::from_str(&row.payload).unwrap())
            .collect()
    }

    async fn real_peer_ingress() {
        let shared = Arc::new(Mutex::new(BrokerShared::new()));
        shared.lock().unwrap().event_log.push(LogEntry {
            origin: Origin::Step,
            ts: Timestamp::now().to_iso8601(),
            payload: json!({"type":"event", "from":"ingress-peer", "body":{"kind":"fixture.input", "seq":0}}).to_string(),
            historical: true,
            target: None,
        });
        let broker = Broker::new_detached(Arc::clone(&shared));
        let dir = tempfile::tempdir().unwrap();
        let shutdown = broker.shutdown_handle();
        let run = broker.run_with_config_boot(
            name("config-lua"),
            delivery_config(dir.path(), "ingress"),
            vec![],
            Duration::from_secs(2),
        );
        tokio::pin!(run);
        let peer_exit = async {
            loop {
                let observed = shared.lock().unwrap().event_log.iter().any(|row| {
                    row.origin == Origin::Plugin(PluginName::engine())
                        && serde_json::from_str::<Value>(&row.payload)
                            .is_ok_and(|env| env["body"]["plugin"] == "ingress-peer")
                });
                if observed {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            shutdown.shutdown(1000).await;
        };
        tokio::select! {
            end = &mut run => panic!("broker stopped before witness: {end:?}"),
            () = peer_exit => {}
        }
        assert!(matches!(
            run.await.unwrap(),
            BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                outcome: Some(ExitOutcome::CleanExit),
                forced: false,
                ..
            })
        ));
        let state = shared.lock().unwrap();
        let rows = &state.event_log;
        assert_eq!(
            rows.len(),
            6,
            "raw ingress and directed replies are not logged: {rows:?}"
        );
        assert_eq!(
            rows[1..4]
                .iter()
                .map(|row| row.payload.as_str())
                .collect::<Vec<_>>(),
            ["effect-1", "effect-2", "deferred"]
        );
        let exit: Value = serde_json::from_str(&rows[4].payload).unwrap();
        assert_eq!(exit["body"]["kind"], "engine.plugin_process_terminated");
        assert_eq!(exit["body"]["plugin"], "ingress-peer");
        assert_eq!(
            exit["body"]["outcome"],
            json!({"kind":"exit_code", "code":19})
        );
    }

    async fn real_membership() {
        let shared = Arc::new(Mutex::new(BrokerShared::new()));
        let broker = Broker::new_detached(Arc::clone(&shared));
        let ops = BrokerOps::new(Arc::clone(&shared));
        ops.send(SendTarget::Broadcast, "membership-start".into())
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let shutdown = broker.shutdown_handle();
        let run = broker.run_with_config_boot(
            name("config-lua"),
            delivery_config(dir.path(), "membership"),
            vec![],
            Duration::from_secs(2),
        );
        tokio::pin!(run);
        tokio::select! {
            end = &mut run => panic!("broker stopped before witness: {end:?}"),
            done = timeout(Duration::from_secs(5), async {
                loop {
                    if shared
                        .lock()
                        .unwrap()
                        .event_log
                        .iter()
                        .any(|row| row.payload == "membership-done")
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                shutdown.shutdown(1000).await;
            }) => assert!(done.is_ok(), "membership stalled with {:?}", shared.lock().unwrap().event_log)
        }
        let end = run.await;
        assert!(matches!(
            end.unwrap(),
            BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                outcome: Some(ExitOutcome::CleanExit),
                forced: false,
                ..
            })
        ));
        let state = shared.lock().unwrap();
        assert_eq!(state.event_log.len(), 5);
        assert_eq!(state.event_log[3].payload, "membership-done");
    }

    async fn real_directed_delivery() {
        let (shared, _, broker) = fixture_broker(
            r#"
            function dispatch(log) end
            function invoke_from_plugin(source, line)
                assert(source == 'delivery-peer')
                assert(line == 'route')
                nefor.engine.send(line)
            end
        "#,
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let shutdown = broker.shutdown_handle();
        let (end, ()) = tokio::join!(
            broker.run_with_config_boot(
                name("config-lua"),
                delivery_config(dir.path(), "delivery-real"),
                vec![],
                Duration::from_secs(2)
            ),
            async {
                loop {
                    if shared
                        .lock()
                        .unwrap()
                        .event_log
                        .iter()
                        .any(|row| row.payload == "delivery-done")
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                shutdown.shutdown(1000).await;
            }
        );
        assert!(matches!(
            end.unwrap(),
            BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                outcome: Some(ExitOutcome::CleanExit),
                forced: false,
                ..
            })
        ));
        assert_eq!(
            std::fs::read(dir.path().join("received")).unwrap(),
            " Ж\0raw \nfirst\nsecond\n".as_bytes()
        );
        let state = shared.lock().unwrap();
        let payloads: Vec<_> = state
            .event_log
            .iter()
            .filter(|row| !row.payload.contains("engine.plugin_process_terminated"))
            .map(|row| row.payload.as_str())
            .collect();
        assert_eq!(payloads, ["route", "delivery-done"]);
    }

    async fn controlled_directed_delivery(mode: &str) {
        let dir = tempfile::tempdir().unwrap();
        let transport = spawn_plugin(&PluginSpec {
            name: name("controlled-delivery"),
            terminal: TerminalMode::Detached,
            kind: PluginKind::Command(delivery_config(dir.path(), mode)),
        })
        .unwrap();
        let _terminate = transport.terminate;
        let mut reads = BufReader::new(transport.reader).lines();
        let mut writer = transport.writer;
        let ready: Value =
            serde_json::from_str(&reads.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(ready["body"], json!({"kind": "engine.executor.boot_ready"}));
        let acceptance = envelope(
            PluginName::engine(),
            json!({"kind": "engine.executor.boot_accepted"}),
        );
        let marker = log_delivery(json!({"phase": "snapshot_end", "through": 0}));
        let row = |position, payload| {
            log_delivery(json!({"phase": "live", "position": position,
            "row": {"ts": Timestamp::now().to_iso8601(), "origin": "step", "payload": payload}}))
        };
        writer
            .write_all(format!("{acceptance}\n{marker}\n{}\n", row(1, "route")).as_bytes())
            .await
            .unwrap();
        let request: Value =
            serde_json::from_str(&reads.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(
            request["body"],
            json!({"kind": "engine.executor.deliver", "request_id": 1,
            "target": "delivery-peer", "delivery": {"mode": "single", "payload": "one"}})
        );
        if mode != "delivery-eof" {
            let response = |from, request_id| {
                envelope(
                    from,
                    json!({"kind": "engine.executor.delivery_outcome",
                "request_id": request_id, "admission": {"status": "delivered"}}),
                )
            };
            let wrong_id = response(PluginName::engine(), 2);
            let wrong_origin = response(name("ordinary-peer"), 1);
            writer
                .write_all(format!("{wrong_id}\n{wrong_origin}\n").as_bytes())
                .await
                .unwrap();
            if mode == "delivery-controlled" {
                writer
                    .write_all(
                        format!(
                            "{}\n{}\n",
                            row(2, "queued"),
                            response(PluginName::engine(), 1)
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
            }
            let expected = if mode == "delivery-controlled" {
                "ordered"
            } else {
                "unknown"
            };
            while !dir.path().join(expected).exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        drop(writer);
        assert_eq!(
            reads.next_line().await.unwrap(),
            None,
            "no second submission"
        );
        assert_eq!(transport.exit.unwrap().await, ExitOutcome::CleanExit);
        assert!(dir
            .path()
            .join(if mode == "delivery-controlled" {
                "ordered"
            } else {
                "unknown"
            })
            .exists());
    }

    async fn missing_tail_receipt(mode: &str) {
        let dir = tempfile::tempdir().unwrap();
        let mut command = argv("owned-config-child");
        command.extend([
            dir.path().display().to_string(),
            mode.into(),
            std::env::current_dir()
                .unwrap()
                .canonicalize()
                .unwrap()
                .display()
                .to_string(),
        ]);
        let transport = spawn_plugin(&PluginSpec {
            name: name("controlled-config"),
            terminal: TerminalMode::Detached,
            kind: PluginKind::Command(command),
        })
        .unwrap();
        let _terminate = transport.terminate;
        let mut reads = BufReader::new(transport.reader).lines();
        let mut writer = Some(transport.writer);
        let request: Value =
            serde_json::from_str(&reads.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(
            request["body"],
            json!({"kind": "engine.executor.log_tail", "request_id": 1})
        );
        if mode == "tail-eof" {
            drop(writer.take());
        }
        assert_eq!(reads.next_line().await.unwrap(), None, "no retry or ready");
        assert_eq!(transport.exit.unwrap().await, ExitOutcome::CleanExit);
        assert!(dir.path().join("tail-unknown").exists());
        assert!(!dir.path().join("unexpected-handler").exists());
    }

    const BEFORE: &str = r#"{"body":{"kind":"fixture.before"}}"#;
    const AFTER: &str = r#"{"body":{"kind":"fixture.after"}}"#;

    async fn config_boot(mode: &str) {
        let (shared, ops, broker) = fixture_broker(
            r#"
            function dispatch(log) end
            function invoke_from_plugin(source, line)
                assert(source == 'config-input')
                nefor.engine.send(line)
            end
        "#,
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let directory = dir.path().display().to_string();
        let mut executor = argv(if mode == "wrong-phase" {
            "owned-config-wrong-phase"
        } else {
            "owned-config-child"
        });
        executor.extend([
            directory.clone(),
            mode.into(),
            std::env::current_dir()
                .unwrap()
                .canonicalize()
                .unwrap()
                .display()
                .to_string(),
        ]);
        let peers = vec![PluginSpec {
            name: name("caller-peer"),
            terminal: TerminalMode::Detached,
            kind: PluginKind::Command({
                let mut command = argv("owned-config-peer");
                command.extend([directory, "caller-launched".into()]);
                command
            }),
        }];
        let shutdown = broker.shutdown_handle();
        let run = broker.run_with_config_boot(
            name("config-lua"),
            executor,
            peers,
            Duration::from_secs(2),
        );
        if matches!(mode, "fresh" | "seeded" | "attachment") {
            let witness = async {
                if mode == "attachment" {
                    for (marker, release, payload, position) in [
                        ("seeded", "published-before", BEFORE, 2),
                        ("attached", "published-after", AFTER, 3),
                    ] {
                        while !dir.path().join(marker).exists() {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                        for marker in ["launched", "caller-launched", "second-launched"] {
                            assert!(!dir.path().join(marker).exists());
                        }
                        assert_eq!(
                            ops.send(SendTarget::Broadcast, payload.into()).unwrap(),
                            position
                        );
                        std::fs::write(dir.path().join(release), "").unwrap();
                    }
                }
                loop {
                    if shared
                        .lock()
                        .unwrap()
                        .event_log
                        .iter()
                        .any(|r| r.payload == "live-effect")
                        && dir.path().join("caller-launched").exists()
                        && dir.path().join("second-launched").exists()
                        && (mode != "attachment" || dir.path().join("attachment-order").exists())
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                shutdown.shutdown(1000).await;
            };
            let (end, ()) = tokio::try_join!(run, async {
                witness.await;
                Ok(())
            })
            .unwrap();
            assert!(matches!(
                end,
                BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                    outcome: Some(ExitOutcome::CleanExit),
                    forced: false,
                    ..
                })
            ));
            assert!(dir.path().join("launched").exists());
            let state = shared.lock().unwrap();
            let payloads: Vec<_> = state
                .event_log
                .iter()
                .take_while(|r| !r.payload.contains("engine.plugin_process_terminated"))
                .map(|r| r.payload.as_str())
                .collect();
            let expected = if mode == "attachment" {
                assert_eq!(
                    std::fs::read_to_string(dir.path().join("attachment-order")).unwrap(),
                    format!(
                        concat!(
                            "fold:1:true:true\n",
                            "fold:2:true:false\nevent:fixture.before:true\nentry:{}:true\n",
                            "fold:3:false:false\nevent:fixture.after:false\nentry:{}:true\n",
                            "dispatch:live-input\nfold:4:false:false\nentry:live-input:false\n",
                            "dispatch:live-effect\nfold:5:false:false\nentry:live-effect:false\n",
                        ),
                        BEFORE, AFTER
                    )
                );
                assert!(!dir.path().join("unexpected-handler").exists());
                vec![
                    r#"{"body":{"kind":"fixture.saved"}}"#,
                    BEFORE,
                    AFTER,
                    "live-input",
                    "live-effect",
                ]
            } else if mode == "seeded" {
                vec!["saved", "live-input", "live-effect"]
            } else {
                vec!["boot-effect", "live-input", "live-effect"]
            };
            assert_eq!(payloads, expected);
        } else {
            let Err(ConfigBootRunError::Boot(error)) = run.await else {
                panic!("expected boot failure");
            };
            match mode {
                "stall" => {
                    assert_eq!(error.reason, ConfigBootFailure::Deadline);
                    assert_eq!(error.outcome, Some(ExitOutcome::Signal(libc::SIGKILL)));
                }
                "wrong-phase" => {
                    assert_eq!(error.reason, ConfigBootFailure::WrongFrame);
                    assert_eq!(error.outcome, Some(ExitOutcome::Signal(libc::SIGKILL)));
                }
                _ => {
                    assert_eq!(error.reason, ConfigBootFailure::Disconnected);
                    assert_eq!(error.outcome, Some(ExitOutcome::ExitCode(25)));
                }
            }
            for marker in ["launched", "caller-launched", "second-launched"] {
                assert!(!dir.path().join(marker).exists());
            }
            let state = shared.lock().unwrap();
            if mode == "seed-error" {
                // The seed result confirms a real operation, not a transaction
                // deferred until boot acceptance. Failed init admits no peers.
                let [row] = state.event_log.as_slice() else {
                    panic!("expected one seed row");
                };
                assert_eq!(row.payload, "saved");
                assert!(row.historical);
            } else if mode == "error" {
                let [row] = state.event_log.as_slice() else {
                    panic!("expected one confirmed boot append");
                };
                assert_eq!(row.payload, "boot-effect");
                assert_eq!(row.target.as_ref().unwrap().as_str(), "fixture-target");
                assert!(!row.historical);
            } else {
                assert!(state.event_log.is_empty());
            }
        }
        if mode != "wrong-phase" {
            assert_eq!(
                std::fs::read_to_string(dir.path().join("configured")).unwrap(),
                "configured\n"
            );
        }
    }

    async fn child(source: &str, budget: Duration) -> LuaExecutorEnd {
        // Unlike Tokio's blocking stdio adapters, a quiet pipe here is
        // pollable and cannot keep the child runtime alive on teardown.
        let reader =
            pipe::Receiver::from_owned_fd(io::stdin().as_fd().try_clone_to_owned().unwrap())
                .unwrap();
        let writer =
            pipe::Sender::from_owned_fd(io::stdout().as_fd().try_clone_to_owned().unwrap())
                .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let source = format!(
            "{}\n{source}",
            include_str!("../../executor/tests/fixtures/local_surface.lua")
        );
        executor::run(
            Box::pin(reader),
            Box::pin(writer),
            "owned-executor.lua",
            &source,
            ExecutorConfig {
                data_dir: DataDir::new(dir.path().into()),
                // A fixture identity deliberately distinct from the Lua child's executable.
                engine_executable: "/bin/sh".into(),
                append_budget: budget,
                delivery_capacity: NonZeroUsize::new(8).unwrap(),
                shutdown_grace: Duration::from_secs(1),
            },
        )
        .await
        .unwrap()
    }

    fn name(value: &str) -> PluginName {
        PluginName::new(value).unwrap()
    }

    fn argv(mode: &str) -> Vec<String> {
        vec![
            std::env::current_exe()
                .unwrap()
                .into_os_string()
                .into_string()
                .unwrap(),
            mode.into(),
        ]
    }

    fn envelope(from: PluginName, event: Value) -> String {
        Envelope::event(from, Timestamp::now(), event.as_object().unwrap().clone()).to_line()
    }

    async fn fixture_broker(source: &str) -> (Arc<Mutex<BrokerShared>>, Arc<BrokerOps>, Broker) {
        let shared = Arc::new(Mutex::new(BrokerShared::new()));
        let ops = Arc::new(BrokerOps::new(Arc::clone(&shared)));
        let dir = tempfile::tempdir().unwrap();
        let mut host = LuaHost::new(
            Arc::new(EventBus::new()),
            Arc::new(Mutex::new(PluginRegistry::new())),
            ops.clone(),
            DataDir::new(dir.path().into()),
        )
        .unwrap();
        host.exec_str("broker-fixture.lua", source).unwrap();
        host.cache_dispatch().unwrap();
        let broker = Broker::new(Arc::clone(&shared), host);
        (shared, ops, broker)
    }

    async fn raw_send_parity() {
        let routing = r#"
            local next_row = 1
            function dispatch(log)
                for i = next_row, #log do
                    local row = log[i]
                    if row.target then nefor.engine.deliver(row.target, row.payload) end
                end
                next_row = #log + 1
            end
        "#;
        let (embedded, _, _) = fixture_broker(&format!(
            "{RAW_API}\n{routing}\nnefor.engine.send('replay')\nsends()"
        ))
        .await;
        let (detached, ops, mut broker) = fixture_broker(routing).await;
        ops.seed_log(vec![LogEntry {
            ts: Timestamp::now().to_iso8601(),
            historical: true,
            origin: Origin::Step,
            target: None,
            payload: "replay".into(),
        }])
        .unwrap();
        let (peer, engine) = duplex(4096);
        let (reader, writer) = split(engine);
        broker.attach_transport(
            nefor::ncp::transport::Transport {
                reader: Box::pin(reader),
                writer: Box::pin(writer),
                stderr: None,
                exit: None,
                terminate: None,
            },
            name("peer"),
        );
        let connection = broker
            .declare_lua_executor_with_replay(name("raw-worker"), argv("owned-child-raw"))
            .unwrap();
        let (reader, mut writer) = split(peer);
        let witness = async {
            let mut reader = BufReader::new(reader).lines();
            assert_eq!(
                reader.next_line().await.unwrap().as_deref(),
                Some("  {\"raw\": \"ø\"}  \0tail")
            );
            assert_eq!(
                reader.next_line().await.unwrap(),
                None,
                "no second delivery"
            );
            writer.shutdown().await.unwrap();
        };
        let (end, ()) = tokio::join!(broker.run(), witness);
        assert_eq!(
            end,
            BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                local_spawn_unproven: false,
                connection,
                host_finished: false,
                persistence: nefor_protocol::private_executor::Persistence::NotRequested,
                settlement: nefor_protocol::private_executor::Settlement::NoOutstanding,
                outcome: Some(ExitOutcome::CleanExit),
                forced: false,
                #[cfg(feature = "private-broker")]
                classifier_wait_unconfirmed: false,
            })
        );
        let embedded = embedded.lock().unwrap();
        let detached = detached.lock().unwrap();
        assert_eq!(embedded.event_log.len(), 5);
        let appends: Vec<_> = detached
            .event_log
            .iter()
            .filter(|row| row.origin == Origin::Step)
            .collect();
        assert_eq!(
            appends.len(),
            5,
            "no rejected, historical or receipt duplicates"
        );
        for (index, (detached, embedded)) in
            appends.into_iter().zip(&embedded.event_log).enumerate()
        {
            assert_eq!(detached.payload, embedded.payload);
            assert_eq!(detached.target, embedded.target);
            assert_eq!(detached.historical, index == 0);
        }
    }

    async fn raw_unknown(eof: bool) {
        let spec = PluginSpec {
            name: name("controlled-raw"),
            terminal: TerminalMode::Detached,
            kind: PluginKind::Command(argv(if eof {
                "owned-child-raw-eof"
            } else {
                "owned-child-raw-deadline"
            })),
        };
        let transport = spawn_plugin(&spec).unwrap();
        let _terminate = transport.terminate;
        let mut reads = BufReader::new(transport.reader).lines();
        let mut writer = Some(transport.writer);
        let marker = log_delivery(json!({"phase": "snapshot_end", "through": 0}));
        writer
            .as_mut()
            .unwrap()
            .write_all(format!("{marker}\n").as_bytes())
            .await
            .unwrap();
        let request: Value =
            serde_json::from_str(&reads.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(
            request["body"],
            json!({
                "kind": "engine.executor.append", "request_id": 1,
                "raw": {"payload": "exact  bytes", "target": "peer"}
            })
        );
        if eof {
            drop(writer.take());
        }
        assert_eq!(reads.next_line().await.unwrap(), None, "no retry");
        assert_eq!(transport.exit.unwrap().await, ExitOutcome::CleanExit);
    }

    async fn real_broker() {
        let (shared, ops, mut broker) = fixture_broker(
            r#"
        function dispatch(log) end
        function invoke_from_plugin(source, line)
            assert(source == 'mock-input')
            nefor.engine.send(line)
        end
    "#,
        )
        .await;
        let executor = name("lua-worker");
        let prior = LogEntry {
            ts: Timestamp::now().to_iso8601(),
            historical: true,
            origin: Origin::Plugin(name("mock-input")),
            target: Some(name("saved-target")),
            payload: envelope(
                PluginName::engine(),
                json!({"kind": "fixture.input", "delta": 5}),
            ),
        };
        ops.seed_log(vec![prior]).unwrap();
        let (peer, engine) = duplex(4096);
        let (reader, writer) = split(engine);
        broker.attach_transport(
            nefor::ncp::transport::Transport {
                reader: Box::pin(reader),
                writer: Box::pin(writer),
                stderr: None,
                exit: None,
                terminate: None,
            },
            name("mock-input"),
        );
        let connection = broker
            .declare_lua_executor_with_replay(executor.clone(), argv("owned-child-committed"))
            .unwrap();
        assert!(ops.deliver(executor.clone(), "legacy data".into()).is_err());
        let (peer_reader, mut peer_writer) = split(peer);
        let mock = async {
            let live = envelope(
                PluginName::engine(),
                json!({"kind": "fixture.input", "delta": 7}),
            );
            peer_writer
                .write_all(format!("{live}\n").as_bytes())
                .await
                .unwrap();
            let mut reader = BufReader::new(peer_reader).lines();
            assert_eq!(reader.next_line().await.unwrap(), None);
            peer_writer.shutdown().await.unwrap();
        };
        let (end, ()) = tokio::join!(broker.run(), mock);

        assert_eq!(
            end,
            BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                local_spawn_unproven: false,
                connection,
                host_finished: false,
                persistence: nefor_protocol::private_executor::Persistence::NotRequested,
                settlement: nefor_protocol::private_executor::Settlement::NoOutstanding,
                outcome: Some(ExitOutcome::ExitCode(23)),
                forced: false,
                #[cfg(feature = "private-broker")]
                classifier_wait_unconfirmed: false,
            })
        );
        let state = shared.lock().unwrap();
        assert_eq!(
            state
                .event_log
                .iter()
                .take_while(|row| !row.payload.contains("engine.plugin_process_terminated"))
                .count(),
            3,
            "append or replay recorded more than once"
        );
        assert!(state.event_log[0].historical);
        assert!(!state.event_log[2].historical);
        let result: Value = serde_json::from_str(&state.event_log[2].payload).unwrap();
        assert_eq!(result["from"], executor.as_str());
        assert_eq!(
            result["body"],
            json!({"kind": "fixture.total", "total": 12})
        );
    }

    async fn stalled_pipe() {
        let (shared, ops, mut broker) = fixture_broker(
            r#"
        function dispatch(log)
            for _, row in ipairs(log) do
                if row.payload:find('"write_deadline"', 1, true) then
                    nefor.engine.deliver('survivor', 'cutoff')
                end
            end
        end
        function invoke_from_plugin(source, line) nefor.engine.send(line) end
    "#,
        )
        .await;
        ops.seed_log(vec![LogEntry {
            ts: Timestamp::now().to_iso8601(),
            historical: true,
            origin: Origin::Step,
            target: None,
            payload: "x".repeat(1024 * 1024),
        }])
        .unwrap();
        let (peer, engine) = duplex(4096);
        let (reader, writer) = split(engine);
        broker.attach_transport(
            nefor::ncp::transport::Transport {
                reader: Box::pin(reader),
                writer: Box::pin(writer),
                stderr: None,
                exit: None,
                terminate: None,
            },
            name("survivor"),
        );
        let connection = broker
            .declare_lua_executor_with_replay(name("stalling-lua"), argv("owned-child-stalled"))
            .unwrap();
        let (reader, mut writer) = split(peer);
        let mock = async {
            let mut lines = BufReader::new(reader).lines();
            // Live publication can make progress while a snapshot frame is
            // blocked in the child's pipe. It shares the canonical log.
            writer.write_all(b"fixture.admitted\n").await.unwrap();
            assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("cutoff"));
            writer.write_all(b"fixture.late\n").await.unwrap();
            assert_eq!(lines.next_line().await.unwrap(), None);
            writer.shutdown().await.unwrap();
        };
        let (end, ()) = tokio::join!(broker.run(), mock);
        assert_eq!(
            end,
            BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                local_spawn_unproven: false,
                connection,
                host_finished: false,
                persistence: nefor_protocol::private_executor::Persistence::NotRequested,
                settlement: nefor_protocol::private_executor::Settlement::NoOutstanding,
                outcome: Some(ExitOutcome::Signal(libc::SIGKILL)),
                forced: true,
                #[cfg(feature = "private-broker")]
                classifier_wait_unconfirmed: false,
            })
        );
        let state = shared.lock().unwrap();
        assert_eq!(state.event_log[1].payload, "fixture.admitted");
        assert!(!state
            .event_log
            .iter()
            .any(|row| row.payload == "fixture.late"));
        assert_eq!(
            state
                .event_log
                .iter()
                .filter(|row| row.payload.contains("write_deadline"))
                .count(),
            1
        );
    }

    fn log_delivery(delivery: Value) -> String {
        envelope(
            PluginName::engine(),
            json!({"kind": "engine.executor.log", "delivery": delivery}),
        )
    }

    async fn blocked_callback(disconnect: bool) {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("gate");
        assert!(std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success());
        // Hold both ends so opening the FIFO does not itself need coordination.
        let mut gate = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(fifo)
            .unwrap();
        let mode = if disconnect {
            "owned-child-blocked-eof"
        } else {
            "owned-child-blocked"
        };
        let mut command = argv(mode);
        command.push(dir.path().to_str().unwrap().into());
        let spec = PluginSpec {
            name: name("blocked-lua"),
            terminal: TerminalMode::Detached,
            kind: PluginKind::Command(command),
        };
        let transport = spawn_plugin(&spec).unwrap();
        let _terminate = transport.terminate;
        let mut reads = BufReader::new(transport.reader).lines();
        let mut writes = transport.writer;
        let marker = log_delivery(json!({"phase": "snapshot_end", "through": 0}));
        writes
            .write_all(format!("{marker}\n").as_bytes())
            .await
            .unwrap();
        while !dir.path().join("entered").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        if !disconnect {
            let row = |position, payload| {
                log_delivery(json!({"phase": "live", "position": position,
                "row": {"ts": Timestamp::now().to_iso8601(), "origin": "step", "payload": payload}}))
            };
            // Neither write fits in the OS pipe. Finish both before releasing
            // the shell: a driver co-polled with Lua would deadlock here.
            for i in 1..=2 {
                writes
                    .write_all(format!("{}\n", row(i, i.to_string().repeat(256 * 1024))).as_bytes())
                    .await
                    .unwrap();
            }
            gate.write_all(b"release\n").unwrap();
            let request: Value =
                serde_json::from_str(&reads.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(
                request["body"],
                json!({"kind": "engine.executor.append", "request_id": 1,
                "raw": {"payload": "fixture.after_block", "target": null}})
            );
            let receipt = envelope(
                PluginName::engine(),
                json!({"kind": "engine.executor.append_outcome", "request_id": 1,
                "outcome": {"kind": "appended", "position": 3}}),
            );
            writes
                .write_all(format!("{}\n{receipt}\n", row(3, "confirmed".into())).as_bytes())
                .await
                .unwrap();
        } else {
            drop(writes);
        }
        assert_eq!(reads.next_line().await.unwrap(), None, "unexpected append");
        let outcome = transport.exit.unwrap().await;
        let expected = if disconnect {
            ExitOutcome::ExitCode(24)
        } else {
            ExitOutcome::CleanExit
        };
        if outcome != expected {
            let mut diagnostic = String::new();
            tokio::io::AsyncReadExt::read_to_string(
                &mut transport.stderr.unwrap(),
                &mut diagnostic,
            )
            .await
            .unwrap();
            panic!("Lua child ended with {outcome:?}, expected {expected:?}: {diagnostic}");
        }
    }

    async fn controlled_endpoint(mode: &str, reason: &str) {
        let spec = PluginSpec {
            name: name("controlled-lua"),
            terminal: TerminalMode::Detached,
            kind: PluginKind::Command(argv(mode)),
        };
        let transport = spawn_plugin(&spec).unwrap();
        let _terminate = transport.terminate;
        let mut reads = BufReader::new(transport.reader).lines();
        let mut writes = transport.writer;
        let through = usize::from(reason != "deadline");
        if through == 1 {
            // Make the last valid snapshot position depend on what was read,
            // not on the marker itself.
            let history = log_delivery(json!({"phase": "historical", "position": 1,
        "row": {"ts": Timestamp::now().to_iso8601(), "origin": "step", "payload": "seed"}}));
            writes
                .write_all(format!("{history}\n").as_bytes())
                .await
                .unwrap();
        }
        let marker = log_delivery(json!({"phase": "snapshot_end", "through": through}));
        writes
            .write_all(format!("{marker}\n").as_bytes())
            .await
            .unwrap();
        let request: Value =
            serde_json::from_str(&reads.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(
            request["body"],
            json!({"kind": "engine.executor.append", "request_id": 1,
            "event": {"kind": "fixture.unconfirmed", "value": 12}})
        );
        let delivery = |position| {
            log_delivery(json!({"phase": "live", "position": position,
    "row": {"ts": Timestamp::now().to_iso8601(), "origin": "step", "payload": reason}}))
        };
        let rows = if reason == "overflow" { 10 } else { 1 };
        for position in (through + 1)..=(through + rows) {
            writes
                .write_all(format!("{}\n", delivery(position)).as_bytes())
                .await
                .unwrap();
        }
        if reason == "disconnected" {
            let receipt = |from, request_id| {
                envelope(
                    from,
                    json!({"kind": "engine.executor.append_outcome", "request_id": request_id, "outcome": {"kind": "appended", "position": 99}}),
                )
            };
            let wrong_id = receipt(PluginName::engine(), 2);
            let wrong_origin = receipt(name("other"), 1);
            let same_body = envelope(name("controlled-lua"), request["body"]["event"].clone());
            writes
                .write_all(format!("{wrong_id}\n{wrong_origin}\n{same_body}\n").as_bytes())
                .await
                .unwrap();
            drop(writes);
        }
        // For the deadline leg hold the pipe open and send no receipt.
        assert_eq!(
            reads.next_line().await.unwrap(),
            None,
            "more than one submission"
        );
        let outcome = transport.exit.unwrap().await;
        if outcome != ExitOutcome::CleanExit {
            let mut diagnostic = String::new();
            tokio::io::AsyncReadExt::read_to_string(
                &mut transport.stderr.unwrap(),
                &mut diagnostic,
            )
            .await
            .unwrap();
            panic!("Lua child ended with {outcome:?}: {diagnostic}");
        }
    }
}
