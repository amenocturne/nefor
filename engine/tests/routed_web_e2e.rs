use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repository root")
        .to_path_buf()
}

fn binaries() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .map(|path| {
            if path.is_absolute() {
                path
            } else {
                root().join(path)
            }
        })
        .unwrap_or_else(|| root().join("target"))
        .join("debug")
}

fn lua_string(path: &Path) -> String {
    path.display()
        .to_string()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

fn write_config(
    directory: &Path,
    endpoint: &str,
    result_path: &Path,
    trace_path: &Path,
    gate_binary: &Path,
    provider_binary: &Path,
) {
    let repository = root();
    let source = format!(
        r#"
local ROOT = "{root}"
package.path = table.concat({{
  ROOT .. "/lua/?.lua", ROOT .. "/lua/?/init.lua",
  ROOT .. "/plugins/openai-provider/lua/?.lua",
  ROOT .. "/plugins/openai-provider/lua/?/init.lua",
  ROOT .. "/plugins/chatgpt-provider/lua/?.lua",
  ROOT .. "/plugins/chatgpt-provider/lua/?/init.lua",
  ROOT .. "/plugins/tool-gate/lua/?.lua",
  ROOT .. "/plugins/tool-gate/lua/?/init.lua",
  package.path,
}}, ";")

local actor = require("core.actor")
invoke_from_plugin_batch = actor.invoke_from_plugin_batch

actor.install()
local provider = require("libs.compositors.provider")
local conversations = {{
  context = function()
    return {{ messages = {{}}, tail_messages = {{}}, watermark = 0 }}
  end,
}}
actor.spawn(provider.json_lines(provider.spawn_spec("chatgpt", {{
  "{provider_binary}", "--name", "chatgpt", "--base-url", "{endpoint}",
}}, {{
  selected_provider = function() return "chatgpt" end,
  translator = require("chatgpt-provider").translator,
  tool_gate = "tool-gate",
  static_token = "synthetic-test-token",
  conversations = conversations,
}})))
-- tool-gate reads `{{ from, body }}` lines and writes message bodies; this
-- actor carries the bus to it and publishes what it writes.
local gate
gate = require("libs.json-lines-plugin").new {{
  name = "tool-gate", command = {{ "{gate_binary}" }},
  on_ready = function()
    require("core.envelope").emit_as("tool-gate", nil, {{ kind = "tool-gate.hello" }})
  end,
  on_line = function(body) require("core.envelope").emit_as("tool-gate", nil, body) end,
  receive_msg = function(entry)
    if entry.origin ~= "step" or entry.historical
        or (entry.target ~= nil and entry.target ~= "tool-gate") then return end
    local ev = require("core.event").decode(entry)
    if ev and ev.decoded.type == "event" and ev.decoded.from ~= "tool-gate" then
      gate.send {{ from = ev.decoded.from, body = ev.body }}
    end
  end,
}}
actor.spawn(gate)

local OUTER_ID = "r1/capability-outer"
local state = {{ advertised = false, connected = false, invoked = false, inner_id = nil }}
-- The gate accepts MAG invocation provenance only from MAG, so the driver
-- stands in for it.
local function emit(body)
  nefor.engine.send(nefor.json.encode({{
    type = "event", from = "mag", ts = nefor.engine.now(), body = body,
  }}))
end
local function maybe_invoke()
  if state.advertised and state.connected and not state.invoked then
    state.invoked = true
    emit({{
      kind = "tool-gate.tool.invoke",
      id = OUTER_ID,
      from = "worker.run-tool",
      name = "web_screenshot",
      args = {{ url = "https://www.iana.org/about/informational-booklet.pdf", page = 0 }},
      allowlist = {{ "web_screenshot" }},
      approval_policy = "ReadOnly",
      model = "gpt-test",
      invocation = {{
        provider = "chatgpt", model = "gpt-test", session_id = "session-1",
        run_id = "run-1", run_scope = "r1", actor_id = "worker.run-tool",
        capability_id = OUTER_ID, principal = "lead",
        conversation_id = "conversation-stable", root_conversation_id = "root",
      }},
    }})
  end
end

actor.spawn({{
  name = "mag",
  receive_msg = function(entry)
    local envelope = nefor.json.decode(entry.payload)
    local body = type(envelope) == "table" and envelope.body or nil
    if type(body) ~= "table" then return end
    local trace = assert(io.open("{trace_path}", "a"))
    trace:write(tostring(entry.origin), " ", tostring(body.kind), " ", tostring(body.state), " ", tostring(body.message), "\n")
    trace:close()
    if body.kind == "tool.register" and type(body.tools) == "table" then
      for _, tool in ipairs(body.tools) do
        if tool.name == "web_screenshot" and tool.owner == "chatgpt" then
          state.advertised = true
        end
      end
      maybe_invoke()
    elseif body.kind == "chat.auth.status" and body.provider == "chatgpt"
        and body.state == "connected" then
      state.connected = true
      maybe_invoke()
    elseif body.kind == "chatgpt.tool.invoke" and body.caller_id == OUTER_ID then
      state.inner_id = body.id
    elseif body.kind == "tool.result" and body.id == OUTER_ID then
      local artifact = {{
        advertised = state.advertised,
        inner_id = state.inner_id,
        result = body,
      }}
      local file = assert(io.open("{result_path}", "w"))
      file:write(nefor.json.encode(artifact))
      file:close()
      nefor.engine.exit(0)
    end
  end,
}})

"#,
        root = lua_string(&repository),
        provider_binary = lua_string(provider_binary),
        gate_binary = lua_string(gate_binary),
        endpoint = endpoint.replace('"', "\\\""),
        result_path = lua_string(result_path),
        trace_path = lua_string(trace_path),
    );
    fs::write(directory.join("init.lua"), source).expect("write test config");
}

// macOS checks a new executable on its first start, for seconds on a busy machine.
// Take that out of the runs' own waits.
fn start_each_binary_once() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        for name in [
            "nefor",
            "nefor-engine",
            "nefor-lua-executor",
            "tool-gate",
            "chatgpt-provider",
        ] {
            Command::new(binaries().join(name))
                .arg("--version")
                .stdin(Stdio::null())
                .output()
                .unwrap_or_else(|error| panic!("start {name}: {error}"));
        }
    });
}

fn run_engine(config: &Path, data: &Path, home: &Path, engine: &Path, trace: &Path) -> Output {
    start_each_binary_once();
    let mut command = Command::new(engine);
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("NEFOR_LOG_STDERR", "1")
        .env("RUST_LOG", "warn")
        .arg("--config")
        .arg(config)
        .arg("--data-dir")
        .arg(data)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let child = command.spawn().expect("spawn nefor engine");
    let pid = child.id();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(Duration::from_secs(15)) {
        Ok(output) => output.expect("wait for engine"),
        Err(_) => {
            // `nefor` stops its engine on SIGTERM; a SIGKILL would leave the engine running.
            let _ = Command::new("/bin/kill")
                .env_clear()
                .args(["-TERM", &pid.to_string()])
                .status();
            let output = rx
                .recv_timeout(Duration::from_secs(2))
                .expect("collect stopped engine output")
                .expect("wait for stopped engine");
            panic!(
                "routed web engine E2E timed out\nstdout:\n{}\nstderr:\n{}\ntrace:\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
                fs::read_to_string(trace).unwrap_or_else(|error| format!("<unavailable: {error}>"))
            );
        }
    }
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(field, _)| field.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

#[test]
fn advertisement_gate_lua_dispatcher_client_and_outer_result_run_cross_process() {
    let directory = tempfile::tempdir().expect("tempdir");
    let config = directory.path().join("config");
    let data = directory.path().join("data");
    let home = directory.path().join("home");
    fs::create_dir_all(&config).expect("config directory");
    fs::create_dir_all(&data).expect("data directory");
    fs::create_dir_all(&home).expect("home directory");

    let engine = binaries().join("nefor");
    let gate = binaries().join("tool-gate");
    let provider = binaries().join("chatgpt-provider");
    for binary in [&engine, &gate, &provider] {
        assert!(
            binary.is_file(),
            "missing {}; run `just test routed-web-e2e`",
            binary.display()
        );
    }

    let server = tiny_http::Server::http("127.0.0.1:0").expect("bind mock endpoint");
    let address = server.server_addr().to_ip().expect("server address");
    let endpoint = format!("http://{address}");
    let (request_tx, request_rx) = mpsc::channel();
    let (done, stop) = mpsc::channel::<()>();
    let server_thread = thread::spawn(move || {
        while matches!(stop.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            let Some(mut request) = server
                .recv_timeout(Duration::from_millis(100))
                .expect("receive mock request")
            else {
                continue;
            };
            if request.url().starts_with("/models?") {
                request
                    .respond(
                        tiny_http::Response::from_string(r#"{"models":[]}"#)
                            .with_status_code(200)
                            .with_header(
                                "content-type: application/json"
                                    .parse::<tiny_http::Header>()
                                    .expect("content type"),
                            ),
                    )
                    .expect("respond to models");
                continue;
            }
            if request.url() == "/alpha/search" {
                let mut raw_body = String::new();
                request
                    .as_reader()
                    .read_to_string(&mut raw_body)
                    .expect("read search request");
                let captured = (
                    request
                        .headers()
                        .iter()
                        .map(|header| (header.field.to_string(), header.value.to_string()))
                        .collect::<Vec<_>>(),
                    serde_json::from_str::<Value>(&raw_body).expect("search request JSON"),
                );
                request_tx.send(captured).expect("capture search request");
                request
                    .respond(
                        tiny_http::Response::from_string(include_str!(
                            "../../plugins/chatgpt-provider/tests/fixtures/web/screenshot-direct-url-failure.json"
                        ))
                        .with_status_code(200)
                        .with_header(
                            "content-type: application/json"
                                .parse::<tiny_http::Header>()
                                .expect("content type"),
                        ),
                    )
                    .expect("respond to search");
                break;
            }
            request
                .respond(tiny_http::Response::from_string("not found").with_status_code(404))
                .expect("respond to unexpected request");
        }
    });

    let result_path = directory.path().join("result.json");
    let trace_path = directory.path().join("trace.log");
    write_config(
        &config,
        &endpoint,
        &result_path,
        &trace_path,
        &gate,
        &provider,
    );
    let output = run_engine(&config, &data, &home, &engine, &trace_path);
    drop(done);
    server_thread.join().expect("mock endpoint thread");
    assert!(
        output.status.success(),
        "engine failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let (headers, request) = request_rx.recv().expect("captured search request");
    assert_eq!(request["model"], "gpt-test");
    assert_eq!(
        request.pointer("/commands/screenshot/0/ref_id"),
        Some(&Value::String(
            "https://www.iana.org/about/informational-booklet.pdf".into()
        ))
    );
    assert_eq!(
        request.pointer("/commands/screenshot/0/pageno"),
        Some(&json!(0))
    );
    assert_eq!(request["settings"]["allowed_callers"], json!(["direct"]));
    assert_eq!(request["settings"]["external_web_access"], true);
    assert!(request["id"]
        .as_str()
        .is_some_and(|id| !id.is_empty() && id != "r1/capability-outer" && id != "gate-1"));
    assert_eq!(
        header(&headers, "authorization"),
        Some("Bearer synthetic-test-token")
    );
    assert_eq!(header(&headers, "session-id"), None);
    assert_eq!(header(&headers, "thread-id"), None);
    assert_eq!(header(&headers, "x-codex-turn-state"), None);

    let artifact: Value = serde_json::from_slice(&fs::read(&result_path).expect("result artifact"))
        .expect("result JSON");
    assert_eq!(artifact["advertised"], true);
    assert_eq!(artifact["inner_id"], "gate-1");
    assert_eq!(artifact["result"]["id"], "r1/capability-outer");
    assert_eq!(artifact["result"]["name"], "web_screenshot");
    assert_eq!(
        artifact["result"]["error"],
        "web screenshot failed: provider could not resolve the screenshot call"
    );
    assert!(artifact["result"]["output"]["text"]
        .as_str()
        .is_some_and(|text| text.contains("turn11view0")));
    assert_eq!(
        artifact["result"]["output"]["results"][0]["ref_id"],
        "turn11view0"
    );
    assert_eq!(
        artifact["result"]["provider_state"]["encrypted_output"],
        "opaque-screenshot-state"
    );
    assert!(artifact["result"]["output"].get("type").is_none());
}

#[test]
fn accepted_compaction_input_has_native_http_byte_parity() {
    for compatible in [true, false] {
        assert_native_compaction_parity(compatible, false);
    }
}

#[test]
fn private_provider_history_compacts_the_same_accepted_native_bytes() {
    for compatible in [true, false] {
        assert_native_compaction_parity(compatible, true);
    }
}

fn assert_native_compaction_parity(compatible: bool, local_history: bool) {
    let scratch = root().join("tmp");
    fs::create_dir_all(&scratch).expect("scratch directory");
    let directory = tempfile::tempdir_in(scratch).expect("tempdir");
    let config = directory.path();
    let home = config.join("home");
    fs::create_dir(&home).expect("isolated home");

    let server = tiny_http::Server::http("127.0.0.1:0").expect("bind mock endpoint");
    let address = server.server_addr().to_ip().expect("server address");
    let (done, stop) = mpsc::channel::<()>();
    let server_thread = thread::spawn(move || {
        let mut captured = Vec::new();
        let expected = if local_history { 4 } else { 2 };
        while captured.len() < expected && matches!(stop.try_recv(), Err(mpsc::TryRecvError::Empty))
        {
            let Some(mut request) = server
                .recv_timeout(Duration::from_millis(100))
                .expect("receive fixture request")
            else {
                continue;
            };
            let (body, content_type) = if request.url().starts_with("/models?") {
                (r#"{"models":[]}"#, "application/json")
            } else if request.url() == "/usage" {
                ("{}", "application/json")
            } else {
                // The fixture serves the endpoint used by the live compaction dispatcher.
                assert_eq!(
                    request.method(),
                    &tiny_http::Method::Post,
                    "{}",
                    request.url()
                );
                assert_eq!(request.url(), "/responses");
                let mut raw = String::new();
                request
                    .as_reader()
                    .read_to_string(&mut raw)
                    .expect("read POST body");
                captured.push(raw);
                if captured.len() > 2 {
                    (concat!(
                        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"fresh answer\"}\n\n",
                        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"follow-up\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}\n\n",
                        "data: [DONE]\n\n",
                    ), "text/event-stream")
                } else {
                    (concat!(
                    "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"compaction\",\"encrypted_content\":\"sealed\"},\"output_index\":0}\n\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}\n\n",
                    "data: [DONE]\n\n",
                ), "text/event-stream")
                }
            };
            request
                .respond(
                    tiny_http::Response::from_string(body).with_header(
                        tiny_http::Header::from_bytes("content-type", content_type)
                            .expect("content type"),
                    ),
                )
                .expect("respond to fixture request");
        }
        captured
    });

    let engine = binaries().join("nefor");
    let provider = binaries().join("chatgpt-provider");
    fs::write(
        config.join("init.lua"),
        format!(
            "ROOT=\"{}\"\nPROVIDER_BINARY=\"{}\"\nENDPOINT=\"http://{address}\"\nCOMPATIBLE={compatible}\nLOCAL_HISTORY={local_history}\n{}",
            lua_string(&root()),
            lua_string(&provider),
            include_str!("routed_web_e2e/compact.lua"),
        ),
    ).expect("write isolated composition");
    let output = run_engine(config, config, &home, &engine, &config.join("trace.log"));
    drop(done);
    assert!(
        output.status.success(),
        "compaction engine failed (compatible={compatible}):\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if local_history {
        eprintln!("{}", String::from_utf8_lossy(&output.stderr));
    }
    let captured = server_thread.join().expect("loopback fixture thread");
    assert_eq!(captured.len(), if local_history { 4 } else { 2 });
    let (baseline, reconstructed) = (&captured[0], &captured[1]);

    assert_eq!(baseline.as_bytes(), reconstructed.as_bytes(), "wire parity, compatible={compatible}:\nbaseline: {baseline}\nreconstructed: {reconstructed}");
    let request: Value = serde_json::from_str(baseline).expect("Responses request");
    let user = |text| json!({"type":"message", "role":"user", "content":[{"type":"input_text", "text":text}]});
    let first = if compatible {
        json!({"type":"compaction", "encrypted_content":"seed artifact"})
    } else {
        user("prefix")
    };
    assert_eq!(
        request["input"],
        json!([first, user("accepted \"tail\"\\\r\n\t雪 "), {"type":"compaction_trigger"}])
    );
    assert!(baseline.contains(r#"accepted \"tail\"\\\r\n\t雪 "#));
    if local_history {
        let checkpoint_turn: Value =
            serde_json::from_str(&captured[2]).expect("checkpoint follow-up");
        // A message opened before acceptance closes later; the stock
        // context still includes the accepted user tail exactly once along
        // with the newer turn, not the pre-checkpoint prefix.
        assert_eq!(
            checkpoint_turn["input"],
            json!([
                {"type":"compaction", "encrypted_content":"sealed"},
                user("accepted \"tail\"\\\r\n\t雪 "),
                {"type":"message", "role":"assistant", "content":[{"type":"output_text", "text":"new tail"}]},
            ]),
            "{checkpoint_turn}"
        );
        let rewound_turn: Value = serde_json::from_str(&captured[3]).expect("rewound follow-up");
        assert_eq!(
            rewound_turn["input"][0], first,
            "rewind follows the chosen branch"
        );
        assert!(captured[3].contains("replacement branch"), "{rewound_turn}");
        assert!(
            !captured[3].contains("sealed") && !captured[3].contains("new tail"),
            "discarded branch leaked: {rewound_turn}"
        );
    }
}

#[test]
fn private_histories_keep_same_model_provider_alias_invocations_distinct() {
    let (shared, shared_events) = native_ordered_provider_aliases(false);
    let (owned, owned_events) = native_ordered_provider_aliases(true);
    assert_eq!(
        owned, shared,
        "two native request bodies and physical recipients"
    );
    assert_eq!(owned_events, shared_events, "identity and terminal deltas");
    assert_eq!(
        owned.len(),
        2,
        "no physical request for historical invocation"
    );
    for (index, (authorization, raw)) in owned.iter().enumerate() {
        let alias = if index == 0 { "alias-a" } else { "alias-b" };
        assert_eq!(authorization, &format!("Bearer witness-{alias}"));
        let request: Value = serde_json::from_str(raw).expect("native request");
        assert_eq!(request["model"], "gpt-test");
        let text: Vec<_> = request["input"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|item| item["content"].as_array().into_iter().flatten())
            .filter_map(|part| part["text"].as_str())
            .collect();
        assert_eq!(
            text,
            if index == 0 {
                vec!["before first request"]
            } else {
                vec!["before first request", "after first request"]
            }
        );
    }
    assert_eq!(
        owned_events,
        vec![
            json!({"provider":"alias-a","request_id":"first","event":"text_delta","text":"reply from alias-a"}),
            json!({"provider":"alias-a","request_id":"first","event":"completed"}),
            json!({"provider":"alias-b","request_id":"second","event":"text_delta","text":"reply from alias-b"}),
            json!({"provider":"alias-b","request_id":"second","event":"completed"}),
        ]
    );
}

fn native_ordered_provider_aliases(owned: bool) -> (Vec<(String, String)>, Vec<Value>) {
    let scratch = root().join("tmp");
    fs::create_dir_all(&scratch).expect("scratch directory");
    let directory = tempfile::tempdir_in(scratch).expect("tempdir");
    let config = directory.path();
    let home = config.join("home");
    fs::create_dir(&home).expect("isolated home");
    let trace = config.join("trace.jsonl");
    let server = tiny_http::Server::http("127.0.0.1:0").expect("bind mock endpoint");
    let address = server.server_addr().to_ip().expect("server address");
    let (done, stop) = mpsc::channel::<()>();
    let server_thread = thread::spawn(move || {
        let mut captured = Vec::new();
        while matches!(stop.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            let Some(mut req) = server
                .recv_timeout(Duration::from_millis(100))
                .expect("local request")
            else {
                continue;
            };
            let (body, content_type) = if req.url().starts_with("/models?") {
                (r#"{"models":[]}"#.to_owned(), "application/json")
            } else if req.url() == "/usage" {
                ("{}".to_owned(), "application/json")
            } else {
                assert_eq!(req.url(), "/responses");
                assert_eq!(req.method(), &tiny_http::Method::Post);
                let mut raw = String::new();
                req.as_reader()
                    .read_to_string(&mut raw)
                    .expect("request body");
                let token = req
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("authorization"))
                    .expect("authorization header")
                    .value
                    .as_str()
                    .to_owned();
                let alias = token
                    .strip_prefix("Bearer witness-")
                    .expect("synthetic alias identity")
                    .to_owned();
                captured.push((token, raw));
                let delta = json!({"type":"response.output_text.delta","delta":format!("reply from {alias}")});
                (format!("data: {delta}\n\ndata: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"wire-test\"}}}}\n\ndata: [DONE]\n\n"), "text/event-stream")
            };
            req.respond(tiny_http::Response::from_string(body).with_header(
                tiny_http::Header::from_bytes("content-type", content_type).expect("content type"),
            ))
            .expect("respond to loopback fixture");
        }
        captured
    });
    let engine = binaries().join("nefor");
    let provider = binaries().join("chatgpt-provider");
    fs::write(config.join("init.lua"), format!(
        "ROOT=\"{}\"\nPROVIDER_BINARY=\"{}\"\nENDPOINT=\"http://{address}\"\nTRACE=\"{}\"\nOWNED={owned}\n{}",
        lua_string(&root()), lua_string(&provider), lua_string(&trace), include_str!("routed_web_e2e/ordered_aliases.lua"),
    )).expect("write isolated composition");
    let output = run_engine(config, config, &home, &engine, &trace);
    done.send(()).expect("stop loopback server");
    let captured = server_thread.join().expect("loopback fixture thread");
    assert!(
        output.status.success(),
        "alias fixture engine failed (owned={owned}):\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let events = fs::read_to_string(trace)
        .expect("terminal delta trace")
        .lines()
        .map(|line| serde_json::from_str(line).expect("provider event JSON"))
        .collect();
    (captured, events)
}
