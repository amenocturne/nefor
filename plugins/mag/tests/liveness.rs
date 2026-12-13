//! Liveness integration test for the mag plugin.
//!
//! Spawns the compiled `mag-plugin` binary as an NCP peer over stdio,
//! completes the ready handshake, asserts it loaded the stub kernel (via
//! the `mag.hello` advertisement), and round-trips a `mag.ping`/`mag.pong`.
//! Mirrors the subprocess-driving pattern from
//! `plugins/basic-tools/tests/concurrency.rs`.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use nefor_protocol::{Body, Envelope, PluginName, PluginOutgoing, SystemBody, Timestamp};
use serde_json::{Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::time::timeout;

fn binary_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_mag-plugin"))
}

/// The in-repo stub kernel, resolved relative to this crate.
fn kernel_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("lua/mag-kernel/work-host.lua")
}

async fn spawn_mag() -> Child {
    let mut cmd = tokio::process::Command::new(binary_path());
    cmd.arg("--nodes")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/nefor-agent/runtime/mag-nodes.json"
        ))
        .arg("--kernel")
        .arg(kernel_path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd.spawn().expect("spawn mag-plugin")
}

/// Generous read timeout: a passing run completes in well under a second,
/// but on a heavily loaded machine (parallel workspace builds) the child
/// spawn itself can stall for tens of seconds. The bound only affects how
/// fast a genuine failure is reported.
const READ_TIMEOUT: Duration = Duration::from_secs(120);

async fn read_outgoing<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    expecting: &str,
) -> PluginOutgoing {
    let mut line = String::new();
    match timeout(READ_TIMEOUT, reader.read_line(&mut line)).await {
        Ok(Ok(0)) => panic!("mag stdout closed while expecting {expecting}"),
        Ok(Ok(_)) => PluginOutgoing::parse_line(line.trim_end()).expect("parse outgoing"),
        Ok(Err(e)) => panic!("read mag stdout while expecting {expecting}: {e}"),
        Err(_) => panic!("timed out waiting for mag output while expecting {expecting}"),
    }
}

async fn write_env(stdin: &mut ChildStdin, env: Envelope) {
    stdin
        .write_all(env.to_line().as_bytes())
        .await
        .expect("write envelope");
    stdin.write_all(b"\n").await.expect("write newline");
    stdin.flush().await.expect("flush envelope");
}

async fn send_ready_ok(stdin: &mut ChildStdin) {
    write_env(
        stdin,
        Envelope::system(
            PluginName::new("test-composition").unwrap(),
            Timestamp::now(),
            SystemBody::ReadyOk,
        ),
    )
    .await;
}

async fn send_event(stdin: &mut ChildStdin, body: Map<String, Value>) {
    write_env(
        stdin,
        Envelope::event(PluginName::engine(), Timestamp::now(), body),
    )
    .await;
}

fn event_kind(out: &PluginOutgoing) -> Option<&str> {
    match &out.body {
        Body::Event(map) => map.get("kind").and_then(Value::as_str),
        _ => None,
    }
}

#[tokio::test]
async fn handshakes_loads_kernel_and_answers_ping() {
    let mut child = spawn_mag().await;
    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let mut reader = BufReader::new(stdout);

    // Drain the plugin's stderr so its tracing output surfaces in the
    // test log on failure (and its pipe can never fill up).
    let stderr = child.stderr.take().expect("stderr");
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            eprintln!("[mag stderr] {line}");
        }
    });

    // 1. Handshake: plugin emits `ready`, we reply `ready_ok`.
    let ready = read_outgoing(&mut reader, "system ready").await;
    assert!(
        matches!(ready.body, Body::System(SystemBody::Ready { .. })),
        "first message must be system ready"
    );
    send_ready_ok(&mut stdin).await;

    // 2. Kernel loaded: the next event is `mag.hello`, and because the
    //    stub kernel returns `{ name = "mag-kernel" }`, hello carries it.
    let hello = read_outgoing(&mut reader, "mag.hello").await;
    assert_eq!(event_kind(&hello), Some("mag.hello"));
    if let Body::Event(map) = &hello.body {
        assert_eq!(
            map.get("kernel").and_then(Value::as_str),
            Some("mag-kernel"),
            "hello must report the loaded stub kernel name"
        );
    }

    // 3. Liveness: ping -> pong echoing the id.
    let mut ping = Map::new();
    ping.insert("kind".into(), Value::String("mag.ping".into()));
    ping.insert("id".into(), Value::String("ping-1".into()));
    send_event(&mut stdin, ping).await;

    let pong = loop {
        let out = read_outgoing(&mut reader, "mag.pong").await;
        if event_kind(&out) == Some("mag.pong") {
            break out;
        }
    };
    if let Body::Event(map) = &pong.body {
        assert_eq!(
            map.get("in_reply_to").and_then(Value::as_str),
            Some("ping-1"),
            "pong must echo the ping id"
        );
    }

    drop(stdin);
    let _ = timeout(Duration::from_secs(10), child.wait()).await;
}

#[tokio::test]
async fn named_host_ports_rearm_on_the_real_process_wire() {
    use serde_json::json;

    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let scratch = manifest.join("../../tmp");
    std::fs::create_dir_all(&scratch).unwrap();
    let scratch = tempfile::tempdir_in(scratch).unwrap();
    let mut child = tokio::process::Command::new(binary_path())
        .arg("--nodes")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/nefor-agent/runtime/mag-nodes.json"
        ))
        .arg("--kernel")
        .arg(kernel_path())
        .env("NEFOR_DATA_DIR", scratch.path())
        .env("NEFOR_SESSIONS_DIR", scratch.path().join("sessions"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut seen = Vec::new();
    assert!(matches!(
        read_outgoing(&mut reader, "ready").await.body,
        Body::System(SystemBody::Ready { .. })
    ));
    send_ready_ok(&mut stdin).await;

    async fn send(stdin: &mut ChildStdin, body: Value) {
        send_event(stdin, body.as_object().unwrap().clone()).await;
    }

    async fn receive(
        reader: &mut BufReader<tokio::process::ChildStdout>,
        seen: &mut Vec<Value>,
        field: &str,
        value: &str,
    ) -> Value {
        loop {
            let out = read_outgoing(reader, value).await;
            if let Body::Event(map) = out.body {
                let event = Value::Object(map);
                let matches = event[field] == value
                    || (field == "in_reply_to"
                        && value.starts_with("bad-endpoint")
                        && event["kind"] == "mag.run_started"
                        && event["run_id"] == "candidate");
                if field == "kind" && value == "mag.host.outcome" {
                    assert_ne!(event["kind"], "mag.run_result", "{event}");
                }
                seen.push(event.clone());
                if matches {
                    return event;
                }
            }
        }
    }

    send(
        &mut stdin,
        json!({"kind":"mag.load", "id":"load", "source_dir":manifest.join("tests/fixtures"),
        "module_roots":[crate::mag_checkout::root().join("lib"), manifest.join("../../mag/lib")], "entry":"host-ports.mag"}),
    )
    .await;
    let loaded = receive(&mut reader, &mut seen, "in_reply_to", "load").await;
    assert_eq!(loaded["kind"], "mag.loaded", "{loaded}");
    let start = |id, session, run, binding| {
        json!({"kind":"mag.execute", "id":id, "session_id":session,
        "run_id":run, "host_binding":binding, "artifact":loaded["artifact"]})
    };
    let command = |id, session, run, binding, port, occurrence, constructor, value| {
        json!({
        "kind":"mag.host.input", "id":id, "session_id":session, "run_id":run, "host_binding":binding,
        "port":port, "packet":{"occurrence":occurrence,"value":{"constructor":constructor,"value":value}}})
    };

    send(&mut stdin, start("execute", "a", "one", "bind-a")).await;
    let ready = receive(&mut reader, &mut seen, "kind", "mag.host.outcome").await;
    assert_eq!(
        ready["packet"],
        json!({"occurrence":0,"value":{"constructor":"Ready","value":null}})
    );
    let other_ready = receive(&mut reader, &mut seen, "kind", "mag.host.outcome").await;
    assert_ne!(ready["port"], other_ready["port"]);
    assert_eq!(ready["packet"], other_ready["packet"]);
    let type_id = ready["semantic_type_id"].clone();
    assert!(type_id.as_str().unwrap().starts_with("sha256:"));

    for (id, session, binding, port, seq, value) in [
        ("stale", "a", "old", "commands", 1, json!(11)),
        ("wrong-session", "b", "bind-a", "commands", 1, json!(11)),
        ("unknown-port", "a", "bind-a", "in-actor", 1, json!(11)),
        (
            "bad-type",
            "a",
            "bind-a",
            "commands",
            1,
            json!("not an int"),
        ),
        ("gap", "a", "bind-a", "commands", 2, json!(11)),
    ] {
        send(
            &mut stdin,
            command(id, session, "one", binding, port, seq, "Pulse", value),
        )
        .await;
        let reply = receive(&mut reader, &mut seen, "in_reply_to", id).await;
        assert_eq!(reply["kind"], "mag.host.rejected", "{reply}");
        assert!(reply["error"].is_string(), "{reply}");
    }
    for (id, seq, number, port, expected_outcome) in [
        ("first", 1, 17, "commands", "outcomes"),
        ("second", 2, 23, "aux-commands", "aux-outcomes"),
    ] {
        let body = command(id, "a", "one", "bind-a", port, seq, "Pulse", json!(number));
        send(&mut stdin, body.clone()).await;
        let outcome = receive(&mut reader, &mut seen, "kind", "mag.host.outcome").await;
        assert_eq!(outcome["run_id"], "one");
        assert_eq!(outcome["port"], expected_outcome);
        assert_eq!(outcome["host_binding"], "bind-a");
        assert_eq!(outcome["semantic_type_id"], type_id);
        assert_eq!(outcome["packet"], body["packet"]);
        assert!(!seen.iter().any(|e| e["in_reply_to"] == id));
        send(&mut stdin, body).await;
        assert_eq!(
            receive(&mut reader, &mut seen, "in_reply_to", id).await["kind"],
            "mag.host.rejected"
        );
    }
    assert_eq!(
        seen.iter()
            .filter(|e| e["kind"] == "mag.run_started")
            .count(),
        1
    );
    assert_eq!(
        seen.iter()
            .filter(|e| e["kind"] == "mag.host.outcome")
            .count(),
        4
    );
    assert!(!seen.iter().any(|e| e["kind"] == "mag.run_result"));

    send(&mut stdin, start("already-live", "b", "one", "bind-b")).await;
    let rejected = receive(&mut reader, &mut seen, "in_reply_to", "already-live").await;
    assert_eq!(rejected["kind"], "mag.error", "{rejected}");
    assert!(rejected["message"]
        .as_str()
        .unwrap()
        .contains("already live"));

    let mut unbound = start("unbound", "b", "two", "bind-b");
    unbound.as_object_mut().unwrap().remove("host_binding");
    send(&mut stdin, unbound).await;
    let rejected = receive(&mut reader, &mut seen, "in_reply_to", "unbound").await;
    assert_eq!(rejected["kind"], "mag.error", "{rejected}");
    assert!(!seen.iter().any(|e| e["kind"] == "mag.run_result"));
    for (id, field, route_end) in [
        ("bad-endpoint-input", "input", "to"),
        ("bad-endpoint-output", "outputs", "from"),
    ] {
        let mut malformed = start(id, "b", "candidate", "bind-b");
        let initial = &mut malformed["artifact"]["program"]["initial"];
        let actors = initial["actors"].as_array_mut().unwrap();
        let foreign = actors.iter().find(|actor| actor["id"] == "aux-in").unwrap()[field].clone();
        let local = actors
            .iter_mut()
            .find(|actor| actor["id"] == "in-actor")
            .unwrap();
        if field == "input" {
            assert_eq!(local[field]["type_id"], foreign["type_id"]);
        } else {
            assert_eq!(local[field][0]["type_id"], foreign[0]["type_id"]);
        }
        local[field] = foreign;
        // Leave every remaining route well-typed and pointing to a declared port.
        initial["routes"]
            .as_array_mut()
            .unwrap()
            .retain(|route| route[route_end]["endpoint"]["value"]["id"] != "in-actor");
        send(&mut stdin, malformed).await;
        let rejected = receive(&mut reader, &mut seen, "in_reply_to", id).await;
        assert_eq!(rejected["kind"], "mag.error", "{rejected}");
        assert!(
            rejected["message"]
                .as_str()
                .unwrap()
                .contains("must belong"),
            "{rejected}"
        );
    }
    assert!(!seen.iter().any(|e| e["kind"] == "mag.run_result"));
    let still_live = command(
        "still-live",
        "a",
        "one",
        "bind-a",
        "commands",
        3,
        "Pulse",
        json!(29),
    );
    send(&mut stdin, still_live.clone()).await;
    let outcome = receive(&mut reader, &mut seen, "kind", "mag.host.outcome").await;
    assert_eq!(outcome["port"], "outcomes");
    assert_eq!(outcome["packet"], still_live["packet"]);

    // An authored value of the right type can still fail when bootstrap fires:
    // occurrence one hasn't been admitted by a host input on the new run.
    let mut bootstrap_failure = start("bootstrap-failure", "b", "two", "bind-b");
    bootstrap_failure["params_overlay"] = json!({
        "actor:4:boot": {"value": [1, {"constructor": "Ready", "value": null}]}
    });
    send(&mut stdin, bootstrap_failure).await;
    let reaped = receive(&mut reader, &mut seen, "in_reply_to", "execute").await;
    assert_eq!(reaped["kind"], "mag.run_result", "{reaped}");
    assert_eq!(reaped["status"], "failed", "{reaped}");
    assert!(reaped["error"]
        .as_str()
        .unwrap()
        .contains("reaped at session boundary"));
    let failed = receive(&mut reader, &mut seen, "in_reply_to", "bootstrap-failure").await;
    assert_eq!(failed["kind"], "mag.run_result", "{failed}");
    assert_eq!(failed["status"], "failed", "{failed}");
    assert!(failed["duration_ms"].is_u64(), "{failed}");
    assert!(
        failed["error"]
            .as_str()
            .unwrap()
            .contains("host outcome refers to an unadmitted occurrence"),
        "{failed}"
    );
    assert!(seen
        .iter()
        .any(|e| e["kind"] == "mag.run_started" && e["run_id"] == "two"));

    send(
        &mut stdin,
        command(
            "late",
            "a",
            "one",
            "bind-a",
            "commands",
            3,
            "Pulse",
            json!(99),
        ),
    )
    .await;
    assert_eq!(
        receive(&mut reader, &mut seen, "in_reply_to", "late").await["kind"],
        "mag.host.rejected"
    );
    send(&mut stdin, start("replacement", "b", "two", "bind-c")).await;
    for _ in 0..2 {
        let ready = receive(&mut reader, &mut seen, "kind", "mag.host.outcome").await;
        assert_eq!(ready["run_id"], "two");
        assert_eq!(ready["host_binding"], "bind-c");
        assert_eq!(ready["packet"]["occurrence"], 0);
    }
    send(
        &mut stdin,
        json!({"kind":"mag.resume_actor", "id":"resume-missing", "run_id":"two", "actor_id":"missing"}),
    )
    .await;
    let rejected = receive(&mut reader, &mut seen, "in_reply_to", "resume-missing").await;
    assert_eq!(rejected["kind"], "mag.actor_resumed");
    assert_eq!(rejected["run_id"], "two");
    assert_eq!(rejected["actor_id"], "missing");
    assert_eq!(rejected["accepted"], false);

    let replay = command(
        "old-binding",
        "b",
        "two",
        "bind-b",
        "aux-commands",
        1,
        "Pulse",
        json!(99),
    );
    send(&mut stdin, replay).await;
    let refused = receive(&mut reader, &mut seen, "in_reply_to", "old-binding").await;
    assert_eq!(refused["kind"], "mag.host.rejected", "{refused}");
    assert_eq!(refused["error"], "stale host binding", "{refused}");

    send(
        &mut stdin,
        command(
            "fatal",
            "b",
            "two",
            "bind-c",
            "aux-commands",
            1,
            "Fatal",
            json!("authority lost"),
        ),
    )
    .await;
    let terminal = receive(&mut reader, &mut seen, "in_reply_to", "replacement").await;
    assert_eq!(terminal["kind"], "mag.run_result", "{terminal}");
    assert_eq!(terminal["result"]["value"], "authority lost", "{terminal}");
    assert!(!seen.iter().any(|e| e["in_reply_to"] == "fatal"));
    send(
        &mut stdin,
        command(
            "after",
            "b",
            "two",
            "bind-c",
            "aux-commands",
            2,
            "Pulse",
            json!(99),
        ),
    )
    .await;
    assert_eq!(
        receive(&mut reader, &mut seen, "in_reply_to", "after").await["kind"],
        "mag.host.rejected"
    );
    assert_eq!(
        seen.iter()
            .filter(|e| e["kind"] == "mag.run_result" && e["in_reply_to"] == "replacement")
            .count(),
        1
    );
    drop(stdin);
    assert!(timeout(Duration::from_secs(10), child.wait())
        .await
        .unwrap()
        .unwrap()
        .success());
}

#[path = "../../../tests/mag_checkout.rs"]
mod mag_checkout;
