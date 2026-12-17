use super::*;
use mlua::{LuaSerdeExt, Table};
use std::path::Path;
use tokio::process::ChildStdout;

const STEER: &str = "Quote the file verbatim.";
const CONTENT: &str = "blue heron";

// MAG speaks JSON lines; the tool-gate still speaks NCP (see `support::wire`).
struct Peer {
    child: Child,
    reader: BufReader<ChildStdout>,
    ncp: bool,
}

impl Peer {
    async fn connect(mut child: Child) -> Self {
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        expect_ready(&mut reader).await;
        Self {
            child,
            reader,
            ncp: false,
        }
    }

    async fn spawn_ncp(binary: &Path, args: &[&str]) -> Self {
        let mut child = tokio::process::Command::new(binary)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        assert!(support::wire::is_ncp_ready(
            &read_line(&mut reader, "ready").await
        ));
        write_line(
            child.stdin.as_mut().unwrap(),
            &support::wire::ncp_ready_ok(),
        )
        .await;
        Self {
            child,
            reader,
            ncp: true,
        }
    }

    async fn send(&mut self, from: &str, body: Value) {
        let body = body.as_object().unwrap().clone();
        let line = if self.ncp {
            support::wire::ncp_event(from, body)
        } else {
            support::wire::mag_line(from, body)
        };
        write_line(self.child.stdin.as_mut().unwrap(), &line).await;
    }

    async fn next(&mut self, expected: &str) -> Value {
        loop {
            let line = read_line(&mut self.reader, expected).await;
            let Some(body) = support::wire::message_body(&line) else {
                continue;
            };
            let kind = body_kind(&body).unwrap();
            if kind == expected {
                return Value::Object(body);
            }
            if kind == "tool-gate.mode_changed"
                || kind == "graph.node.cancel"
                || (kind.starts_with("mag.")
                    && !matches!(
                        kind,
                        "mag.error"
                            | "mag.run_failed"
                            | "mag.host.rejected"
                            | "mag.run_result"
                            | "mag.provider_round"
                    ))
            {
                continue;
            }
            panic!("expected {expected}, got {body:?}");
        }
    }
}

// basic-tools speaks JSON lines: `{"ready":true}` first, then one request per
// line in and one result per line out.
struct Lines {
    child: Child,
    reader: BufReader<ChildStdout>,
}

impl Lines {
    async fn spawn(binary: &Path, args: &[&str]) -> Self {
        let mut child = tokio::process::Command::new(binary)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let reader = BufReader::new(child.stdout.take().unwrap());
        let mut lines = Self { child, reader };
        assert_eq!(lines.next("ready").await, json!({ "ready": true }));
        lines
    }

    async fn send(&mut self, line: Value) {
        let stdin = self.child.stdin.as_mut().unwrap();
        stdin
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
        stdin.flush().await.unwrap();
    }

    async fn next(&mut self, expecting: &str) -> Value {
        let mut line = String::new();
        match timeout(READ_TIMEOUT, self.reader.read_line(&mut line)).await {
            Ok(Ok(0)) => panic!("basic-tools closed while expecting {expecting}"),
            Ok(Ok(_)) => serde_json::from_str(&line).expect("parse basic-tools line"),
            Ok(Err(e)) => panic!("read basic-tools while expecting {expecting}: {e}"),
            Err(_) => panic!("timed out waiting for basic-tools {expecting}"),
        }
    }
}

fn config() -> impl Fn(Value) -> Vec<Value> {
    let lua = config_lua::harness();
    let json: Table = lua
        .globals()
        .get::<Table>("nefor")
        .unwrap()
        .get("json")
        .unwrap();
    json.set("null", lua.null()).unwrap();
    json.set(
        "mark_array",
        lua.create_function(|lua, t: Table| {
            t.set_metatable(Some(lua.array_metatable()));
            Ok(t)
        })
        .unwrap(),
    )
    .unwrap();
    json.set(
        "is_array",
        lua.create_function(|lua, t: Table| {
            Ok(t.metatable().is_some_and(|mt| mt == lua.array_metatable()))
        })
        .unwrap(),
    )
    .unwrap();
    canonical_conversation::install(&lua);
    let handle: mlua::Function = lua.globals().get("canonical_test_handle").unwrap();
    let pump: mlua::Function = lua
        .load(include_str!("provider_round.lua"))
        .call(handle)
        .unwrap();
    move |body| {
        let rows = pump
            .call::<mlua::Value>(lua.to_value(&body).unwrap())
            .unwrap();
        lua.from_value(rows).unwrap()
    }
}

fn one(rows: &[Value], kind: &str) -> Value {
    let mut found = rows.iter().filter(|row| row["kind"] == kind);
    let row = found
        .next()
        .unwrap_or_else(|| panic!("missing {kind}: {rows:?}"));
    assert!(found.next().is_none(), "duplicate {kind}");
    row.clone()
}

#[test]
fn abandoned_batches_close_before_conversation_reuse() {
    for terminal in ["turn_interrupted", "turn_failed"] {
        let pump = config();
        let mut prompt = json!({
            "kind":"mag.provider_round", "run_id":"run", "node_id":"model", "firing_id":"first",
            "input":{"constructor":"Prompt","value":"read"},
            "params":{"system":"", "tools":["read_file"], "tool_approval_policy":{"constructor":"ReadOnly"},
                "selection":{"provider":PROVIDER,"model":"first","provider_options":{},
                    "reasoning_effort":{"present":false,"value":""}}}
        });
        let first = one(&pump(prompt.clone()), "native")["request"].clone();
        let calls = pump(json!({
            "kind":"conversation.provider.event.reported", "provider":PROVIDER,
            "conversation_id":first["conversation_id"], "request_id":first["request_id"],
            "event":"completed", "finish_reason":"tool_calls", "text":"", "tool_calls":[
                {"id":"a","name":"read_file","arguments":{"path":"a"}},
                {"id":"b","name":"read_file","arguments":{"path":"b"}}]
        }));
        assert_eq!(
            one(&calls, "graph.node.done")["output"]["value"]["constructor"],
            "ToolCalls"
        );
        let mut feedback = json!({"kind":"mag.provider_round","run_id":"run","node_id":"model",
            "firing_id":"late","input":{"constructor":"Feedback","value":{"content":[
                {"role":"tool","name":"read_file","tool_call_id":"a","content":"A"},
                {"role":"tool","name":"read_file","tool_call_id":"b","content":"B"}]}}});
        let closed = if terminal == "turn_interrupted" {
            pump(
                json!({"kind":"graph.node.cancel","run_id":"run","node_id":"model","reason":"interrupt"}),
            )
        } else {
            let mut bad = feedback.clone();
            bad["firing_id"] = json!("bad");
            bad["input"]["value"]["content"][1]["tool_call_id"] = json!("wrong");
            pump(bad)
        };
        let events: Vec<_> = closed
            .iter()
            .filter(|row| row["kind"] == "conversation.fact.recorded")
            .filter_map(|row| row["event"]["kind"].as_str())
            .filter(|kind| !kind.starts_with("message_"))
            .collect();
        assert_eq!(
            events,
            ["tool_error_recorded", "tool_error_recorded", terminal]
        );
        let late = pump(feedback.take());
        assert_eq!(
            one(&late, "graph.node.done")["output"]["value"]["value"]["constructor"],
            "Error"
        );
        assert!(late
            .iter()
            .all(|row| row["kind"] != "conversation.fact.append"));
        assert!(closed
            .iter()
            .chain(&late)
            .all(|row| row["kind"] != "conversation.provider.invoke.request"));
        prompt["firing_id"] = json!("next");
        let next = one(&pump(prompt), "native")["request"].clone();
        assert_eq!(first["conversation_id"], next["conversation_id"]);
        let messages = next["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 5, "{messages:?}");
        assert_eq!(messages[1]["tool_calls"].as_array().unwrap().len(), 2);
        assert_eq!(messages[2]["tool_call_id"], "a");
        assert_eq!(messages[3]["tool_call_id"], "b");
        assert_eq!(messages[4]["role"], "user");
    }
}

async fn read_file(
    gate: &mut Peer,
    tools: &mut Lines,
    pump: &impl Fn(Value) -> Vec<Value>,
    invoke: Value,
) -> Value {
    assert_eq!(invoke["name"], "read_file");
    assert_eq!(invoke["invocation"]["actor_id"], "model.tools");
    let id = invoke["id"].clone();
    gate.send("mag", invoke).await;
    let prepare = gate.next("basic-tools.tool.prepare").await;
    assert_eq!(prepare["approval_policy"], "ReadOnly");
    let prepared = one(&pump(prepare), "tool.prepared");
    assert_eq!(prepared["decision"], "safe");
    gate.send("basic-tools", prepared).await;
    let approved = gate.next("basic-tools.tool.invoke").await;
    assert_eq!(approved["caller_id"], id);
    let call = one(&pump(approved), "basic-tools.capability.invoke");
    assert_eq!(call["capability"], "read_file");
    tools
        .send(json!({"id": call["id"], "operation": call["capability"], "args": call["args"]}))
        .await;
    let line = tools.next("result").await;
    assert_eq!(line["id"], call["id"]);
    assert_eq!(line["output"], CONTENT, "{line}");
    let read = json!({"kind": "capability.result", "id": line["id"], "output": line["output"]});
    gate.send("basic-tools", one(&pump(read), "tool.result"))
        .await;
    let result = gate.next("tool.result").await;
    assert_eq!(result["id"], id);
    assert_eq!(result["output"], CONTENT);
    result
}

#[tokio::test]
async fn controls_during_request_then_approved_tool_feedback() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("mag.toml"), "version = 1\n").unwrap();
    std::fs::write(
        project.join("main.mag"),
        include_str!("../fixtures/model-node/provider-round.mag"),
    )
    .unwrap();
    let file = temp.path().join("bird.txt");
    std::fs::write(&file, CONTENT).unwrap();
    let bins = support::require_prepared_binaries("acceptance", &[GATE, "basic-tools"]);
    let mut gate = Peer::spawn_ncp(&bins[GATE], &[]).await;
    let mut tools = Lines::spawn(&bins["basic-tools"], &["--read-file-max-bytes", "32768"]).await;
    let mut mag = Peer::connect(spawn_mag(temp.path()).await).await;
    let pump = config();
    let advertisement = one(
        &pump(gate.next("tool-gate.hello").await),
        "tool-gate.tools.advertise",
    );
    gate.send("basic-tools", advertisement).await;
    let register = gate.next("tool.register").await;
    let registered = register["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "read_file")
        .unwrap()
        .clone();
    mag.send(GATE, register).await;
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let example = root.join("examples/nefor-agent");
    mag.send("runner",json!({"kind":"mag.build","id":"build","project_root":project,"entry":"main.mag","cache_dir":temp.path().join("cache"),
        "module_roots":[mag_checkout::root().join("lib"),root.join("mag/lib"),example.join("mag/lib"),example.join("runtime/mag-round")]})).await;
    let loaded = mag.next("mag.loaded").await;
    let actors = loaded["artifact"]["program"]["initial"]["actors"]
        .as_array()
        .unwrap();
    for (id, factory) in [
        ("model", "provider-round"),
        ("model.tools", "run-tool"),
        ("model.result", "tool-result"),
    ] {
        let actor = actors.iter().find(|actor| actor["id"] == id).unwrap();
        assert_eq!(actor["factory"], format!("nefor.factory.{factory}"));
    }
    mag.send("runner",json!({"kind":"mag.execute","id":"execute","session_id":SESSION_ID,"run_id":RUN_NAME,"host_binding":"opening","principal":"lead","conversation_id":"root","artifact":loaded["artifact"]})).await;

    let mut trace = Vec::new();
    let mut drive = |body| {
        let rows = pump(body);
        trace.extend(rows.iter().cloned());
        rows
    };
    let prompt = mag.next("mag.provider_round").await;
    assert_eq!(prompt["input"]["constructor"], "Prompt");
    let first = one(&drive(prompt.clone()), "native")["request"].clone();
    assert!(first["conversation_id"].is_string());
    assert_eq!(first["messages"].as_array().unwrap().len(), 2);
    assert_eq!(first["model"], "first");
    assert_eq!(first["reasoning_effort"], "low");
    assert_eq!(first["tools"], json!(["read_file"]));
    assert_eq!(first["tool_specs"][0]["owner"], "basic-tools");
    let spec = &first["tool_specs"][0];
    assert_eq!(spec["owner"], registered["owner"]);
    assert_eq!(spec["parameters"], registered["parameters"]);
    let mut description = registered["description"].as_str().unwrap().to_owned();
    if let Some(text) = registered["policy_descriptions"]["ReadOnly"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        description.push_str("\n\n");
        description.push_str(text);
    }
    assert_eq!(spec["description"], description);
    let report = |request: &Value, mut body: Value| {
        body["kind"] = json!("conversation.provider.event.reported");
        body["provider"] = json!(PROVIDER);
        body["request_id"] = request["request_id"].clone();
        body["conversation_id"] = request["conversation_id"].clone();
        body
    };
    let args = json!({"path": file});
    drive(report(
        &first,
        json!({"event":"tool_call","id":"bird","name":"read_file","arguments":args}),
    ));
    // No other ingress can flush a deferred signal: wait for it before sending options.
    mag.send("runner",json!({"kind":"mag.signal_node","run_id":RUN_NAME,"node_id":"model","name":"steer","message":{"text":STEER}})).await;
    let signal = mag.next("graph.node.signal").await;
    assert_eq!(signal["message"]["text"], STEER);
    drive(signal);
    let selection = json!({"provider":PROVIDER,"model":"second","reasoning_effort":{"present":true,"value":"high"},"provider_options":{"service_tier":"priority"}});
    mag.send("runner",json!({"kind":"mag.host.input","id":"change","session_id":SESSION_ID,"run_id":RUN_NAME,"host_binding":"opening","port":"person","packet":{"occurrence":1,"value":{"constructor":"Options","value":selection}}})).await;
    let options = mag.next("mag.provider_round").await;
    assert_eq!(options["input"]["constructor"], "Options");
    let applied = one(&drive(options.clone()), "graph.node.done");
    assert_eq!(
        applied["output"]["value"],
        json!({"constructor":"OptionsApplied","value":selection})
    );
    mag.send("mag-provider-round", applied).await;
    loop {
        let row = mag.next("mag.arrival").await;
        if row["wire"] == "round.Output" {
            assert_eq!(row["value"]["value"]["constructor"], "OptionsApplied");
            break;
        }
    }
    let terminal = drive(report(
        &first,
        json!({"event":"completed","text":"","finish_reason":"tool_calls","tool_calls":[{"id":"bird","name":"read_file","arguments":args}]}),
    ));
    let calls = one(&terminal, "graph.node.done");
    assert_eq!(calls["output"]["value"]["constructor"], "ToolCalls");
    mag.send("mag-provider-round", calls).await;
    loop {
        let row = mag.next("mag.firing").await;
        if row["id"] == "model.tools" {
            break;
        }
    }
    let invoke = mag.next("tool-gate.tool.invoke").await;
    assert_eq!(invoke["args"], args);
    let result = read_file(&mut gate, &mut tools, &pump, invoke).await;
    mag.send(GATE, result).await;
    assert_eq!(mag.next("mag.firing").await["id"], "model.result");
    let feedback = mag.next("mag.provider_round").await;
    assert_eq!(feedback["input"]["constructor"], "Feedback");
    let message = &feedback["input"]["value"]["content"][0];
    assert_eq!(message["tool_call_id"], "bird");
    assert_eq!(message["content"], CONTENT);
    let second = one(&drive(feedback.clone()), "native")["request"].clone();
    assert_eq!(second["model"], "second");
    assert_eq!(second["reasoning_effort"], "high");
    assert_eq!(second["provider_options"], selection["provider_options"]);
    assert_eq!(second["conversation_id"], first["conversation_id"]);
    assert_ne!(second["request_id"], first["request_id"]);
    let messages = second["messages"].as_array().unwrap();
    assert_eq!(
        messages
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["system", "user", "assistant", "tool", "user"]
    );
    assert_eq!(messages[0]["content"], "Answer briefly.");
    assert_eq!(messages[1]["content"], "Read the file.");
    assert_eq!(
        messages[2]["tool_calls"],
        json!([{"type":"function","id":"bird","function":{"name":"read_file","arguments":args.to_string()}}])
    );
    assert_eq!(messages[3]["tool_call_id"], "bird");
    assert_eq!(messages[3]["content"], CONTENT);
    assert_eq!(messages[4]["content"], STEER);
    let answer = drive(report(
        &second,
        json!({"event":"completed","text":CONTENT,"finish_reason":"stop"}),
    ));
    let finished = one(&answer, "graph.node.done");
    let ok = json!({"constructor":"Ok","value":CONTENT});
    assert_eq!(
        finished["output"]["value"],
        json!({"constructor":"Finished","value":ok})
    );
    mag.send("mag-provider-round", finished).await;
    let result = mag.next("mag.run_result").await;
    assert_eq!(result["status"], "completed", "{result}");
    assert_eq!(result["result"]["value"], ok);

    check_trace(
        &trace,
        [
            &options["firing_id"],
            &prompt["firing_id"],
            &feedback["firing_id"],
        ],
    );
}

fn check_trace(trace: &[Value], firings: [&Value; 3]) {
    let mut turn = None;
    let mut order = Vec::new();
    let mut watermark = 0;
    let mut dones = Vec::new();
    for row in trace {
        match row["kind"].as_str().unwrap() {
            "conversation.fact.recorded" => {
                let event = &row["event"];
                if let Some(id) = event["turn_id"].as_str() {
                    assert_eq!(*turn.get_or_insert(id), id);
                }
                if let k @ ("turn_started"
                | "tool_call_completed"
                | "tool_result_recorded"
                | "turn_completed") = event["kind"].as_str().unwrap()
                {
                    order.push(k);
                }
            }
            "graph.node.done" => {
                dones.push(&row["firing_id"]);
                order.push(row["output"]["value"]["constructor"].as_str().unwrap());
            }
            "conversation.provider.invoke.request" => {
                assert_eq!(row["provider"], PROVIDER);
                assert!(row.get("messages").is_none());
                let next = row["context_watermark"].as_u64().unwrap();
                assert!(next > watermark);
                watermark = next;
                order.push("invoke");
            }
            "conversation.provider.event" if row["event"] == "completed" => order.push("terminal"),
            "native" => order.push("native"),
            _ => (),
        }
    }
    assert!(turn.is_some());
    assert_eq!(dones, firings);
    assert_eq!(
        order,
        [
            "turn_started",
            "invoke",
            "native",
            "OptionsApplied",
            "terminal",
            "tool_call_completed",
            "ToolCalls",
            "tool_result_recorded",
            "invoke",
            "native",
            "terminal",
            "turn_completed",
            "Finished"
        ]
    );
}
