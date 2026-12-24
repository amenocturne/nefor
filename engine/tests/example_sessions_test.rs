//! Unit and process-level tests for `libs.sessions` persistence, flush, and resume.

use std::path::PathBuf;

#[path = "support/example_wrapper.rs"]
mod example_wrapper;
#[path = "../../executor/tests/support/lua_file.rs"]
mod lua_file;
#[path = "support/nefor_process.rs"]
mod nefor_process;

fn example_dir() -> PathBuf {
    repo_root().join("examples/nefor-agent")
}

fn lua_dir() -> PathBuf {
    repo_root().join("lua")
}

fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .expect("repo root is one level above engine")
        .to_path_buf()
}

#[test]
fn the_file_of_a_session() {
    lua_file::run("sessions/session_file_test.lua");
}

#[test]
fn several_readers_of_one_file() {
    lua_file::run("sessions/readers_test.lua");
}

#[test]
fn images_of_earlier_runs() {
    lua_file::run("sessions/seeded_image_reader_test.lua");
}

#[tokio::test]
async fn fresh_engines_open_saved_sessions_once_without_repeating_effects() {
    use std::{collections::HashSet, process::Stdio, time::Duration};

    let scratch = tempfile::tempdir().unwrap();
    let data = scratch.path().join("data");
    let sessions = data.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        scratch.path().join("init.lua"),
        include_str!("../../tests/lua/sessions/saved_session_process.lua"),
    )
    .unwrap();
    let mut ids = HashSet::new();
    let record = |body: serde_json::Value| {
        serde_json::json!({"ts": "2026-05-04T00:00:00.000Z", "origin": "step",
            "payload": serde_json::json!({
            "type": "event", "from": "sessions", "body": body,
        }).to_string()})
        .to_string()
            + "\n"
    };
    let mut previous = "earlier-opening".to_owned();
    for id in ["first", "second", "first", "second"] {
        let witness = data.join("openings");
        std::fs::write(&witness, "").unwrap();
        let (path, seed) = {
            let header = serde_json::json!({"_session": true, "session_id": id}).to_string() + "\n";
            let transcript = header + &[
                serde_json::json!({"kind": "sessions.session_start", "session_id": id, "producer_id": previous}),
                serde_json::json!({
                    "kind": "sessions.transition_failed", "operation": "resume", "session_id": id,
                    "request_id": "boot",
                    "message": "saved opening failure must not be replayed",
                }),
                serde_json::json!({"kind": "tool-gate.set_mode", "id": "stale-mode", "mode": "yolo"}),
                serde_json::json!({"kind": "chat.input.submit", "text": "old turn", "submission_id": "old-turn"}),
                serde_json::json!({"kind": "tool.invoke", "id": "old-invoke", "name": "read_file"}),
            ].into_iter().map(&record).collect::<String>()
                + &record(serde_json::json!({"kind": "fixture.history"})).repeat(64)
                + &record(serde_json::json!({
                    "kind": "chat.tool.permission_request", "id": "historic", "tool": "read_file",
                }));
            let path = sessions.join(format!("{id}.jsonl"));
            std::fs::write(&path, &transcript).unwrap();
            (path, transcript)
        };
        let output = nefor_process::output_within(
            Duration::from_secs(10),
            tokio::process::Command::new(
                std::path::Path::new(env!("CARGO_BIN_EXE_nefor-lua-executor"))
                    .with_file_name("nefor"),
            )
            .stdin(Stdio::null())
            .env_clear()
            .env("HOME", scratch.path())
            .env("FIXTURE_LUA_ROOT", lua_dir())
            .env("FIXTURE_SESSION_ID", id)
            .env("NEFOR_LOG_STDERR", "1")
            .current_dir(scratch.path())
            .arg("--config")
            .arg(scratch.path())
            .arg("--data-dir")
            .arg(&data),
        )
        .await
        .expect("the resume fixture must terminate");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            output.status.success(),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        {
            let persisted = std::fs::read_to_string(path).unwrap();
            let tail = persisted
                .strip_prefix(&seed)
                .expect("resume rewrote saved bytes");
            assert!(!tail.is_empty(), "resume did not record its live traffic");
            for historical in [
                "old-turn",
                "old-invoke",
                "stale-mode",
                "saved opening failure",
            ] {
                assert!(!tail.contains(historical), "copied saved row: {historical}");
            }
        }
        let witness = std::fs::read_to_string(witness).unwrap();
        let openings: Vec<_> = witness.lines().collect();
        assert_eq!(
            openings.len(),
            2,
            "{witness}\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(openings[1], "complete");
        let opening = openings[0];
        assert!(
            ids.insert(opening.to_owned()),
            "reused opening id {opening}"
        );
        previous = opening.to_owned();
    }
}

#[tokio::test]
async fn live_session_rows_match_the_broker_log_including_pre_submit_and_shutdown() {
    use std::{process::Stdio, time::Duration};

    let scratch = tempfile::tempdir().unwrap();
    let data = scratch.path().join("data");
    std::fs::write(
        scratch.path().join("init.lua"),
        include_str!("../../tests/lua/sessions/live_bus_process.lua"),
    )
    .unwrap();
    let output = nefor_process::output_within(
        Duration::from_secs(10),
        tokio::process::Command::new(
            std::path::Path::new(env!("CARGO_BIN_EXE_nefor-lua-executor")).with_file_name("nefor"),
        )
        .stdin(Stdio::null())
        .env_clear()
        .env("HOME", scratch.path())
        .env("FIXTURE_LUA_ROOT", lua_dir())
        .env("NEFOR_LOG_STDERR", "1")
        .current_dir(scratch.path())
        .arg("--config")
        .arg(scratch.path())
        .arg("--data-dir")
        .arg(&data),
    )
    .await
    .expect("the live log fixture must terminate");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut files = std::fs::read_dir(data.join("sessions")).unwrap();
    let transcript = std::fs::read_to_string(files.next().unwrap().unwrap().path()).unwrap();
    assert!(files.next().is_none());
    let witness = std::fs::read_to_string(data.join("bus.jsonl")).unwrap();
    let decode = |line: &str| serde_json::from_str::<serde_json::Value>(line).unwrap();
    let mut lines = transcript.lines();
    assert_eq!(decode(lines.next().unwrap())["_session"], true);
    let rows = lines.map(decode).collect::<Vec<_>>();
    let seen = witness.lines().map(decode).collect::<Vec<_>>();
    // Sessions seals the journal when it reads its own final flush request:
    // that request is on the bus but not in the journal, and session_end is
    // in the journal but not on the bus.
    let (end, rows) = rows.split_last().unwrap();
    assert!(end["payload"]
        .as_str()
        .unwrap()
        .contains("sessions.session_end"));
    let final_flush = |row: &serde_json::Value| {
        row["target"] == "sessions"
            && row["payload"]
                .as_str()
                .unwrap()
                .contains("sessions.flush_request\"")
    };
    let seen = seen
        .iter()
        .filter(|row| !final_flush(row))
        .collect::<Vec<_>>();
    assert_eq!(rows.iter().collect::<Vec<_>>(), seen);
    assert_eq!(
        rows[0]["payload"],
        r#" { "type": "event", "from": "fixture", "body": { "kind": "fixture.earliest", "id": "pre-submit" } } "#
    );
    assert!(rows.iter().any(|row| row["origin"] == "step"
        && row["target"].is_null()
        && row["payload"] == r#" {  "body": { "id": "wire-1" }, "type": "event" } "#));
    assert!(rows.iter().any(|row| row["origin"] == "step"
        && row["target"] == "nefor-tui"
        && row["payload"] == r#" { "body" : { "kind": "chat.error.append", "non_terminal": true, "request_id": "detached" }, "type": "event", "from": "fixture" } "#));
    assert!(rows
        .iter()
        .all(|row| row["ts"].as_str().is_some_and(|ts| !ts.is_empty())));
    assert!(!rows.iter().any(|row| row["payload"] == "private ingress"));
    for required in [
        "opaque before submit",
        "opaque tail",
        "wire-nonframe",
        "sessions.flush_done",
    ] {
        assert!(
            rows.iter()
                .any(|row| row["payload"].as_str().unwrap().contains(required)),
            "{required}"
        );
    }
    assert!(!rows.iter().any(|row| row["origin"] == "engine"));
}

async fn observe_session_file_actor(
    root: &std::path::Path,
    phase: &str,
    seed: Option<(&str, &[u8])>,
    fixture: &str,
    report: &str,
) -> serde_json::Value {
    use std::{fs, process::Stdio, time::Duration};
    let data = root.join("data");
    let config = root.join("config");
    let home = root.join("home");
    fs::create_dir(&config).unwrap();
    fs::create_dir(&home).unwrap();
    fs::create_dir_all(data.join("sessions")).unwrap();
    fs::write(config.join("init.lua"), fixture).unwrap();
    let mut command = tokio::process::Command::new(
        std::path::Path::new(env!("CARGO_BIN_EXE_nefor-lua-executor")).with_file_name("nefor"),
    );
    command
        .env_clear()
        .env("HOME", &home)
        .env(
            "PATH",
            std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
        )
        .env("FIXTURE_LUA_ROOT", lua_dir())
        .env("FIXTURE_PHASE", phase)
        .env("NEFOR_LOG_STDERR", "1")
        .current_dir(root)
        .arg("--config")
        .arg(config)
        .arg("--data-dir")
        .arg(&data)
        .stdin(Stdio::null());
    if let Some((id, bytes)) = seed {
        command.env("FIXTURE_SESSION_ID", id);
        fs::write(data.join("sessions").join(format!("{id}.jsonl")), bytes).unwrap();
    }
    let output = nefor_process::output_within(Duration::from_secs(8), &mut command)
        .await
        .unwrap_or_else(|output| panic!("{phase}: fixture timeout: {output:?}"));
    assert!(
        output.status.success(),
        "{phase}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&fs::read(data.join(report)).unwrap_or_else(|err| {
        panic!(
            "{phase}: {err}: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    }))
    .unwrap()
}

#[tokio::test]
async fn provider_monetary_ledger_reopens_from_the_session_file_alone() {
    use serde_json::json;
    use std::fs;
    let fixture = include_str!("../../tests/lua/sessions/provider_ledger_process.lua");
    let report = "ledger-observed.json";
    let live_root = tempfile::tempdir().unwrap();
    let live = observe_session_file_actor(live_root.path(), "live", None, fixture, report).await;
    let id = live["session_id"].as_str().unwrap();
    let bytes = fs::read(
        live_root
            .path()
            .join("data/sessions")
            .join(format!("{id}.jsonl")),
    )
    .unwrap();
    live_root.close().unwrap();
    let expected = json!({"kind":"monetary","amount":"1.175","currency":"USD"});
    assert_eq!(
        live["reported"],
        json!([{"usage_id":"meter/session-total","usage":expected}])
    );
    // Cold import sees the old answer too; the probe takes only live ones.
    assert!(String::from_utf8_lossy(&bytes).contains("account_usage.values"));
    let cold = tempfile::tempdir().unwrap();
    for (phase, root) in [("cold", &cold)] {
        let actual =
            observe_session_file_actor(root.path(), phase, Some((id, &bytes)), fixture, report)
                .await;
        assert_eq!(actual["session_id"], id);
        assert_ne!(actual["producer_id"], live["producer_id"]);
        assert_eq!(
            actual["reported"], live["reported"],
            "{phase}: published ledger"
        );
        let after = fs::read(
            root.path()
                .join("data/sessions")
                .join(format!("{id}.jsonl")),
        )
        .unwrap();
        let tail = after
            .strip_prefix(bytes.as_slice())
            .expect("opening must preserve the saved prefix");
        assert!(
            !String::from_utf8_lossy(tail).contains("usage.cost_contribution.recorded"),
            "{phase}: historical contributions were emitted again"
        );
    }
}

// Boot the real example with openrouter enabled, capture the settings passed
// to provider_command.openai, and exit before actors start.
async fn example_openrouter_settings() -> String {
    use std::{process::Stdio, time::Duration};

    let scratch = tempfile::tempdir().unwrap();
    let example = scratch.path().join("example");
    assert!(std::process::Command::new("/bin/cp")
        .arg("-R")
        .arg(example_dir())
        .arg(&example)
        .status()
        .unwrap()
        .success());
    let _ = std::fs::remove_file(example.join("config/local.lua"));
    std::fs::write(
        example.join("config/local.lua"),
        "return { provider = 'openrouter', model = 'fixture-model' }\n",
    )
    .unwrap();
    let da = scratch.path().join("da");
    std::fs::create_dir_all(da.join("bin")).unwrap();
    example_wrapper::install(&example);
    let settings = scratch.path().join("openrouter-settings.json");
    let fixture = scratch.path().join("fixture.lua");
    std::fs::write(
        &fixture,
        format!(
            r#"
return function(phase, value)
  if phase == "package-checkouts" then value.da = {da:?} end
  if phase == "composition-start" then
    for _, descriptor in ipairs(value) do
      if descriptor.name == "openrouter" then
        local f = assert(io.open({settings:?}, "w"))
        assert(f:write(nefor.json.encode(descriptor))); assert(f:close())
      end
    end
    return "stop-before-actors"
  end
  return value
end
"#
        ),
    )
    .unwrap();
    let output = nefor_process::output_within(
        Duration::from_secs(10),
        tokio::process::Command::new(
            std::path::Path::new(env!("CARGO_BIN_EXE_nefor-lua-executor")).with_file_name("nefor"),
        )
        .stdin(Stdio::null())
        .env_clear()
        .current_dir(scratch.path())
        .env("HOME", scratch.path())
        .env("NEFOR_TEST_MAG_DIR", mag_checkout::root())
        .env("NEFOR_DEV_DIR", repo_root())
        .env("PATH", std::env::var_os("PATH").expect("Git on PATH"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("NEFOR_TEST_EXAMPLE_FIXTURE", &fixture)
        .arg("--config")
        .arg(&example)
        .arg("--data-dir")
        .arg(scratch.path().join("data")),
    )
    .await
    .expect("the example must stop before its actors start");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json = std::fs::read_to_string(settings).expect("the example built openrouter settings");
    format!("return {{ nefor.json.decode({json:?}) }}\n")
}

#[tokio::test]
async fn configured_openrouter_session_total_reopens_from_the_session_file_alone() {
    use serde_json::{json, Value};
    use std::{fs, path::Path};

    fn disposable_config(root: &Path, settings: &str) {
        let config = root.join("example/config");
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("provider_settings.lua"), settings).unwrap();
        fs::copy(
            example_dir().join("config/settings.lua"),
            config.join("settings.lua"),
        )
        .unwrap();
        let runtime = root.join("example/runtime");
        fs::create_dir_all(&runtime).unwrap();
        for name in ["settings.lua", "providers.lua", "write_folders.lua"] {
            fs::copy(example_dir().join("runtime").join(name), runtime.join(name)).unwrap();
        }
        fs::write(
            config.join("local.lua"),
            "return { provider = 'openrouter', model = 'fixture-model' }\n",
        )
        .unwrap();
    }

    fn events(bytes: &[u8]) -> impl Iterator<Item = Value> + '_ {
        std::str::from_utf8(bytes)
            .unwrap()
            .lines()
            .filter_map(|line| {
                let row: Value = serde_json::from_str(line).unwrap();
                if row["_session"] == true {
                    return None;
                }
                Some(serde_json::from_str(row["payload"].as_str().unwrap()).unwrap())
            })
    }

    let fixture = include_str!("../../tests/lua/sessions/openrouter_ledger_process.lua");
    let report = "openrouter-observed.json";
    let live_root = tempfile::tempdir().unwrap();
    let settings = example_openrouter_settings().await;
    disposable_config(live_root.path(), &settings);
    let live = observe_session_file_actor(live_root.path(), "live", None, fixture, report).await;
    let id = live["session_id"].as_str().unwrap();
    let path = format!("data/sessions/{id}.jsonl");
    let bytes = fs::read(live_root.path().join(&path)).unwrap();
    let native =
        fs::read_to_string(live_root.path().join("data/completion-requests.jsonl")).unwrap();
    let native: Vec<Value> = native
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(native.len(), 1, "one request reached the provider");
    assert_eq!(native[0]["usage"]["include"], true);
    live_root.close().unwrap();

    let expected = json!([{"usage_id":"openrouter/session-total", "usage":{
        "kind":"monetary", "amount":"1.175", "currency":"USD"
    }}]);
    let cost_kind = "openrouter.usage.cost_contribution.recorded";
    assert_eq!(live["values"], expected);
    assert_eq!(
        events(&bytes)
            .filter(|env| env["from"] == "openrouter"
                && env["body"]["kind"] == "conversation.provider.event.reported"
                && env["body"]["event"] == "usage"
                && env["body"]["completion_id"] == "priced-completion")
            .count(),
        2,
        "both duplicate usage events traversed the completion path"
    );
    let charges: Vec<_> = events(&bytes)
        .filter(|env| env["body"]["kind"] == cost_kind)
        .collect();
    assert_eq!(
        charges.len(),
        1,
        "duplicate wire usage must not record a second charge"
    );
    assert_eq!(charges[0]["from"], "openrouter");
    assert_eq!(charges[0]["body"]["contribution_id"], "priced-completion");
    assert!(events(&bytes)
        .any(|env| env["from"] == "openrouter" && env["body"]["kind"] == "account_usage.values"));

    for phase in ["cold"] {
        let root = tempfile::tempdir().unwrap();
        disposable_config(root.path(), &settings);
        let actual =
            observe_session_file_actor(root.path(), phase, Some((id, &bytes)), fixture, report)
                .await;
        assert_eq!(actual["session_id"], id);
        assert_ne!(actual["producer_id"], live["producer_id"]);
        assert_eq!(actual["values"], expected, "{phase}: fresh answer");
        assert!(
            !root.path().join("data/completion-requests.jsonl").exists(),
            "{phase}: the restored request reached the provider again"
        );
        let after = fs::read(root.path().join(&path)).unwrap();
        let tail = after
            .strip_prefix(bytes.as_slice())
            .expect("opening preserves saved prefix");
        let mut new_answers = 0;
        for env in events(tail) {
            let body = &env["body"];
            assert_ne!(body["kind"], cost_kind, "{phase}: re-emitted charge: {env}");
            assert_ne!(
                body["kind"], "conversation.provider.event.reported",
                "{phase}: re-emitted generation: {env}"
            );
            if body["kind"] == "account_usage.values" {
                new_answers += 1;
            }
        }
        assert_eq!(new_answers, 1, "{phase}: exactly one new answer was saved");
    }
}

#[path = "../../tests/mag_checkout.rs"]
mod mag_checkout;
