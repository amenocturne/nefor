//! MAG compiles while other work goes on: with real programs, and a project whose manifest is a
//! FIFO, so that the test decides how long a build takes.
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::Value;

#[path = "support/nefor_process.rs"]
mod nefor_process;

#[tokio::test]
async fn a_config_can_compile_and_run_a_workflow_without_an_agent() {
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    fs::write(
        dir.join("init.lua"),
        include_str!("../../plugins/mag/tests/client.lua"),
    )
    .unwrap();
    fs::write(dir.join("nodes.json"), "[]").unwrap();
    fs::write(
        dir.join("hello.mag"),
        r#"import nefor.workflow.{compile_graph, source}
compile_graph(source("greeting", "hello from the workflow"))"#,
    )
    .unwrap();
    let engine = PathBuf::from(env!("CARGO_BIN_EXE_nefor-engine"));
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let output = nefor_process::output_within(
        Duration::from_secs(15),
        tokio::process::Command::new(engine.with_file_name("nefor"))
            .stdin(Stdio::null())
            .env_clear()
            .env("HOME", dir)
            .env("FIXTURE_ROOT", root.canonicalize().unwrap())
            .env("FIXTURE_MAG_LIB", mag_checkout::root().join("lib"))
            .env("NEFOR_LOG_STDERR", "1")
            .current_dir(dir)
            .arg("--config")
            .arg(dir)
            .arg("--data-dir")
            .arg(dir.join("data")),
    )
    .await
    .expect("config did not finish");
    assert!(
        output.status.success()
            && String::from_utf8_lossy(&output.stdout).contains("hello from the workflow"),
        "{output:?}"
    );
}

/// Runs the story of init.lua, and returns what it has seen.
fn build_beside_an_agent() -> Value {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .canonicalize()
        .unwrap();
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_nefor-engine"));
    let bin = bin.parent().unwrap();
    for name in ["nefor", "mag-plugin"] {
        assert!(
            bin.join(name).is_file(),
            "run just build tests first: {name}"
        );
    }
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    let quoted = |path: &std::path::Path| serde_json::to_string(path).unwrap();
    let preamble = format!(
        "MAG={}\nROOT={}\nBIN={}\nDIR={}\n",
        quoted(mag_checkout::root()),
        quoted(&root),
        quoted(bin),
        quoted(dir)
    );
    let init = include_str!("mag_compile_process/init.lua");
    fs::write(dir.join("init.lua"), preamble + init).unwrap();
    let source = include_str!("mag_compile_process/worker.mag");
    fs::write(dir.join("program.mag"), source).unwrap();
    fs::write(dir.join("broken.mag"), "let =").unwrap();
    project_manifest_fifo(dir);
    let sibling = dir.join("sibling");
    fs::create_dir(&sibling).unwrap();
    fs::write(sibling.join("program.mag"), source).unwrap();
    fs::write(sibling.join("mag.toml"), "version = 1\n").unwrap();

    let mut nefor = Command::new(bin.join("nefor"));
    nefor
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir)
        .env("NEFOR_LOG_STDERR", "1")
        .arg("--config")
        .arg(dir)
        .arg("--data-dir")
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(fs::File::create(dir.join("stderr.log")).unwrap())
        .process_group(0);
    let child = nefor.spawn().unwrap();
    let pid = child.id().to_string();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let held = drive_compile_barrier(dir);
    let ended = rx.recv_timeout(Duration::from_secs(120));
    if ended.is_err() {
        // `nefor` stops its engine on SIGTERM; a SIGKILL would leave the engine running.
        let _ = Command::new("/bin/kill").args(["-TERM", &pid]).status();
    }
    let log = fs::read_to_string(dir.join("stderr.log")).unwrap();
    held.unwrap_or_else(|error| panic!("{error}\n{log}"));
    let out = ended.expect("nefor ends").unwrap();
    assert!(out.status.success(), "{log}");
    serde_json::from_str(&fs::read_to_string(dir.join("result.json")).unwrap()).unwrap()
}

fn project_manifest_fifo(dir: &std::path::Path) -> PathBuf {
    let path = dir.join("mag.toml");
    let fifo = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: fifo is a valid, NUL-terminated path in this test's private directory.
    let result = unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) };
    assert_eq!(result, 0, "mkfifo: {}", std::io::Error::last_os_error());
    path
}

fn await_manifest_reader(
    path: &std::path::Path,
    deadline: std::time::Instant,
) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    loop {
        match fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
        {
            Err(error)
                if error.raw_os_error() == Some(libc::ENXIO)
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
}

fn drive_compile_barrier(dir: &std::path::Path) -> Result<(), String> {
    use std::io::Write;
    use std::time::Instant;

    let deadline = Instant::now() + Duration::from_secs(30);
    let mut writer = await_manifest_reader(&dir.join("mag.toml"), deadline)
        .map_err(|error| format!("compiler never opened the FIFO: {error}"))?;
    let held = Instant::now();
    // The settle wait gets its own budget: a slow compiler start must not use it up.
    let deadline = held + Duration::from_secs(30);
    // A nonblocking writer can only open once the compiler has opened for reading.
    // While this writer remains open, read_to_string cannot see EOF.
    fs::write(dir.join("stream-provider"), b"").map_err(|e| e.to_string())?;
    loop {
        if dir.join("provider-settled").exists() {
            eprintln!(
                "provider settled while project read held for {:?}",
                held.elapsed()
            );
            return writer
                .write_all(b"version = 1\n")
                .map_err(|e| e.to_string());
        }
        if dir.join("result.json").exists() {
            return Err("the run finished while the project read was held".into());
        }
        if Instant::now() >= deadline {
            return Err("provider did not settle during the held project read".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn provider_stream_and_settlement_progress_during_held_mag_build() {
    let outcome = build_beside_an_agent();
    let events = outcome["events"].as_array().unwrap();
    let matching = |kind: &str| {
        events
            .iter()
            .filter(|e| e["body"]["kind"] == kind)
            .collect::<Vec<_>>()
    };
    let reply = |id: &str| {
        let replies: Vec<_> = events
            .iter()
            .enumerate()
            .filter(|(_, e)| e["from"] == "mag" && e["body"]["in_reply_to"] == id)
            .collect();
        assert_eq!(replies.len(), 1, "reply count for {id}");
        (replies[0].0, &replies[0].1["body"])
    };
    let (built, build) = reply("held-build");
    assert_eq!(build["kind"], "mag.loaded");
    assert_eq!(build["build"]["status"], "bypass");
    assert_eq!(build["artifact"], reply("initialize").1["artifact"]);
    let (sibling_built, sibling_build) = reply("sibling-build");
    assert_eq!(sibling_build["kind"], "mag.loaded");
    assert_eq!(sibling_build["build"]["status"], "bypass");
    assert_eq!(sibling_build["artifact"], build["artifact"]);
    let (sibling_loaded, sibling_load) = reply("sibling-load");
    assert_eq!(sibling_load["kind"], "mag.loaded");
    assert!(sibling_load["build"].is_null());
    assert_eq!(sibling_load["artifact"], build["artifact"]);
    let (pong, ping_reply) = reply("during-build");
    assert_eq!(ping_reply["kind"], "mag.pong");
    let (settled, run) = reply("execute");
    assert_eq!(run["run_id"], "pressure");
    assert_eq!(run["status"], "completed");
    assert_eq!(run["result"]["value"]["constructor"], "Ok");
    let (failed, syntax) = reply("broken-load");
    assert_eq!(syntax["kind"], "mag.error");
    assert!(syntax["diagnostic"].is_object());
    assert!(pong < settled && settled < built);
    assert!(built < sibling_built && sibling_built < sibling_loaded && sibling_loaded < failed);
    assert_eq!(&outcome["result"], syntax);

    let invokes = matching("conversation.provider.invoke");
    assert_eq!(invokes.len(), 1);
    let request = &invokes[0]["body"]["request_id"];
    assert!(request.is_string());
    let canonical = matching("conversation.provider.event");
    let deltas: Vec<_> = canonical
        .iter()
        .filter(|e| e["body"]["event"] == "text_delta")
        .collect();
    let terminal: Vec<_> = canonical
        .iter()
        .filter(|e| e["body"]["event"] == "completed")
        .collect();
    assert_eq!(terminal.len(), 1);
    assert_eq!(&terminal[0]["body"]["request_id"], request);
    assert_eq!(deltas.len(), 300);
    let mut answer = String::new();
    for (i, delta) in deltas.iter().enumerate() {
        let text = format!("{:04}:{}\n", i + 1, "x".repeat(256));
        assert_eq!(&delta["body"]["request_id"], request);
        assert_eq!(delta["body"]["text"], text);
        answer.push_str(&text);
    }
    assert_eq!(run["result"]["value"]["value"], answer);
}

#[test]
fn mag_compile_queue_is_correlated_and_accepted_work_drains() {
    witness_held_compile_queue(AfterHold::Drain);
}

#[test]
fn mag_shutdown_does_not_wait_for_held_compile_or_reply() {
    witness_held_compile_queue(AfterHold::Shutdown);
}

enum AfterHold {
    Drain,
    Shutdown,
}

fn witness_held_compile_queue(after: AfterHold) {
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::path::Path;
    use std::time::Instant;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let fifo = project_manifest_fifo(dir.path());
    let pending = dir.path().join("pending");
    fs::create_dir(&pending).unwrap();
    // The witness measures queue admission and draining, not compiler speed:
    // a small graph keeps each compile well inside the reply timeout even
    // while the target's other process tests compile in parallel.
    let source = r#"import nefor.{compile_graph, source}
compile_graph(source("task", "begin"))
"#;
    fs::write(dir.path().join("main.mag"), source).unwrap();
    let roots = [
        crate::mag_checkout::root().join("lib"),
        root.join("mag/lib"),
        root.join("examples/nefor-agent/mag/lib"),
    ];
    let stderr = dir.path().join("stderr");
    let mut child =
        Command::new(Path::new(env!("CARGO_BIN_EXE_nefor-engine")).with_file_name("mag-plugin"))
            .arg("--nodes")
            .arg(root.join("examples/nefor-agent/nodes/declarations.json"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(fs::File::create(&stderr).unwrap())
            .spawn()
            .expect("run just build tests first");
    let pid = child.id();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let body: Value = serde_json::from_str(&line.unwrap()).unwrap();
            if body["in_reply_to"].is_string() && tx.send(body).is_err() {
                break;
            }
        }
    });
    let (exit_tx, exit_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = exit_tx.send(child.wait());
    });
    // MAG reads `{"from", "body"}` lines and writes each message body as a line.
    let send = |stdin: &mut std::process::ChildStdin, body: Value| {
        writeln!(stdin, "{}", json!({"from": "engine", "body": body})).map_err(|e| e.to_string())
    };
    let receive = |id: &str, kind: &str| -> Result<Value, String> {
        let body = rx.recv_timeout(Duration::from_secs(5)).map_err(|e| {
            // Still a failure; measure whether the reply is late or never comes.
            let late = match rx.recv_timeout(Duration::from_secs(60)) {
                Ok(body) => format!("a reply arrived 5-65 s late: {body}"),
                Err(_) => "no reply within 65 s".to_owned(),
            };
            format!("{kind} for {id}: {e}; {late}")
        })?;
        if body["in_reply_to"] != id || body["kind"] != kind {
            return Err(format!("expected {kind} for {id}, received {body}"));
        }
        Ok(body)
    };
    let exit = (|| {
        send(
            &mut stdin,
            json!({"kind":"mag.build","id":"held","project_root":dir.path(),"entry":"main.mag","module_roots":roots,"cache_dir":dir.path().join("cache"),"no_cache":true}),
        )?;
        let writer = await_manifest_reader(&fifo, Instant::now() + Duration::from_secs(15))
            .map_err(|e| e.to_string())?;
        for i in 1..=5 {
            send(
                &mut stdin,
                json!({"kind":"mag.load","id":format!("pending-{i}"),"source_dir":pending,"entry":"main.mag","module_roots":roots}),
            )?;
        }
        send(&mut stdin, json!({"kind":"mag.ping","id":"while-held"}))?;
        receive("while-held", "mag.pong")?;

        let held_writer = if matches!(after, AfterHold::Drain) {
            // Pending requests name files, not snapshots. The file appears
            // after admission but before the held project can finish.
            fs::write(pending.join("main.mag"), source).map_err(|e| e.to_string())?;
            let mut writer = writer;
            writer
                .write_all(b"version = 1\n")
                .map_err(|e| e.to_string())?;
            drop(writer);
            let built = receive("held", "mag.loaded")?;
            for i in 1..=5 {
                let loaded = receive(&format!("pending-{i}"), "mag.loaded")?;
                if loaded["artifact"] != built["artifact"] {
                    return Err(format!("unexpected artifact for pending-{i}"));
                }
            }
            send(&mut stdin, json!({"kind":"mag.ping","id":"after-drain"}))?;
            receive("after-drain", "mag.pong")?;
            None
        } else {
            Some(writer)
        };
        // MAG quits at EOF on its stdin while the manifest writer stays open.
        drop(stdin);
        let status = exit_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|e| format!("MAG exit after EOF: {e}"));
        drop(held_writer);
        status?.map_err(|e| e.to_string())
    })();
    if exit.is_err() {
        let _ = Command::new("/bin/kill")
            .args(["-KILL", &pid.to_string()])
            .status();
    }
    let stderr = fs::read_to_string(stderr).unwrap();
    let status = exit.unwrap_or_else(|error| panic!("MAG queue witness: {error}\n{stderr}"));
    assert!(status.success(), "{stderr}");
    reader.join().unwrap();
    assert!(
        rx.try_recv().is_err(),
        "duplicate or abandoned compile reply"
    );
}

#[path = "../../tests/mag_checkout.rs"]
mod mag_checkout;
