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
        io,
        num::NonZeroUsize,
        os::fd::AsFd,
        sync::{Arc, Mutex},
        time::Duration,
    };

    use nefor::{
        event_log::{LogEntry, Origin},
        events::EventBus,
        lua::{
            bindings::{EngineOps, SendTarget},
            executor::{self, LuaExecutorEnd},
            LuaHost,
        },
        ncp::{
            broker::{BrokerStopReason, ExecutorRunOutcome},
            connection::ReaderEnd,
            executor_stdio::StdioEnd,
            runner::spawn_plugin,
            transport::ExitOutcome,
            Broker, BrokerOps, BrokerShared, PluginKind, PluginRegistry, PluginSpec, TerminalMode,
        },
        paths::DataDir,
    };
    use nefor_protocol::{Envelope, PluginName, Timestamp};
    use serde_json::{json, Value};
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::unix::pipe,
        time::timeout,
    };

    const TEST_LIMIT: Duration = Duration::from_secs(10);

    pub fn run() {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            match std::env::args().nth(1).as_deref() {
                Some("owned-child-committed") => {
                    assert!(matches!(child(include_str!("owned_lua_executor/committed.lua"), Duration::from_secs(4)).await, LuaExecutorEnd::ChunkReturned));
                    // Fixture status only; exercise a real nonzero OS wait fact.
                    std::process::exit(23);
                }
                Some("owned-child-deadline") => {
                    assert!(matches!(child(include_str!("owned_lua_executor/unconfirmed.lua"), Duration::from_millis(500)).await, LuaExecutorEnd::ChunkReturned));
                }
                Some("owned-child-eof") => {
                    assert!(matches!(child(include_str!("owned_lua_executor/unconfirmed.lua"), Duration::from_secs(4)).await, LuaExecutorEnd::Transport(StdioEnd::Read(ReaderEnd::Eof))));
                }
                _ => {
                    timeout(TEST_LIMIT, real_broker()).await.expect("broker and Lua child did not finish");
                    println!("ok: owned Lua child, authoritative row, ordered history/live, OS status and drain");
                    for (mode, reason) in [("owned-child-deadline", "deadline"), ("owned-child-eof", "disconnected")] {
                        timeout(TEST_LIMIT, controlled_endpoint(mode, reason)).await.expect("endpoint and Lua child did not finish");
                        println!("ok: {reason} is unknown with one submission");
                    }
                }
            }
        });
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
        executor::run(
            Box::pin(reader),
            Box::pin(writer),
            "owned-executor.lua",
            source,
            budget,
            NonZeroUsize::new(8).unwrap(),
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

    async fn real_broker() {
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
        host.exec_str("broker-fixture.lua", "function dispatch(log) end")
            .unwrap();
        host.cache_dispatch().unwrap();
        let mut broker = Broker::new(Arc::clone(&shared), host);
        let executor = name("lua-worker");
        let connection = broker
            .declare_lua_executor(executor.clone(), argv("owned-child-committed"))
            .unwrap();
        // History marking and fan-out are fixture composition, not a new
        // replay protocol. Seed once and deliver that very row as a prefix.
        let prior = LogEntry {
            ts: Timestamp::now().to_iso8601(),
            historical: true,
            origin: Origin::Step,
            target: None,
            payload: envelope(
                PluginName::engine(),
                json!({"kind": "fixture.input", "delta": 5, "historical": true}),
            ),
        };
        let history = prior.payload.clone();
        ops.seed_log(vec![prior]).unwrap();
        ops.deliver_batch(executor.clone(), vec![history]).unwrap();
        let live = envelope(
            PluginName::engine(),
            json!({"kind": "fixture.input", "delta": 7}),
        );
        assert_eq!(
            ops.send(SendTarget::Targeted(executor.clone()), live.clone())
                .unwrap(),
            2
        );

        ops.deliver(executor.clone(), live).unwrap();

        let end = broker.run().await;
        assert_eq!(
            end,
            BrokerStopReason::ExecutorEnded(ExecutorRunOutcome {
                connection,
                outcome: Some(ExitOutcome::ExitCode(23)),
                forced: false,
            })
        );
        let state = shared.lock().unwrap();
        assert_eq!(
            state
                .event_log
                .iter()
                .filter(|row| row.origin == Origin::Step)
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
        let request: Value =
            serde_json::from_str(&reads.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(
            request["body"],
            json!({"kind": "engine.executor.append", "request_id": 1,
            "event": {"kind": "fixture.unconfirmed", "value": 12}})
        );
        let expected = envelope(
            PluginName::engine(),
            json!({"kind": "fixture.delivery", "deadline_or_eof": reason}),
        );
        writes
            .write_all(format!("{expected}\n").as_bytes())
            .await
            .unwrap();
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
